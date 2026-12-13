//! A running shell: output to the UI, input to the server, and the pauses
//! between reconnection attempts.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use termon_ssh::{Connection, PtySize, Shell, ShellInput, ShellOutput, SshError};
use tokio::sync::mpsc;

use super::{Command, CommandError, SessionEvent, ShellId};
use crate::{AppCore, RemoteFiles, SftpError};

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

/// How a shell's run ended.
pub(super) enum Outcome {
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
pub(super) async fn pump(
    core: &AppCore,
    connection: &Arc<Connection>,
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
            Step::Command(Some(Command::Exec {
                command,
                limit,
                timeout,
                reply,
            })) => {
                // Beside the shell: a slow command mustn't hold up output.
                let connection = connection.clone();
                tokio::spawn(async move {
                    let run = connection.run_command(&command, limit);
                    let result = match tokio::time::timeout(timeout, run).await {
                        Ok(Ok(output)) => Ok(output),
                        Ok(Err(SshError::ChannelRefused)) => Err(CommandError::Refused),
                        Ok(Err(_)) => Err(CommandError::Closed),
                        Err(_) => Err(CommandError::Timeout(timeout.as_secs())),
                    };
                    let _ = reply.send(result);
                });
            }
            Step::Command(Some(Command::OpenFiles(reply))) => {
                // Beside the shell too: output mustn't wait for SFTP.
                let (connection, core) = (connection.clone(), core.clone());
                tokio::spawn(async move {
                    let open = async {
                        #[cfg(test)]
                        super::tests::slow_files().await;
                        match connection.open_sftp().await {
                            Ok(stream) => termon_sftp::RemoteFs::start(stream)
                                .await
                                .map(|fs| RemoteFiles::new(fs, core)),
                            Err(SshError::ChannelRefused) => Err(SftpError::Unavailable),
                            Err(_) => Err(SftpError::Closed),
                        }
                    };
                    let opened = tokio::time::timeout(FILES_TIMEOUT, open)
                        .await
                        .unwrap_or(Err(SftpError::Timeout));
                    let _ = reply.send(opened);
                });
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
pub(super) async fn back_off(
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
                Some(Command::Exec { reply, .. }) => {
                    let _ = reply.send(Err(CommandError::Closed));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_pauses_double_up_to_thirty_seconds() {
        let secs: Vec<u64> = (1..=8).map(|n| reconnect_delay(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 30, 30, 30]);
    }
}
