//! Interactive SSH sessions for saved hosts.
//!
//! [`SessionService::open`] returns at once with a [`SessionHandle`]; the
//! connection runs on the core runtime and reports through
//! [`SessionHandle::events`]. Trust decisions happen here: a host key matching
//! the saved one is accepted silently, a different one fails the session, and
//! only an unknown key reaches the UI as a question.
//!
//! Once a shell has opened, a dropped connection doesn't end the session: it
//! reports [`SessionEvent::ConnectionLost`] and reconnects in the background
//! with growing pauses until it works, the problem needs the user (a changed
//! host key, a refused login), or the tab is closed. Each reconnection opens
//! a new shell; nothing typed before is sent again.

mod connect;
mod pump;
mod trust;

use std::sync::Arc;
use std::time::Duration;

use termon_hosts::{HostId, HostOs};
use termon_secrets::Secret;
use termon_ssh::{
    ChallengeField, CommandOutput, Connection, PtySize, SecretRequest, ServerKey, Shell,
    ShellInput, SshError, Stage,
};
use termon_storage::{HostRepository, KnownHostRepository};
use thiserror::Error;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch};

pub use trust::KnownHostService;

use crate::{AppCore, CoreError, RemoteFiles, SftpError};
use connect::Remembered;
use pump::{Outcome, back_off, pump};

/// Session events queued for the UI. Output waits (backpressure) when full.
const EVENT_QUEUE: usize = 256;
/// Keystrokes and pastes queued for the server.
const INPUT_QUEUE: usize = 256;
/// Bound on the OS-detection command, in time and output.
const DETECT_TIMEOUT: Duration = Duration::from_secs(5);
const DETECT_LIMIT: usize = 8 * 1024;
const DETECT_COMMAND: &str = "cat /etc/os-release 2>/dev/null || uname -s";

/// Why a session ended before (or instead of) running.
#[derive(Debug, Error)]
pub enum SessionFailure {
    #[error(transparent)]
    Ssh(#[from] SshError),
    #[error(transparent)]
    Setup(#[from] CoreError),
}

impl SessionFailure {
    /// `false` for outcomes retrying cannot change (a changed host key, a
    /// declined key, a cancelled prompt).
    pub fn can_retry(&self) -> bool {
        match self {
            SessionFailure::Ssh(error) => !error.is_final(),
            SessionFailure::Setup(_) => true,
        }
    }

    /// Network trouble worth retrying without asking the user.
    pub fn is_transient(&self) -> bool {
        matches!(self, SessionFailure::Ssh(error) if error.is_transient())
    }
}

#[derive(Debug)]
pub enum SessionEvent {
    Stage(Stage),
    /// An unknown host key. `true` trusts (and saves) it.
    TrustHostKey {
        key: ServerKey,
        reply: oneshot::Sender<bool>,
    },
    /// `None` cancels the connection.
    Secret {
        request: SecretRequest,
        reply: oneshot::Sender<Option<Secret>>,
    },
    Challenge {
        name: String,
        instructions: String,
        fields: Vec<ChallengeField>,
        reply: oneshot::Sender<Option<Vec<Secret>>>,
    },
    Banner(String),
    /// The shell is open; output follows. Sent again after each
    /// reconnection, for a new shell: typing must name the shell it's for
    /// (see [`SessionInput::write`]).
    Connected {
        shell: ShellId,
    },
    /// The connection dropped while the shell was open. The session stays
    /// and starts reconnecting at once.
    ConnectionLost {
        reason: String,
    },
    /// The last reconnection attempt failed; the next starts after `delay`
    /// unless [`SessionInput::reconnect_now`] is called. `attempt` counts
    /// failed attempts since the connection was lost.
    Reconnecting {
        attempt: u32,
        delay: Duration,
        reason: String,
    },
    /// The host had no OS set and the server reported this one (now saved).
    OsDetected(HostOs),
    /// Server stats for the status bar (see [`SessionInput::show_stats`]).
    Stats(crate::StatsUpdate),
    Output(Vec<u8>),
    /// The shell ended (it exited, or the server closed it). The session
    /// doesn't reconnect.
    Closed {
        exit_status: Option<u32>,
    },
    Failed(SessionFailure),
}

/// Sessions that share one SSH connection: the panes of a split. The first
/// to need the connection opens it (asking whatever the server asks); the
/// rest use it. It closes when the last of them ends, and after a drop the
/// first to reconnect opens the new one for all. A password or passphrase
/// typed in one is used for the others' reconnections. Cheap to clone.
#[derive(Clone, Default)]
pub struct SessionGroup(Arc<GroupInner>);

#[derive(Default)]
struct GroupInner {
    /// Weak, so the connection lives exactly as long as its sessions.
    connection: tokio::sync::Mutex<std::sync::Weak<Connection>>,
    remembered: std::sync::Mutex<Remembered>,
}

impl std::fmt::Debug for SessionGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionGroup")
    }
}

