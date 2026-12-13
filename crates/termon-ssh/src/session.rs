//! An authenticated connection and the channels opened on it.

use russh::{
    Channel, ChannelMsg, Disconnect, Pty,
    client::{Handle, Msg},
};
use std::time::Duration;

use tokio::{sync::mpsc, time::timeout};
use tracing::debug;

use crate::{client::Client, error::SshError};

/// A channel's write half that ends the command when dropped before
/// [`CloseOnDrop::finished`]: russh's `Channel` doesn't, so a command given
/// up on would otherwise keep running on the server. It asks the server to
/// signal the command (TERM, then KILL) and closes the channel. Best
/// effort: many servers ignore signal requests, and closing the channel
/// doesn't always end what the command started.
struct CloseOnDrop(Option<russh::ChannelWriteHalf<Msg>>);

impl CloseOnDrop {
    fn new(channel: Channel<Msg>) -> (russh::ChannelReadHalf, Self) {
        let (read, write) = channel.split();
        (read, Self(Some(write)))
    }

    fn writer(&mut self) -> &russh::ChannelWriteHalf<Msg> {
        self.0.as_ref().expect("present until finished")
    }

    /// The server closed the channel: nothing to do on drop.
    fn finished(mut self) {
        self.0 = None;
    }
}

/// How long a command given up on gets between TERM and KILL.
const SIGNAL_GRACE: Duration = Duration::from_millis(100);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        let Some(write) = self.0.take() else {
            return;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    let _ = write.signal(russh::Sig::TERM).await;
                    tokio::time::sleep(SIGNAL_GRACE).await;
                    let _ = write.signal(russh::Sig::KILL).await;
                    let _ = write.close().await;
                });
            }
            Err(_) => debug!("command channel dropped outside a runtime"),
        }
    }
}

/// Requested terminal type. The Termon terminal implements it.
pub const TERM: &str = "xterm-256color";

/// Queued keystrokes/pastes per shell. Senders wait when it is full.
const INPUT_QUEUE: usize = 256;
/// Queued output chunks per shell. The pump stops reading (and SSH flow
/// control slows the server) when the terminal falls behind.
const OUTPUT_QUEUE: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
}

impl PtySize {
    pub fn cells(cols: u16, rows: u16) -> Self {
        Self {
            cols: cols.max(1),
            rows: rows.max(1),
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

/// The byte stream of a subsystem channel such as SFTP.
pub type SubsystemStream = russh::ChannelStream<Msg>;

/// An authenticated SSH connection. Dropping it closes the connection: it
/// says goodbye to the server at once, rather than waiting for every
/// channel to wind down.
pub struct Connection {
    /// Always `Some` until dropped.
    handle: Option<Handle<Client>>,
    /// Shells ask the server to forward the local agent.
    forward_agent: bool,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        if handle.is_closed() {
            return;
        }
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
                });
            }
            Err(_) => debug!("connection dropped outside a runtime"),
        }
    }
}

impl Connection {
    pub(crate) fn new(handle: Handle<Client>, forward_agent: bool) -> Self {
        Self {
            handle: Some(handle),
            forward_agent,
        }
    }

    /// Shells on this connection forward the local SSH agent.
    pub fn forwards_agent(&self) -> bool {
        self.forward_agent
    }

    fn handle(&self) -> &Handle<Client> {
        self.handle.as_ref().expect("the handle lives until drop")
    }

    pub fn is_closed(&self) -> bool {
        self.handle().is_closed()
    }

    /// Opens an interactive login shell on a pseudo-terminal.
    pub async fn open_shell(&self, size: PtySize) -> Result<Shell, SshError> {
        let mut channel = self.handle().channel_open_session().await?;
        let modes = [
            (Pty::ECHO, 1),
            (Pty::ICRNL, 1),
            (Pty::IUTF8, 1),
            (Pty::TTY_OP_ISPEED, 38400),
            (Pty::TTY_OP_OSPEED, 38400),
        ];
        channel
            .request_pty(
                true,
                TERM,
                size.cols.into(),
                size.rows.into(),
                size.pixel_width.into(),
                size.pixel_height.into(),
                &modes,
            )
            .await?;
        if self.forward_agent {
            channel.agent_forward(true).await?;
        }
        // Sent without waiting, as OpenSSH does: the replies come back in
        // order, one round trip for all of them.
        channel.request_shell(true).await?;
        let mut early = Vec::new();
        await_reply_keeping(&mut channel, &mut early).await?;
        if self.forward_agent {
            // A server that doesn't allow it says no; the shell opens anyway.
            if let Err(error) = await_reply_keeping(&mut channel, &mut early).await {
                debug!(%error, "the server declined agent forwarding");
            }
        }
        await_reply_keeping(&mut channel, &mut early).await?;
        Ok(Shell::spawn(channel, early))
    }

