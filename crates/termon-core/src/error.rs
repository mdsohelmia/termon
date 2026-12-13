use termon_hosts::FieldError;
use termon_keys::KeyError;
use termon_platform::PlatformError;
use termon_secrets::SecretError;
use termon_storage::StorageError;
use thiserror::Error;

/// Errors from application services, phrased for display.
#[derive(Debug, Error)]
pub enum CoreError {
    /// Input failed validation; each error names its form field.
    #[error("Some fields need attention.")]
    Invalid(Vec<FieldError>),
    /// A snippet failed validation; each error names its form field.
    #[error("Some fields need attention.")]
    InvalidSnippet(Vec<termon_snippets::FieldError>),
    #[error("{0}")]
    InvalidGroupName(String),
    #[error("A group named “{0}” already exists.")]
    DuplicateGroup(String),
    #[error("{0}")]
    InvalidKey(KeyError),
    #[error("{0}")]
    InvalidKeyName(String),
    #[error("This key is already saved as “{0}”.")]
    DuplicateKey(String),
    #[error("{0}")]
    Secret(SecretError),
    #[error("Set a username for this host.")]
    MissingUsername,
    #[error("That {0} no longer exists.")]
    NotFound(&'static str),
    #[error("Couldn’t access the database: {0}")]
    Storage(StorageError),
    #[error("Couldn’t prepare the data folder: {0}")]
    Platform(#[from] PlatformError),
    #[error("Couldn’t start the I/O runtime: {0}")]
    Runtime(std::io::Error),
    #[error("Termon is shutting down.")]
    ShutDown,
    /// A sync form field was refused.
    #[error("{0}")]
    SyncInput(String),
    /// Sync couldn't be set up or run.
    #[error("{0}")]
    Sync(#[from] termon_sync::SyncError),
    /// An OpenSSH file couldn't be read.
    #[error("{0}")]
    Import(String),
    /// Claude couldn't draft a snippet.
    #[error("{0}")]
    Draft(String),
    /// `npx` isn't on the tool `PATH`, so the adapter can't be fetched.
    #[error(
        "Node.js wasn’t found (npx is missing). Install Node.js 22 or later, or set the \
         adapter path in Settings → AI agent."
    )]
    NodeMissing,
    /// The AI agent couldn't start or open a session.
    #[error("{0}")]
    Agent(#[from] termon_agent::AgentError),
}

impl From<StorageError> for CoreError {
    fn from(error: StorageError) -> Self {
        match error {
            StorageError::NotFound(what) => CoreError::NotFound(what),
            StorageError::DuplicateGroup(name) => CoreError::DuplicateGroup(name),
            StorageError::DuplicateKey(name) => CoreError::DuplicateKey(name),
            StorageError::Platform(error) => CoreError::Platform(error),
            other => CoreError::Storage(other),
        }
    }
}