impl SessionGroup {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `self` and `other` share a connection.
    pub fn same(&self, other: &SessionGroup) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The UI's end of a session. Dropping it disconnects.
pub struct SessionHandle {
    pub events: mpsc::Receiver<SessionEvent>,
    pub input: SessionInput,
}

/// One shell within a session; each reconnection opens a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellId(u32);

type FilesReply = oneshot::Sender<Result<RemoteFiles, SftpError>>;
type ExecReply = oneshot::Sender<Result<CommandOutput, CommandError>>;

/// Why [`SessionInput::run_command`] gave no output.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CommandError {
    #[error("not connected")]
    Closed,
    /// Too much is queued for the session (a large paste, or it's still
    /// connecting); try again shortly.
    #[error("the session is busy")]
    Busy,
    #[error("the command didn’t finish within {0} seconds")]
    Timeout(u64),
    #[error("the server refused to run it")]
    Refused,
}

/// What the UI asks of a running session.
enum Command {
    Data(ShellId, Vec<u8>),
    Resize(PtySize),
    ReconnectNow,
    OpenFiles(FilesReply),
    Exec {
        command: String,
        limit: usize,
        timeout: Duration,
        reply: ExecReply,
    },
}

/// Sends keystrokes and size changes. Input sent while no shell is open
/// (connecting, or reconnecting) is discarded, never delivered late; only the
/// latest size is kept.
#[derive(Debug, Clone)]
pub struct SessionInput(mpsc::Sender<Command>, Arc<watch::Sender<bool>>);

impl SessionInput {
    /// Turns the server-stats channel on or off for this session (on when
    /// it opens). While on, a fixed command reads the server's counters on
    /// a channel of its own; see [`crate::STATS_COMMAND`].
    pub fn show_stats(&self, on: bool) {
        self.1
            .send_if_modified(|current| std::mem::replace(current, on) != on);
    }

    /// Skips the wait before the next reconnection attempt. While connected
    /// it checks the link first and reconnects only if it's dead.
    pub fn reconnect_now(&self) -> bool {
        self.0.try_send(Command::ReconnectNow).is_ok()
    }

    /// Queues keystrokes for `shell`, the one the user saw when typing. If
    /// that shell is gone by the time they arrive, they're dropped, so input
    /// never lands in a shell opened after it was typed. Returns `false` if
    /// the queue is full or the session is over.
    pub fn write(&self, shell: ShellId, bytes: impl Into<Vec<u8>>) -> bool {
        self.0.try_send(Command::Data(shell, bytes.into())).is_ok()
    }

    /// Opens SFTP on the session's current connection, beside the shell.
    /// Fails with [`SftpError::Closed`] while disconnected; after a
    /// reconnection, open it again.
    pub fn open_files(&self) -> impl Future<Output = Result<RemoteFiles, SftpError>> + use<> {
        let (reply, answer) = oneshot::channel();
        // Behind a full queue it waits its turn rather than failing.
        let queue = match self.0.try_send(Command::OpenFiles(reply)) {
            Err(TrySendError::Full(command)) => Some((self.0.clone(), command)),
            _ => None,
        };
        async move {
            if let Some((queue, command)) = queue {
                queue.send(command).await.map_err(|_| SftpError::Closed)?;
            }
            answer.await.unwrap_or(Err(SftpError::Closed))
        }
    }

