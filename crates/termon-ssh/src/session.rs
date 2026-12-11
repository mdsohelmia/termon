//! An authenticated connection and the channels opened on it.

use russh::{
    Channel, ChannelMsg, Disconnect, Pty,
    client::{Handle, Msg},
};
use std::time::Duration;

use tokio::{sync::mpsc, time::timeout};
use tracing::debug;

use crate::{client::Client, error::SshError};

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
        await_reply(&mut channel).await?;
        if self.forward_agent {
            // A server that doesn't allow it says no; the shell opens anyway.
            channel.agent_forward(true).await?;
            if let Err(error) = await_reply(&mut channel).await {
                debug!(%error, "the server declined agent forwarding");
            }
        }
        channel.request_shell(true).await?;
        await_reply(&mut channel).await?;
        Ok(Shell::spawn(channel))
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

    /// Runs a fixed `command` without a terminal and collects at most `limit`
    /// bytes of stdout. Never pass user input here. Callers bound the time
    /// with their own timeout.
    pub async fn run_command(
        &self,
        command: &str,
        limit: usize,
    ) -> Result<CommandOutput, SshError> {
        let mut channel = self.handle().channel_open_session().await?;
        channel.exec(true, command).await?;
        let mut output = CommandOutput::default();
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => {
                    let room = limit.saturating_sub(output.stdout.len());
                    output
                        .stdout
                        .extend_from_slice(&data[..data.len().min(room)]);
                }
                ChannelMsg::ExitStatus { exit_status } => output.status = Some(exit_status),
                ChannelMsg::Failure => return Err(SshError::ChannelRefused),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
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
}

/// Waits for the server's answer to a request sent with `want_reply`.
async fn await_reply(channel: &mut Channel<Msg>) -> Result<(), SshError> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure) => return Err(SshError::ChannelRefused),
            Some(ChannelMsg::Close) | None => {
                return Err(SshError::Disconnected("the channel closed".into()));
            }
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
    fn spawn(channel: Channel<Msg>) -> Self {
        let (in_tx, in_rx) = mpsc::channel(INPUT_QUEUE);
        let (out_tx, out_rx) = mpsc::channel(OUTPUT_QUEUE);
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
