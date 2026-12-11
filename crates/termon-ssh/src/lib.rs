//! SSH connections for Termon, on `russh` and Tokio. GPUI-free.
//!
//! [`connect`] runs the whole lifecycle (resolve, TCP, handshake, host-key
//! verification, authentication) and reports progress and questions as
//! [`Event`]s. The caller owns trust decisions: it answers
//! [`Event::VerifyHostKey`] from its known-hosts store, asking the user only
//! for unknown keys. A changed key is reported as
//! [`HostKeyVerdict::Mismatch`] and fails the connection.
//!
//! Nothing here replays input: reconnecting means calling [`connect`] again
//! and opening a fresh shell.

mod client;
mod error;
mod events;
mod session;
#[cfg(feature = "testing")]
pub mod testing;

pub use client::{AuthPlan, ConnectSpec, HOST_KEY_DECISION_TIMEOUT, connect};
pub use error::SshError;
pub use events::{ChallengeField, Event, HostKeyVerdict, SecretRequest, ServerKey, Stage};
pub use session::{
    CommandOutput, Connection, PtySize, Shell, ShellInput, ShellOutput, ShellWriter,
    SubsystemStream, TERM,
};