    /// Runs `command` on the session's current connection, on a channel of
    /// its own (never in the user's shell), and returns at most `limit` bytes
    /// of output. Only for commands the user approved. Gives up after
    /// `timeout`, closing the channel; [`CommandError::Busy`] if the
    /// session's queue is full.
    pub fn run_command(
        &self,
        command: String,
        limit: usize,
        timeout: Duration,
    ) -> impl Future<Output = Result<CommandOutput, CommandError>> + use<> {
        let (reply, answer) = oneshot::channel();
        let sent = self.0.try_send(Command::Exec {
            command,
            limit,
            timeout,
            reply,
        });
        async move {
            match sent {
                Ok(()) => answer.await.unwrap_or(Err(CommandError::Closed)),
                Err(TrySendError::Full(_)) => Err(CommandError::Busy),
                Err(TrySendError::Closed(_)) => Err(CommandError::Closed),
            }
        }
    }

    /// The terminal's size; applies to the current shell and later ones.
    pub fn resize(&self, size: PtySize) -> bool {
        self.0.try_send(Command::Resize(size)).is_ok()
    }
}

#[derive(Clone)]
pub struct SessionService {
    core: AppCore,
    hosts: HostRepository,
    known_hosts: KnownHostRepository,
}

impl SessionService {
    pub(crate) fn new(
        core: AppCore,
        hosts: HostRepository,
        known_hosts: KnownHostRepository,
    ) -> Self {
        Self {
            core,
            hosts,
            known_hosts,
        }
    }

    /// Connects to a saved host and opens a shell of `size`.
    pub fn open(&self, host: HostId, size: PtySize) -> SessionHandle {
        self.open_in(&SessionGroup::new(), host, size)
    }

    /// Opens a shell of `size` on `group`'s connection to `host`, connecting
    /// first if the group has none (see [`SessionGroup`]).
    pub fn open_in(&self, group: &SessionGroup, host: HostId, size: PtySize) -> SessionHandle {
        let group = group.clone();
        let (events_tx, events_rx) = mpsc::channel(EVENT_QUEUE);
        let (input_tx, input_rx) = mpsc::channel(INPUT_QUEUE);
        let (stats_tx, stats_rx) = watch::channel(true);
        let service = self.clone();
        self.core.spawn(async move {
            let ui = events_tx.clone();
            tokio::select! {
                () = service.run(&group, host, size, events_tx, input_rx, stats_rx) => {}
                // The tab was closed: drop the connection.
                () = ui.closed() => {}
            }
        });
        SessionHandle {
            events: events_rx,
            input: SessionInput(input_tx, Arc::new(stats_tx)),
        }
    }

