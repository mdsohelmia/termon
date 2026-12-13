//! An in-process SSH server for tests (feature `testing`). Never enable it
//! in release builds.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod sftp;

use std::{
    borrow::Cow,
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

pub use russh::MethodKind;
use russh::{
    Channel, ChannelId, MethodSet,
    keys::{Algorithm, HashAlg, PrivateKey},
    server::{self, Auth, Msg, Response, Session, VerifiedPublicKey},
};
use ssh_key::{getrandom::SysRng, rand_core::UnwrapErr};
use tokio::{net::TcpListener, task::JoinHandle};

use crate::{AuthPlan, ConnectSpec};

pub const USER: &str = "alice";
pub const PASSWORD: &str = "correct horse";
pub const CODE: &str = "424242";

/// A fresh Ed25519 key.
pub fn random_key() -> PrivateKey {
    PrivateKey::random(&mut UnwrapErr(SysRng), Algorithm::Ed25519).unwrap()
}

/// What the server observed.
#[derive(Debug, Default)]
pub struct Seen {
    /// `(term, cols, rows)` of the PTY request.
    pub pty: Option<(String, u32, u32)>,
    pub resizes: Vec<(u32, u32)>,
    /// Every byte the client sent to shells, in order.
    pub input: Vec<u8>,
    /// Commands run without a terminal (`exec`), in order.
    pub commands: Vec<String>,
    /// Commands still running (`hang`, stats) whose channel the client
    /// closed, in order.
    pub closed: Vec<String>,
    /// Signals the client sent to running commands: `(command, signal)`.
    pub signals: Vec<(String, String)>,
    /// The client asked for agent forwarding on a shell.
    pub agent_requested: bool,
    /// What the forwarded agent answered to "list your keys" (the server
    /// asks as soon as forwarding is requested, or unasked with
    /// [`TestServer::probe_agent_unasked`]).
    pub agent_reply: Option<Vec<u8>>,
    /// The client refused the agent channel.
    pub agent_refused: bool,
}

/// `SSH_AGENTC_REQUEST_IDENTITIES`, framed.
pub const AGENT_LIST_KEYS: [u8; 5] = [0, 0, 0, 1, 11];

/// Opens an agent channel to the client, asks it to list keys and records
/// the answer (or the refusal) in `seen`.
fn probe_agent(handle: server::Handle, seen: Arc<Mutex<Seen>>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    tokio::spawn(async move {
        let Ok(channel) = handle.channel_open_agent().await else {
            seen.lock().unwrap().agent_refused = true;
            return;
        };
        let mut stream = channel.into_stream();
        if stream.write_all(&AGENT_LIST_KEYS).await.is_err() {
            return;
        }
        let mut len = [0u8; 4];
        let read = async {
            stream.read_exact(&mut len).await?;
            let mut body = vec![0u8; u32::from_be_bytes(len).min(4096) as usize];
            stream.read_exact(&mut body).await?;
            Ok::<_, std::io::Error>(body)
        };
        if let Ok(Ok(body)) = tokio::time::timeout(Duration::from_secs(5), read).await {
            let mut reply = len.to_vec();
            reply.extend(body);
            seen.lock().unwrap().agent_reply = Some(reply);
        }
    });
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[derive(Clone)]
struct Behaviour {
    methods: Vec<MethodKind>,
    client_key: Option<russh::keys::PublicKey>,
    seen: Arc<Mutex<Seen>>,
    /// The folder served over SFTP and whether OpenSSH's `posix-rename` is
    /// offered; `None` refuses the subsystem.
    files: Arc<Mutex<Option<(PathBuf, bool)>>>,
    /// Frames for the server-stats command; `None` fails it.
    stats: Arc<Mutex<Option<Vec<String>>>>,
    /// Open an agent channel on every shell, asked for or not.
    rogue_agent: Arc<std::sync::atomic::AtomicBool>,
    /// Close shell channels instead of answering the request.
    broken_shells: Arc<std::sync::atomic::AtomicBool>,
    /// Open session channels, until a subsystem takes one.
    channels: OpenChannels,
}

/// Per connection: a clone of the handler for a new connection starts empty.
#[derive(Default)]
struct OpenChannels(
    HashMap<ChannelId, Channel<Msg>>,
    /// Channels running SFTP: their data isn't shell input.
    std::collections::HashSet<ChannelId>,
    /// Exec channels whose command is still running, with the command.
    HashMap<ChannelId, String>,
);

impl Clone for OpenChannels {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Behaviour {
    /// Rejects like OpenSSH: every method stays available (russh's default
    /// drops the one that just failed).
    fn reject(&self) -> Auth {
        Auth::Reject {
            proceed_with_methods: Some(MethodSet::from(self.methods.as_slice())),
            partial_success: false,
        }
    }
}

impl server::Handler for Behaviour {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if user == USER && password == PASSWORD {
            Auth::Accept
        } else {
            self.reject()
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let expected = self.client_key.as_ref().map(|k| k.key_data());
        Ok(
            if user == USER && Some(key.public_key.key_data()) == expected {
                Auth::Accept
            } else {
                self.reject()
            },
        )
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let Some(mut response) = response else {
            // Ask for the password when it is the server's only way to take one,
            // otherwise for a one-time code.
            let label = if self.methods.contains(&MethodKind::Password) {
                "Code: "
            } else {
                "Password: "
            };
            return Ok(Auth::Partial {
                name: Cow::Borrowed("Verification"),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Owned(vec![(Cow::Owned(label.to_owned()), false)]),
            });
        };
        let answer = response.next().map(|b| b.to_vec()).unwrap_or_default();
        let expected = if self.methods.contains(&MethodKind::Password) {
            CODE
        } else {
            PASSWORD
        };
        Ok(if user == USER && answer == expected.as_bytes() {
            Auth::Accept
        } else {
            self.reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.0.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let root = self.files.lock().unwrap().clone();
        match (name, root, self.channels.0.remove(&channel)) {
            ("sftp", Some((root, posix_rename)), Some(open)) => {
                self.channels.1.insert(channel);
                session.channel_success(channel)?;
                let server = sftp::FolderServer::new(root, posix_rename);
                russh_sftp::server::run(open.into_stream(), server).await;
            }
            _ => session.channel_failure(channel)?,
        }
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _pw: u32,
        _ph: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.seen.lock().unwrap().pty = Some((term.to_owned(), cols, rows));
        session.channel_success(channel)?;
        Ok(())
    }

    async fn agent_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.seen.lock().unwrap().agent_requested = true;
        session.channel_success(channel)?;
        probe_agent(session.handle(), self.seen.clone());
        Ok(true)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self
            .broken_shells
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            session.close(channel)?;
            return Ok(());
        }
        // Some of the greeting before the reply: a client must keep it.
        session.data(channel, b"welcome\r\n".to_vec())?;
        session.channel_success(channel)?;
        if self.rogue_agent.load(std::sync::atomic::Ordering::Relaxed) {
            probe_agent(session.handle(), self.seen.clone());
        }
        // Bracketed paste on, as readline and zle do at a prompt.
        session.data(channel, b"\x1b[?2004h$ ".to_vec())?;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        self.seen
            .lock()
            .unwrap()
            .commands
            .push(String::from_utf8_lossy(command).into_owned());
        let stats = self.stats.lock().unwrap().clone();
        let running = || String::from_utf8_lossy(command).into_owned();
        if let (Some(frames), true) = (stats, contains(command, b"@sample")) {
            self.channels.2.insert(channel, running());
            // Like the real loop: frames, then the channel stays open.
            for frame in frames {
                session.data(channel, frame.into_bytes())?;
            }
            return Ok(());
        }
        if command.starts_with(b"cat /etc/os-release") {
            session.data(channel, b"NAME=\"Ubuntu\"\nID=ubuntu\n".to_vec())?;
            session.exit_status_request(channel, 0)?;
        } else if let Some(text) = command.strip_prefix(b"echo ") {
            let mut line = text.to_vec();
            line.push(b'\n');
            session.data(channel, line)?;
            session.exit_status_request(channel, 0)?;
        } else if let Some(text) = command.strip_prefix(b"warn ") {
            // stderr, and a failing status.
            session.extended_data(channel, 1, text.to_vec())?;
            session.exit_status_request(channel, 2)?;
        } else if command == b"hang" {
            // Never answers, for timeouts.
            self.channels.2.insert(channel, running());
            return Ok(());
        } else {
            session.exit_status_request(channel, 127)?;
        }
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(command) = self.channels.2.remove(&channel) {
            self.seen.lock().unwrap().closed.push(command);
        }
        Ok(())
    }

    async fn signal(
        &mut self,
        channel: ChannelId,
        signal: russh::Sig,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(command) = self.channels.2.get(&channel) {
            let name = format!("{signal:?}");
            self.seen
                .lock()
                .unwrap()
                .signals
                .push((command.clone(), name));
        }
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        cols: u32,
        rows: u32,
        _pw: u32,
        _ph: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.seen.lock().unwrap().resizes.push((cols, rows));
        let _ = session.channel_success(channel);
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.channels.1.contains(&channel) {
            return Ok(());
        }
        self.seen.lock().unwrap().input.extend_from_slice(data);
        if data == b"exit\r" {
            session.exit_status_request(channel, 3)?;
            session.eof(channel)?;
            session.close(channel)?;
        } else if let Some(bytes) = data
            .strip_prefix(b"flood ")
            .and_then(|rest| rest.strip_suffix(b"\r"))
            .and_then(|n| std::str::from_utf8(n).ok()?.parse::<usize>().ok())
        {
            // `flood N`: N bytes of numbered lines as fast as the client
            // takes them, then a prompt. For throughput tests.
            let handle = session.handle();
            tokio::spawn(async move {
                let mut line = 0u64;
                let mut sent = 0;
                while sent < bytes {
                    let mut chunk = Vec::with_capacity(32 * 1024);
                    while chunk.len() < 32 * 1024 - 32 && sent + chunk.len() < bytes {
                        line += 1;
                        chunk.extend_from_slice(format!("{line}\r\n").as_bytes());
                    }
                    sent += chunk.len();
                    if handle.data(channel, chunk).await.is_err() {
                        return;
                    }
                }
                let _ = handle.data(channel, b"flood done\r\n$ ".to_vec()).await;
            });
        } else if let Some(line) = data.strip_suffix(b"\r") {
            // Enter: the line editor lets go while the "command" runs, then
            // draws a fresh prompt, as bash and zsh do.
            let mut echo = line.to_vec();
            echo.extend_from_slice(b"\x1b[?2004l\r\n");
            session.data(channel, echo)?;
            session.data(channel, b"\x1b[?2004h$ ".to_vec())?;
        } else {
            session.data(channel, data.to_vec())?;
        }
        Ok(())
    }
}

/// A local SSH server on 127.0.0.1 with one account ([`USER`]). It accepts
/// [`PASSWORD`], the given client key, and keyboard-interactive ([`CODE`] when
/// password auth is also enabled, otherwise [`PASSWORD`]). Shells turn on
/// bracketed paste like a line editor, echo input, answer Enter with a new
/// `$ ` prompt, and end with status 3 on `exit\r`; `flood N\r` writes N
/// bytes of numbered lines, then `flood done` and a prompt. Commands run without a
/// terminal: `echo TEXT` prints TEXT, `warn TEXT` writes it to stderr and
/// exits 2, `hang` never finishes, others exit 127. Stops when dropped.
pub struct TestServer {
    pub port: u16,
    host_key: PrivateKey,
    methods: Vec<MethodKind>,
    client_key: Option<russh::keys::PublicKey>,
    seen: Arc<Mutex<Seen>>,
    files: Arc<Mutex<Option<(PathBuf, bool)>>>,
    stats: Arc<Mutex<Option<Vec<String>>>>,
    rogue_agent: Arc<std::sync::atomic::AtomicBool>,
    broken_shells: Arc<std::sync::atomic::AtomicBool>,
    connections: Arc<Mutex<Vec<JoinHandle<()>>>>,
    task: Option<JoinHandle<()>>,
}

impl TestServer {
    pub async fn start(methods: &[MethodKind], client_key: Option<russh::keys::PublicKey>) -> Self {
        Self::start_at(0, methods, client_key).await
    }

    /// Like [`TestServer::start`] on a given port (`0` picks one), with a new
    /// host key: restarting on the same port simulates a changed host key.
    pub async fn start_at(
        port: u16,
        methods: &[MethodKind],
        client_key: Option<russh::keys::PublicKey>,
    ) -> Self {
        let mut server = Self {
            port,
            host_key: random_key(),
            methods: methods.to_vec(),
            client_key,
            seen: Arc::new(Mutex::new(Seen::default())),
            files: Arc::new(Mutex::new(None)),
            stats: Arc::new(Mutex::new(None)),
            rogue_agent: Default::default(),
            broken_shells: Default::default(),
            connections: Arc::new(Mutex::new(Vec::new())),
            task: None,
        };
        server.listen().await;
        server
    }

    /// Goes away completely, as a rebooting server would: open connections
    /// are cut and new ones refused until [`TestServer::resume`].
    pub fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.drop_connections();
    }

    /// Accepts connections again on the same port, with the same host key.
    pub async fn resume(&mut self) {
        if self.task.is_none() {
            self.listen().await;
        }
    }

    async fn listen(&mut self) {
        let config = Arc::new(server::Config {
            methods: MethodSet::from(self.methods.as_slice()),
            keys: vec![self.host_key.clone()],
            auth_rejection_time: Duration::from_millis(1),
            auth_rejection_time_initial: Some(Duration::from_millis(0)),
            ..Default::default()
        });
        // A just-stopped server may still hold the port for a moment.
        let mut attempts = 0;
        let listener = loop {
            match TcpListener::bind(("127.0.0.1", self.port)).await {
                Ok(listener) => break listener,
                Err(_) if attempts < 50 => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => panic!("bind 127.0.0.1:{}: {e}", self.port),
            }
        };
        self.port = listener.local_addr().unwrap().port();
        let handler = Behaviour {
            methods: self.methods.clone(),
            client_key: self.client_key.clone(),
            seen: self.seen.clone(),
            files: self.files.clone(),
            stats: self.stats.clone(),
            rogue_agent: self.rogue_agent.clone(),
            broken_shells: self.broken_shells.clone(),
            channels: OpenChannels::default(),
        };
        let connections = self.connections.clone();
        self.task = Some(tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let config = config.clone();
                let handler = handler.clone();
                let connection = tokio::spawn(async move {
                    // Run the session inline, so aborting this task drops the
                    // socket like a network failure would.
                    if let Ok((_handle, session)) =
                        server::start_stream(config, stream, handler).await
                    {
                        let _ = session.await;
                    }
                });
                connections.lock().unwrap().push(connection);
            }
        }));
    }

    /// The host key's `SHA256:` fingerprint.
    pub fn fingerprint(&self) -> String {
        self.host_key
            .public_key()
            .fingerprint(HashAlg::Sha256)
            .to_string()
    }

    /// Cuts every open connection without a goodbye, as a network drop
    /// would. The server keeps accepting new ones.
    pub fn drop_connections(&self) {
        for connection in self.connections.lock().unwrap().drain(..) {
            connection.abort();
        }
    }

    /// Connections accepted so far that are still open.
    pub fn open_connections(&self) -> usize {
        let mut connections = self.connections.lock().unwrap();
        connections.retain(|c| !c.is_finished());
        connections.len()
    }

    /// Makes every new shell try the client's agent without asking, as a
    /// hostile server would.
    pub fn probe_agent_unasked(&self) {
        self.rogue_agent
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Makes the server close every new shell channel without answering the
    /// request, as a broken server would.
    pub fn break_shells(&self) {
        self.broken_shells
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Answers the server-stats command with these frames (each
    /// `@sample` … `@end`), then keeps the channel open. Without this it
    /// fails like a server without `sh`.
    pub fn serve_stats(&self, frames: Vec<String>) {
        *self.stats.lock().unwrap() = Some(frames);
    }

    /// Serves `root` as the server's `/` over SFTP, for new and open
    /// connections. Without it the `sftp` subsystem is refused.
    pub fn serve_files(&self, root: impl Into<PathBuf>) {
        *self.files.lock().unwrap() = Some((root.into(), true));
    }

    /// Like [`TestServer::serve_files`], for a server without OpenSSH's
    /// `posix-rename` extension (plain SFTP v3 renames).
    pub fn serve_files_without_posix_rename(&self, root: impl Into<PathBuf>) {
        *self.files.lock().unwrap() = Some((root.into(), false));
    }

    /// What the server has seen so far.
    pub fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.seen.lock().unwrap()
    }

    /// A spec connecting as [`USER`] with `auth`.
    pub fn spec(&self, auth: AuthPlan) -> ConnectSpec {
        ConnectSpec {
            host: "127.0.0.1".into(),
            port: self.port,
            user: USER.into(),
            auth,
            connect_timeout: Duration::from_secs(10),
            keepalive: None,
            forward_agent: None,
            prefer_host_key: None,
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop();
    }
}