    /// Opens the server's SFTP subsystem and returns its byte stream, for
    /// `termon-sftp`. Fails with [`SshError::ChannelRefused`] when the
    /// server has no SFTP.
    pub async fn open_sftp(&self) -> Result<SubsystemStream, SshError> {
        let mut channel = self.handle().channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        await_reply(&mut channel).await?;
        Ok(channel.into_stream())
    }

    /// Runs a fixed, long-running `command` without a terminal and returns
    /// its stdout as a stream. Never pass user input here. Dropping the
    /// stream closes the channel; the server's next write to it then fails,
    /// which ends the command.
    pub async fn exec_stream(&self, command: &str) -> Result<SubsystemStream, SshError> {
        let mut channel = self.handle().channel_open_session().await?;
        channel.exec(true, command).await?;
        await_reply(&mut channel).await?;
        Ok(channel.into_stream())
    }

    /// Runs `command` without a terminal on a channel of its own and
    /// collects at most `limit` bytes of stdout and stderr together. Only
    /// fixed commands, or ones the user approved, belong here: the server's
    /// shell interprets it. Callers bound the time with their own timeout:
    /// dropping the future asks the server to end the command and closes
    /// its channel.
    pub async fn run_command(
        &self,
        command: &str,
        limit: usize,
    ) -> Result<CommandOutput, SshError> {
        let channel = self.handle().channel_open_session().await?;
        let (mut channel, mut closer) = CloseOnDrop::new(channel);
        closer.writer().exec(true, command).await?;
        let mut output = CommandOutput::default();
        let keep = |into: &mut Vec<u8>, data: &[u8], used: usize, truncated: &mut bool| {
            let room = limit.saturating_sub(used);
            *truncated |= data.len() > room;
            into.extend_from_slice(&data[..data.len().min(room)]);
        };
        while let Some(msg) = channel.wait().await {
            let used = output.stdout.len() + output.stderr.len();
            match msg {
                ChannelMsg::Data { data } => {
                    keep(&mut output.stdout, &data, used, &mut output.truncated)
                }
                ChannelMsg::ExtendedData { data, ext: 1 } => {
                    keep(&mut output.stderr, &data, used, &mut output.truncated)
                }
                ChannelMsg::ExitStatus { exit_status } => output.status = Some(exit_status),
                ChannelMsg::Failure => return Err(SshError::ChannelRefused),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        closer.finished();
        Ok(output)
    }

    /// Asks the server for a reply and waits at most `limit` for it. `false`
    /// means the connection is gone or not answering: after the computer
    /// wakes from sleep, or when the network changed underneath it.
    pub async fn ping(&self, limit: Duration) -> bool {
        if self.handle().is_closed() {
            return false;
        }
        // `send_ping` also returns when the session ends without an answer,
        // so check again afterwards.
        matches!(timeout(limit, self.handle().send_ping()).await, Ok(Ok(())))
            && !self.handle().is_closed()
    }

    /// Says goodbye to the server and closes the connection.
    pub async fn disconnect(&self) {
        let _ = self
            .handle()
            .disconnect(Disconnect::ByApplication, "", "en")
            .await;
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status: Option<u32>,
    pub stdout: Vec<u8>,
    /// What the command wrote to stderr, within the same limit as stdout.
    pub stderr: Vec<u8>,
    /// Output was dropped because stdout and stderr together passed the limit.
    pub truncated: bool,
}

/// Waits for the server's answer to a request sent with `want_reply`.
async fn await_reply(channel: &mut Channel<Msg>) -> Result<(), SshError> {
    await_reply_keeping(channel, &mut Vec::new()).await
}

/// Output kept while a shell's requests are answered. A server that
/// sends more before saying yes isn't behaving like a shell.
const EARLY_OUTPUT_LIMIT: usize = 1024 * 1024;

/// [`await_reply`], keeping output that arrives before the reply (at most
/// [`EARLY_OUTPUT_LIMIT`] in all).
async fn await_reply_keeping(
    channel: &mut Channel<Msg>,
    early: &mut Vec<Vec<u8>>,
) -> Result<(), SshError> {
    let mut kept: usize = early.iter().map(Vec::len).sum();
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                kept += data.len();
                if kept > EARLY_OUTPUT_LIMIT {
                    return Err(SshError::Misbehaved(
                        "too much output before the shell started",
                    ));
                }
                early.push(data.to_vec());
            }
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure) => return Err(SshError::ChannelRefused),
            Some(ChannelMsg::Close) => {
                return Err(SshError::Misbehaved(
                    "it closed the channel without answering",
                ));
            }
            // The session ended: the connection itself is gone.
            None => return Err(SshError::Disconnected("the connection closed".into())),
            Some(_) => {}
        }
    }
}