    async fn run(
        &self,
        group: &SessionGroup,
        id: HostId,
        mut size: PtySize,
        ui: mpsc::Sender<SessionEvent>,
        mut input: mpsc::Receiver<Command>,
        stats: watch::Receiver<bool>,
    ) {
        let mut shell_id = ShellId(0);
        // Failed attempts since the connection was lost.
        let mut attempt = 0;
        let mut established = false;
        loop {
            let (connection, fresh, mut shell) = match self.start_shell(group, id, size, &ui).await
            {
                Ok(started) => started,
                Err(failure) if established && failure.is_transient() => {
                    attempt += 1;
                    let reason = failure.to_string();
                    if !back_off(attempt, reason, &ui, &mut input, &mut size).await {
                        return;
                    }
                    continue;
                }
                Err(failure) => {
                    let _ = ui.send(SessionEvent::Failed(failure)).await;
                    return;
                }
            };
            // Nothing typed while connecting is sent late; only the latest
            // size still applies.
            let opened_at = size;
            while let Ok(pending) = input.try_recv() {
                if let Command::Resize(resized) = pending {
                    size = resized;
                }
            }
            if size != opened_at {
                let _ = shell.writer.send(ShellInput::Resize(size)).await;
            }
            established = true;
            attempt = 0;
            shell_id = ShellId(shell_id.0.wrapping_add(1));
            let _ = ui.send(SessionEvent::Connected { shell: shell_id }).await;

            let detect = async {
                // Once per connection, by the session that opened it.
                if fresh {
                    self.detect_os(id, &connection, ui.clone()).await;
                }
            };
            let pump = pump(
                &self.core,
                &connection,
                &mut shell,
                shell_id,
                &ui,
                &mut input,
                &mut size,
            );
            // Stats run beside the shell until it ends; they never end it.
            let stats = async {
                crate::stats::watch_stats(&connection, &ui, stats.clone()).await;
                std::future::pending::<Outcome>().await
            };
            let outcome = tokio::select! {
                (outcome, ()) = async { tokio::join!(pump, detect) } => outcome,
                outcome = stats => outcome,
            };
            match outcome {
                Outcome::Exited { exit_status } => {
                    let _ = ui.send(SessionEvent::Closed { exit_status }).await;
                    disconnect_if_last(group, connection).await;
                    return;
                }
                Outcome::UiGone => {
                    disconnect_if_last(group, connection).await;
                    return;
                }
                Outcome::Lost(reason) => {
                    tracing::info!(%reason, "connection lost; reconnecting");
                    // Don't wait on a goodbye the server will never see.
                    drop(connection);
                    if ui
                        .send(SessionEvent::ConnectionLost { reason })
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        }
    }

    /// Opens a shell of `size` on the group's connection, connecting first
    /// if there is none. `true` when this call connected.
    async fn start_shell(
        &self,
        group: &SessionGroup,
        id: HostId,
        size: PtySize,
        ui: &mpsc::Sender<SessionEvent>,
    ) -> Result<(Arc<Connection>, bool, Shell), SessionFailure> {
        let (connection, fresh) = {
            // Held while connecting, so the others wait and then share it.
            let mut slot = group.0.connection.lock().await;
            match slot.upgrade().filter(|c| !c.is_closed()) {
                Some(connection) => (connection, false),
                None => {
                    let mut remembered = group.0.remembered.lock().unwrap().clone();
                    let connected = self.connect(id, ui, &mut remembered).await;
                    *group.0.remembered.lock().unwrap() = remembered;
                    let connection = Arc::new(connected?);
                    *slot = Arc::downgrade(&connection);
                    (connection, true)
                }
            }
        };
        let _ = ui.send(SessionEvent::Stage(Stage::OpeningShell)).await;
        let opening = std::time::Instant::now();
        let shell = match connection.open_shell(size).await {
            Ok(shell) => {
                tracing::info!(ms = opening.elapsed().as_millis() as u64, "shell opened");
                shell
            }
            Err(error) => {
                disconnect_if_last(group, connection).await;
                return Err(error.into());
            }
        };
        if fresh {
            // Bookkeeping: the shell doesn't wait for it.
            let hosts = self.hosts.clone();
            tokio::spawn(async move {
                if let Err(error) = hosts
                    .mark_connected(id, time::OffsetDateTime::now_utc())
                    .await
                {
                    tracing::warn!(%error, "couldn't record the connection time");
                }
            });
        }
        Ok((connection, fresh, shell))
    }

    /// Fills in the host's OS the first time it connects, if the user hasn't.
    /// The database calls run on tasks of their own: closing the tab
    /// mustn't cut one short.
    async fn detect_os(&self, id: HostId, connection: &Connection, ui: mpsc::Sender<SessionEvent>) {
        let hosts = self.hosts.clone();
        let host = tokio::spawn(async move { hosts.get_host(id).await }).await;
        if !matches!(host, Ok(Ok(host)) if host.os == HostOs::Unknown) {
            return;
        }
        let Ok(Ok(output)) = tokio::time::timeout(
            DETECT_TIMEOUT,
            connection.run_command(DETECT_COMMAND, DETECT_LIMIT),
        )
        .await
        else {
            return;
        };
        let os = HostOs::detect(&String::from_utf8_lossy(&output.stdout));
        if os == HostOs::Unknown {
            return;
        }
        let hosts = self.hosts.clone();
        tokio::spawn(async move {
            // Only if still unknown: the user may have picked one meanwhile.
            if matches!(hosts.get_host(id).await, Ok(h) if h.os == HostOs::Unknown)
                && hosts.set_os(id, os).await.is_ok()
            {
                let _ = ui.send(SessionEvent::OsDetected(os)).await;
            }
        });
    }
}

/// Says goodbye unless another session of the group still uses it; then
/// dropping this reference is all. Counted under the group's lock, so no
/// other session can take the connection up meanwhile.
async fn disconnect_if_last(group: &SessionGroup, connection: Arc<Connection>) {
    let mut slot = group.0.connection.lock().await;
    if Arc::strong_count(&connection) > 1 {
        return;
    }
    // Ours alone: forget it, so the next session connects afresh.
    if std::ptr::eq(slot.as_ptr(), Arc::as_ptr(&connection)) {
        *slot = std::sync::Weak::new();
    }
    drop(slot);
    connection.disconnect().await;
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    use termon_hosts::{AuthMethod, HostDraft};
    use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

    use super::*;
    use crate::PasswordChange;

    /// Extra time opening SFTP takes, in milliseconds.
    static FILES_DELAY_MS: AtomicU64 = AtomicU64::new(0);

    pub(super) async fn slow_files() {
        let ms = FILES_DELAY_MS.load(Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }

    /// A session to `server`, connecting.
    fn open(rt: &tokio::runtime::Runtime, server: &TestServer) -> (AppCore, SessionHandle) {
        let core = AppCore::start_in_memory().unwrap();
        let draft = HostDraft {
            hostname: "127.0.0.1".into(),
            port: server.port.to_string(),
            username: USER.into(),
            auth_method: AuthMethod::Password,
            ..HostDraft::default()
        };
        let created = core
            .hosts()
            .create(draft, PasswordChange::Set(Secret::new(PASSWORD)));
        let host = rt.block_on(created).unwrap().id;
        let session = core.sessions().open(host, PtySize::cells(80, 24));
        (core, session)
    }

    /// A session with its shell open.
    fn connected(
        rt: &tokio::runtime::Runtime,
        server: &TestServer,
    ) -> (AppCore, SessionHandle, ShellId) {
        let (core, mut session) = open(rt, server);
        loop {
            match next(rt, &mut session) {
                SessionEvent::TrustHostKey { reply, .. } => reply.send(true).unwrap(),
                SessionEvent::Connected { shell } => return (core, session, shell),
                SessionEvent::Failed(failure) => panic!("{failure}"),
                _ => {}
            }
        }
    }

    fn next(rt: &tokio::runtime::Runtime, session: &mut SessionHandle) -> SessionEvent {
        let event = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(10), session.events.recv()).await
        });
        event
            .expect("an event in time")
            .expect("the session is open")
    }

