//! What a connection attempt tells its caller and asks of it.
//!
//! The engine never decides trust or asks the user anything itself: it sends
//! an [`Event`] and, for questions, waits on the enclosed reply sender. If the
//! caller drops the sender the question counts as declined.

use termon_secrets::Secret;
use tokio::sync::oneshot;

/// Progress through the connection lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Resolving,
    Connecting,
    Handshake,
    Authenticating,
    OpeningShell,
}

/// The key a server presented during the handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerKey {
    pub host: String,
    pub port: u16,
    /// For example `ssh-ed25519`.
    pub algorithm: String,
    /// `SHA256:…`, as printed by OpenSSH.
    pub fingerprint: String,
    /// The public key in OpenSSH format (`<algorithm> <base64>`), for storage.
    pub public_key: String,
}

/// The caller's verdict on a [`ServerKey`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyVerdict {
    /// The key matches the saved one, or the user chose to trust it.
    Trusted,
    /// The user declined an unknown key.
    Rejected,
    /// A different key is saved for this host. Carries the saved fingerprint.
    Mismatch { expected: String },
}

/// One field of a keyboard-interactive challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChallengeField {
    pub label: String,
    /// `false` for secrets: hide what the user types.
    pub echo: bool,
}

/// A secret the engine needs before it can continue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretRequest {
    Password {
        user: String,
        host: String,
        /// The previous attempt (saved or typed) was rejected.
        retry: bool,
    },
    Passphrase {
        key_name: String,
        retry: bool,
    },
}

#[derive(Debug)]
pub enum Event {
    Stage(Stage),
    /// The handshake is paused until the reply arrives.
    VerifyHostKey {
        key: ServerKey,
        reply: oneshot::Sender<HostKeyVerdict>,
    },
    /// `None` means the user cancelled.
    Secret {
        request: SecretRequest,
        reply: oneshot::Sender<Option<Secret>>,
    },
    /// One response per field, in order; `None` means the user cancelled.
    Challenge {
        name: String,
        instructions: String,
        fields: Vec<ChallengeField>,
        reply: oneshot::Sender<Option<Vec<Secret>>>,
    },
    /// The server's pre-authentication banner.
    Banner(String),
}