/// Input to a running shell.
#[derive(Debug)]
pub enum ShellInput {
    Data(Vec<u8>),
    Resize(PtySize),
}

/// Output from a running shell.
#[derive(Debug, PartialEq, Eq)]
pub enum ShellOutput {
    Data(Vec<u8>),
    /// The shell ended: it exited, or the server closed it. Carries the exit
    /// status if the server sent one.
    Closed {
        exit_status: Option<u32>,
    },
    /// The connection dropped before the shell ended. The remote shell may
    /// still be running; this one can't be reached any more.
    Lost(String),
}

/// Sends input to a shell. Cheap to clone. When every writer is dropped the
/// channel is closed.
#[derive(Debug, Clone)]
pub struct ShellWriter(mpsc::Sender<ShellInput>);

impl ShellWriter {
    /// Waits for room in the queue. Fails once the shell has closed.
    pub async fn send(&self, input: ShellInput) -> Result<(), SshError> {
        self.0
            .send(input)
            .await
            .map_err(|_| SshError::Disconnected("the shell has closed".into()))
    }

    /// Queues without waiting; hands the input back if the queue is full or
    /// the shell has closed.
    pub fn try_send(&self, input: ShellInput) -> Result<(), ShellInput> {
        self.0.try_send(input).map_err(|e| e.into_inner())
    }

    pub fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// A running PTY shell. Read `output` until [`ShellOutput::Closed`]; write
/// through `writer`.
pub struct Shell {
    pub writer: ShellWriter,
    pub output: mpsc::Receiver<ShellOutput>,
}

impl Shell {
    /// Starts pumping `channel`, after the output that came with its
    /// replies.
    fn spawn(channel: Channel<Msg>, early: Vec<Vec<u8>>) -> Self {
        let (in_tx, in_rx) = mpsc::channel(INPUT_QUEUE);
        let (out_tx, out_rx) = mpsc::channel(OUTPUT_QUEUE.max(early.len()));
        for data in early {
            let _ = out_tx.try_send(ShellOutput::Data(data));
        }
        tokio::spawn(pump(channel, in_rx, out_tx));
        Self {
            writer: ShellWriter(in_tx),
            output: out_rx,
        }
    }
}

async fn pump(
    mut channel: Channel<Msg>,
    mut input: mpsc::Receiver<ShellInput>,
    output: mpsc::Sender<ShellOutput>,
) {
    let mut exit_status = None;
    // Set once the server says the shell is done (exit status, signal or
    // end of output): a close after that is a normal end, not a lost link.
    let mut finishing = false;
    let mut writers_gone = false;
    let end = loop {
        tokio::select! {
            msg = channel.wait() => match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    if output.send(ShellOutput::Data(data.to_vec())).await.is_err() {
                        // Nobody is reading: the terminal was closed.
                        let _ = channel.close().await;
                        return;
                    }
                }
                Some(ChannelMsg::ExitStatus { exit_status: status }) => {
                    exit_status = Some(status);
                    finishing = true;
                }
                Some(ChannelMsg::ExitSignal { .. } | ChannelMsg::Eof) => finishing = true,
                Some(ChannelMsg::Close) => break ShellOutput::Closed { exit_status },
                // The session task ended without closing the channel: the
                // connection itself is gone.
                None if finishing => break ShellOutput::Closed { exit_status },
                None => break ShellOutput::Lost("the connection was lost".into()),
                Some(_) => {}
            },
            next = input.recv(), if !writers_gone => match next {
                Some(ShellInput::Data(bytes)) => {
                    if let Err(e) = channel.data(&bytes[..]).await {
                        debug!("shell write failed: {e}");
                        break ShellOutput::Lost("the connection was lost".into());
                    }
                }
                Some(ShellInput::Resize(size)) => {
                    let _ = channel
                        .window_change(
                            size.cols.into(),
                            size.rows.into(),
                            size.pixel_width.into(),
                            size.pixel_height.into(),
                        )
                        .await;
                }
                None => {
                    writers_gone = true;
                    let _ = channel.close().await;
                }
            },
        }
    };
    let _ = output.send(end).await;
}
