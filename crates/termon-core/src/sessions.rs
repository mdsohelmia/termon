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

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use termon_hosts::{AuthMethod, Host, HostId, HostOs};
use termon_secrets::{Secret, SecretSlot};
use termon_ssh::{
    AuthPlan, ChallengeField, ConnectSpec, Connection, Event, HostKeyVerdict, PtySize,
    SecretRequest, ServerKey, Shell, ShellInput, ShellOutput, SshError, Stage,
};
use termon_storage::{HostRepository, KnownHost, KnownHostRepository};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, watch};

use crate::{AppCore, CoreError, RemoteFiles, SftpError};

/// Session events queued for the UI. Output waits (backpressure) when full.
const EVENT_QUEUE: usize = 256;
/// Keystrokes and pastes queued for the server.
const INPUT_QUEUE: usize = 256;
/// Bound on the OS-detection command, in time and output.
const DETECT_TIMEOUT: Duration = Duration::from_secs(5);
const DETECT_LIMIT: usize = 8 * 1024;
const DETECT_COMMAND: &str = "cat /etc/os-release 2>/dev/null || uname -s";
/// Output chunks waiting together are merged up to this size, so a flood
/// reaches the terminal in few large pieces rather than many small ones.
const OUTPUT_CHUNK: usize = 64 * 1024;
/// Pause before the first reconnection retry; it doubles after each failure.
const RECONNECT_FIRST_DELAY: Duration = Duration::from_secs(1);
const RECONNECT_MAX_DELAY: Duration = Duration::from_secs(30);
/// How often the session checks whether the computer slept.
const WAKE_TICK: Duration = Duration::from_secs(2);
/// A wall-clock jump this much larger than a tick means it slept.
const WAKE_GAP: Duration = Duration::from_secs(10);
/// Typing that gets no output for this long makes the session check the link.
const QUIET_AFTER_INPUT: Duration = Duration::from_secs(5);
/// How long opening SFTP may take.
const FILES_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a link check waits for the server.
const PING_TIMEOUT: Duration = Duration::from_secs(5);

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

/// What the UI asks of a running session.
enum Command {
    Data(ShellId, Vec<u8>),
    Resize(PtySize),
    ReconnectNow,
    OpenFiles(FilesReply),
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

