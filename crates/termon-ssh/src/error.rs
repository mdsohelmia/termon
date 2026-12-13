use thiserror::Error;

/// Why a connection or channel failed. Each variant maps to one user-facing
/// message; callers match on the variant, never on the text.
#[derive(Debug, Error)]
pub enum SshError {
    #[error("Couldn't find {host}: {reason}")]
    DnsFailed { host: String, reason: String },

    #[error("Timed out connecting to {host}")]
    ConnectTimeout { host: String },

    #[error("Couldn't connect to {host}: {reason}")]
    Network { host: String, reason: String },

    #[error("The host key was not trusted")]
    HostKeyRejected,

    /// The server presented a different key than the one saved for it. This
    /// can mean the server was reinstalled, or that someone is intercepting
    /// the connection. It is never accepted inline.
    #[error("The host key changed: expected {expected}, got {actual}")]
    HostKeyMismatch { expected: String, actual: String },

    #[error("Authentication failed ({})", tried.join(", "))]
    AuthFailed { tried: Vec<&'static str> },

    /// The host has no username to sign in as.
    #[error("No username is set for this host")]
    NoUsername,

    /// The user dismissed a prompt.
    #[error("Cancelled")]
    Cancelled,

    #[error("The private key can't be used: {0}")]
    Key(String),

    #[error("The SSH agent is unavailable: {0}")]
    Agent(String),

    /// The link to the server was lost.
    #[error("Disconnected: {0}")]
    Disconnected(String),

    /// The server broke the protocol. Retrying on its own won't help.
    #[error("The server misbehaved: {0}")]
    Misbehaved(&'static str),

    #[error("The server refused the request")]
    ChannelRefused,

    #[error("SSH error: {0}")]
    Protocol(String),
}

impl SshError {
    /// `true` when retrying unchanged cannot succeed (a security decision or a
    /// user choice), so the UI should not offer "Retry".
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            SshError::HostKeyMismatch { .. }
                | SshError::HostKeyRejected
                | SshError::Cancelled
                | SshError::NoUsername
        )
    }

    /// `true` for network trouble that may clear up by itself, so an
    /// established session keeps trying to reconnect. Authentication,
    /// host-key and setup problems need the user and stop it.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            SshError::DnsFailed { .. }
                | SshError::ConnectTimeout { .. }
                | SshError::Network { .. }
                | SshError::Disconnected(_)
        )
    }
}

impl From<russh::Error> for SshError {
    fn from(error: russh::Error) -> Self {
        use russh::Error as E;
        match error {
            E::Disconnect | E::HUP => {
                SshError::Disconnected("the server closed the connection".into())
            }
            E::KeepaliveTimeout => SshError::Disconnected("the server stopped responding".into()),
            E::InactivityTimeout => SshError::Disconnected("inactivity timeout".into()),
            E::ConnectionTimeout => SshError::Disconnected("connection timed out".into()),
            E::IO(e) => SshError::Disconnected(e.to_string()),
            E::ChannelOpenFailure(_) | E::RequestDenied => SshError::ChannelRefused,
            E::NoCommonAlgo { kind, .. } => {
                SshError::Protocol(format!("no algorithm in common with the server ({kind:?})"))
            }
            other => SshError::Protocol(other.to_string()),
        }
    }
}

impl From<russh::SendError> for SshError {
    fn from(_: russh::SendError) -> Self {
        SshError::Disconnected("the connection is closed".into())
    }
}