    #[test]
    fn output_keeps_flowing_while_files_open() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
        server.serve_files(std::env::temp_dir());
        let (_core, mut session, shell) = connected(&rt, &server);

        FILES_DELAY_MS.store(2000, Ordering::Relaxed);
        let opening = session.input.open_files();
        assert!(session.input.write(shell, b"typed\r".to_vec()));
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut seen = Vec::new();
        while !seen.windows(5).any(|w| w == b"typed") {
            let left = deadline.saturating_duration_since(Instant::now());
            let event =
                rt.block_on(async { tokio::time::timeout(left, session.events.recv()).await });
            match event {
                Ok(Some(SessionEvent::Output(bytes))) => seen.extend(bytes),
                Ok(Some(_)) => {}
                Ok(None) => panic!("the session ended"),
                Err(_) => panic!("the shell waited for files to open"),
            }
        }
        assert!(rt.block_on(opening).is_ok());
        FILES_DELAY_MS.store(0, Ordering::Relaxed);
    }

    #[test]
    fn a_full_queue_is_busy_not_closed() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
        let (_core, mut session) = open(&rt, &server);
        // Unanswered, so nothing reads the queue meanwhile.
        let _question = loop {
            if let SessionEvent::TrustHostKey { reply, .. } = next(&rt, &mut session) {
                break reply;
            }
        };
        while session.input.write(ShellId(1), b"x".to_vec()) {}
        let run = session
            .input
            .run_command("true".into(), 64, Duration::from_secs(1));
        assert_eq!(rt.block_on(run), Err(CommandError::Busy));
    }
}