    /// Opens SFTP on the session's current connection. Fails with
    /// [`SftpError::Closed`] while disconnected; after a reconnection, open
    /// it again.
    pub fn open_files(&self) -> impl Future<Output = Result<RemoteFiles, SftpError>> + use<> {
        let (reply, answer) = oneshot::channel();
        let sent = self.0.try_send(Command::OpenFiles(reply)).is_ok();
        async move {
            if !sent {
                return Err(SftpError::Closed);
            }
            answer.await.unwrap_or(Err(SftpError::Closed))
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
                    disconnect_if_last(connection).await;
                    return;
                }
                Outcome::UiGone => {
                    disconnect_if_last(connection).await;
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
        let shell = match connection.open_shell(size).await {
            Ok(shell) => shell,
            Err(error) => {
                disconnect_if_last(connection).await;
                return Err(error.into());
            }
        };
        if fresh
            && let Err(error) = self
                .hosts
                .mark_connected(id, time::OffsetDateTime::now_utc())
                .await
        {
            tracing::warn!(%error, "couldn't record the connection time");
        }
        Ok((connection, fresh, shell))
    }

    async fn connect(
        &self,
        id: HostId,
        ui: &mpsc::Sender<SessionEvent>,
        remembered: &mut Remembered,
    ) -> Result<Connection, SessionFailure> {
        let host = self.hosts.get_host(id).await.map_err(CoreError::from)?;
        // Ask for the kind of key already trusted, so a server with several
        // keys presents that one rather than looking changed.
        let prefer_host_key = match self.known_hosts.get(&host.hostname, host.port).await {
            Ok(known) => known.map(|k| k.algorithm),
            Err(error) => {
                tracing::warn!(%error, "couldn't read the saved host key");
                None
            }
        };
        let spec = ConnectSpec {
            prefer_host_key,
            user: login_name(&host)?,
            auth: remembered.apply(self.auth_plan(&host).await?),
            host: host.hostname.clone(),
            port: host.port,
            connect_timeout: Duration::from_secs(
                host.connection.connect_timeout_secs.max(1).into(),
            ),
            keepalive: match host.connection.keepalive_interval_secs {
                0 => None,
                secs => Some(Duration::from_secs(secs.into())),
            },
            // Only for hosts it's turned on for, and only with a local agent.
            forward_agent: host
                .connection
                .forward_agent
                .then(|| std::env::var_os("SSH_AUTH_SOCK"))
                .flatten()
                .map(std::path::PathBuf::from),
        };
        let (engine_tx, mut engine_rx) = mpsc::channel(16);
        let connect = termon_ssh::connect(spec, engine_tx);
        tokio::pin!(connect);
        loop {
            tokio::select! {
                result = &mut connect => return result.map_err(SessionFailure::from),
                Some(event) = engine_rx.recv() => self.relay(event, ui, remembered).await,
            }
        }
    }

    async fn auth_plan(&self, host: &Host) -> Result<AuthPlan, CoreError> {
        Ok(match host.auth_method {
            AuthMethod::Password => {
                let saved = if host.password_saved {
                    let slot = SecretSlot::HostPassword(host.id.as_uuid());
                    self.core.with_secrets(move |store| store.get(slot)).await?
                } else {
                    None
                };
                AuthPlan::Password { saved }
            }
            AuthMethod::PublicKey => {
                let key_id = host.key_id.ok_or(CoreError::NotFound("key"))?;
                let key = self.core.keys().get(key_id).await?;
                let (private_key, passphrase) = self.core.keys().secrets(key_id).await?;
                AuthPlan::Key {
                    name: key.name,
                    private_key: private_key.ok_or(CoreError::NotFound("private key"))?,
                    passphrase,
                }
            }
            AuthMethod::Agent => AuthPlan::Agent,
            AuthMethod::KeyboardInteractive => AuthPlan::KeyboardInteractive,
        })
    }

    /// Answers host-key questions from `known_hosts` and forwards the rest.
    async fn relay(
        &self,
        event: Event,
        ui: &mpsc::Sender<SessionEvent>,
        remembered: &mut Remembered,
    ) {
        match event {
            Event::Stage(stage) => {
                let _ = ui.send(SessionEvent::Stage(stage)).await;
            }
            Event::Banner(text) => {
                let _ = ui.send(SessionEvent::Banner(text)).await;
            }
            Event::VerifyHostKey { key, reply } => {
                let verdict = self.verify(key, ui).await;
                let _ = reply.send(verdict);
            }
            Event::Secret { request, reply } => {
                // Pass the answer through, keeping it for reconnections.
                let password = matches!(request, SecretRequest::Password { .. });
                let (to_ui, answer) = oneshot::channel();
                if ui
                    .send(SessionEvent::Secret {
                        request,
                        reply: to_ui,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                let answer = answer.await.ok().flatten();
                if let Some(secret) = &answer {
                    let slot = if password {
                        &mut remembered.password
                    } else {
                        &mut remembered.passphrase
                    };
                    *slot = Some(secret.clone());
                }
                let _ = reply.send(answer);
            }
            Event::Challenge {
                name,
                instructions,
                fields,
                reply,
            } => {
                let _ = ui
                    .send(SessionEvent::Challenge {
                        name,
                        instructions,
                        fields,
                        reply,
                    })
                    .await;
            }
        }
    }

    async fn verify(&self, key: ServerKey, ui: &mpsc::Sender<SessionEvent>) -> HostKeyVerdict {
        match self.known_hosts.get(&key.host, key.port).await {
            Ok(Some(saved)) if saved.fingerprint == key.fingerprint => {
                return HostKeyVerdict::Trusted;
            }
            Ok(Some(saved)) => {
                tracing::warn!(host = %key.host, port = key.port, "host key changed; connection blocked");
                return HostKeyVerdict::Mismatch {
                    expected: saved.fingerprint,
                };
            }
            Ok(None) => {}
            Err(error) => {
                // Without the saved key there's no way to tell "unknown" from
                // "changed", so don't ask.
                tracing::error!(%error, "couldn't read known hosts");
                return HostKeyVerdict::Rejected;
            }
        }
        let (reply, answer) = oneshot::channel();
        if ui
            .send(SessionEvent::TrustHostKey {
                key: key.clone(),
                reply,
            })
            .await
            .is_err()
            || answer.await != Ok(true)
        {
            return HostKeyVerdict::Rejected;
        }
        match self
            .known_hosts
            .trust(
                &key.host,
                key.port,
                &key.algorithm,
                &key.public_key,
                &key.fingerprint,
            )
            .await
        {
            Ok(_) => HostKeyVerdict::Trusted,
            Err(error) => {
                tracing::error!(%error, "couldn't save the trusted host key");
                HostKeyVerdict::Rejected
            }
        }
    }

    /// Fills in the host's OS the first time it connects, if the user hasn't.
    async fn detect_os(&self, id: HostId, connection: &Connection, ui: mpsc::Sender<SessionEvent>) {
        let Ok(host) = self.hosts.get_host(id).await else {
            return;
        };
        if host.os != HostOs::Unknown {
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
        // Only if still unknown: the user may have picked one meanwhile.
        if matches!(self.hosts.get_host(id).await, Ok(h) if h.os == HostOs::Unknown)
            && self.hosts.set_os(id, os).await.is_ok()
        {
            let _ = ui.send(SessionEvent::OsDetected(os)).await;
        }
    }
}

/// Secrets the user typed during this session, so a reconnection doesn't
/// ask again. Memory only (zeroized on drop), gone when the tab closes.
#[derive(Default, Clone)]
struct Remembered {
    password: Option<Secret>,
    passphrase: Option<Secret>,
}

impl Remembered {
    /// Prefers what the user typed over what's saved: it's the newer answer.
    fn apply(&self, plan: AuthPlan) -> AuthPlan {
        match plan {
            AuthPlan::Password { saved } => AuthPlan::Password {
                saved: self.password.clone().or(saved),
            },
            AuthPlan::Key {
                name,
                private_key,
                passphrase,
            } => AuthPlan::Key {
                name,
                private_key,
                passphrase: self.passphrase.clone().or(passphrase),
            },
            other => other,
        }
    }
}

/// Says goodbye unless another session of the group still uses it; then
/// dropping this reference is all.
async fn disconnect_if_last(connection: Arc<Connection>) {
    if Arc::strong_count(&connection) == 1 {
        connection.disconnect().await;
    }
}

/// How a shell's run ended.
enum Outcome {
    Exited {
        exit_status: Option<u32>,
    },
    Lost(String),
    /// The tab was closed.
    UiGone,
}

enum Step {
    Output(Option<ShellOutput>),
    Command(Option<Command>),
    Tick,
}

/// Moves output to the UI and input to the shell until the shell ends or
/// the link drops. Also notices dead links early: after the computer wakes
/// from sleep, and when typing gets no answer.
async fn pump(
    core: &AppCore,
    connection: &Connection,
    shell: &mut Shell,
    id: ShellId,
    ui: &mpsc::Sender<SessionEvent>,
    input: &mut mpsc::Receiver<Command>,
    size: &mut PtySize,
) -> Outcome {
    let mut pending = None;
    let mut ticker = tokio::time::interval(WAKE_TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Monotonic clocks stop while asleep; the wall clock doesn't.
    let mut wall = SystemTime::now();
    let mut unanswered_since: Option<Instant> = None;
    loop {
        let step = match pending.take() {
            Some(output) => Step::Output(Some(output)),
            None => tokio::select! {
                output = shell.output.recv() => Step::Output(output),
                command = input.recv() => Step::Command(command),
                _ = ticker.tick() => Step::Tick,
            },
        };
        match step {
            Step::Output(Some(ShellOutput::Data(mut bytes))) => {
                unanswered_since = None;
                while bytes.len() < OUTPUT_CHUNK {
                    match shell.output.try_recv() {
                        Ok(ShellOutput::Data(more)) => bytes.extend_from_slice(&more),
                        Ok(other) => {
                            pending = Some(other);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                if ui.send(SessionEvent::Output(bytes)).await.is_err() {
                    return Outcome::UiGone;
                }
            }
            Step::Output(Some(ShellOutput::Closed { exit_status })) => {
                return Outcome::Exited { exit_status };
            }
            Step::Output(Some(ShellOutput::Lost(reason))) => return Outcome::Lost(reason),
            Step::Output(None) => return Outcome::Exited { exit_status: None },
            Step::Command(Some(Command::Resize(resized))) => {
                *size = resized;
                let _ = shell.writer.send(ShellInput::Resize(resized)).await;
            }
            Step::Command(Some(Command::Data(for_shell, bytes))) => {
                // Typed for an earlier shell: never replay it into this one.
                if for_shell == id {
                    unanswered_since.get_or_insert_with(Instant::now);
                    // A failed write shows up as `Lost` on the output side.
                    let _ = shell.writer.send(ShellInput::Data(bytes)).await;
                }
            }
            Step::Command(Some(Command::ReconnectNow)) => {
                if !connection.ping(PING_TIMEOUT).await {
                    return Outcome::Lost("the server isn’t responding".into());
                }
            }
            Step::Command(Some(Command::OpenFiles(reply))) => {
                // Output waits meanwhile, so keep it short.
                let open = async {
                    match connection.open_sftp().await {
                        Ok(stream) => termon_sftp::RemoteFs::start(stream)
                            .await
                            .map(|fs| RemoteFiles::new(fs, core.clone())),
                        Err(SshError::ChannelRefused) => Err(SftpError::Unavailable),
                        Err(_) => Err(SftpError::Closed),
                    }
                };
                let opened = tokio::time::timeout(FILES_TIMEOUT, open)
                    .await
                    .unwrap_or(Err(SftpError::Timeout));
                let _ = reply.send(opened);
            }
            Step::Command(None) => return Outcome::UiGone,
            Step::Tick => {
                let now = SystemTime::now();
                let slept = now
                    .duration_since(wall)
                    .is_ok_and(|elapsed| elapsed > WAKE_TICK + WAKE_GAP);
                wall = now;
                let quiet = unanswered_since.is_some_and(|t| t.elapsed() >= QUIET_AFTER_INPUT);
                if slept || quiet {
                    unanswered_since = None;
                    if !connection.ping(PING_TIMEOUT).await {
                        return Outcome::Lost(
                            if slept {
                                "the connection didn’t survive sleep"
                            } else {
                                "the server stopped responding"
                            }
                            .into(),
                        );
                    }
                }
            }
        }
    }
}

/// Waits before reconnection attempt `attempt + 1`, or until the user asks
/// to retry now. Returns `false` if the tab was closed.
async fn back_off(
    attempt: u32,
    reason: String,
    ui: &mpsc::Sender<SessionEvent>,
    input: &mut mpsc::Receiver<Command>,
    size: &mut PtySize,
) -> bool {
    let delay = reconnect_delay(attempt);
    if ui
        .send(SessionEvent::Reconnecting {
            attempt,
            delay,
            reason,
        })
        .await
        .is_err()
    {
        return false;
    }
    let wait = tokio::time::sleep(delay);
    tokio::pin!(wait);
    loop {
        tokio::select! {
            () = &mut wait => return true,
            command = input.recv() => match command {
                Some(Command::ReconnectNow) => return true,
                Some(Command::Resize(resized)) => *size = resized,
                // Typing while disconnected goes nowhere.
                Some(Command::Data(..)) => {}
                Some(Command::OpenFiles(reply)) => {
                    let _ = reply.send(Err(SftpError::Closed));
                }
                None => return false,
            },
        }
    }
}

/// 1 s, 2 s, 4 s … up to 30 s.
fn reconnect_delay(attempt: u32) -> Duration {
    let doublings = attempt.saturating_sub(1).min(5);
    (RECONNECT_FIRST_DELAY * 2u32.pow(doublings)).min(RECONNECT_MAX_DELAY)
}

fn login_name(host: &Host) -> Result<String, CoreError> {
    if !host.username.is_empty() {
        return Ok(host.username.clone());
    }
    ["USER", "LOGNAME"]
        .into_iter()
        .find_map(|var| std::env::var(var).ok().filter(|v| !v.is_empty()))
        .ok_or(CoreError::MissingUsername)
}

/// Saved host keys.
#[derive(Clone)]
pub struct KnownHostService {
    core: AppCore,
    repo: KnownHostRepository,
}

impl KnownHostService {
    pub(crate) fn new(core: AppCore, repo: KnownHostRepository) -> Self {
        Self { core, repo }
    }

    pub fn get(
        &self,
        host: &str,
        port: u16,
    ) -> impl Future<Output = Result<Option<KnownHost>, CoreError>> + use<> {
        let repo = self.repo.clone();
        let host = host.to_owned();
        self.core
            .run(async move { Ok(repo.get(&host, port).await?) })
    }

    pub fn list(&self) -> impl Future<Output = Result<Vec<KnownHost>, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move { Ok(repo.list().await?) })
    }

    /// Forgets the saved key, so the next connection asks again. The only way
    /// past a changed host key.
    pub fn remove(
        &self,
        host: &str,
        port: u16,
    ) -> impl Future<Output = Result<bool, CoreError>> + use<> {
        let repo = self.repo.clone();
        let host = host.to_owned();
        self.core
            .run(async move { Ok(repo.remove(&host, port).await?) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_pauses_double_up_to_thirty_seconds() {
        let secs: Vec<u64> = (1..=8).map(|n| reconnect_delay(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 30, 30, 30]);
    }
}
