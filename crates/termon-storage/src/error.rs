use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("database migration failed: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error(transparent)]
    Platform(#[from] termon_platform::PlatformError),
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error("a group named “{0}” already exists")]
    DuplicateGroup(String),
    #[error("this key is already saved as “{0}”")]
    DuplicateKey(String),
    #[error("a different host key is already saved for this host")]
    HostKeyExists,
    #[error("invalid {what}: {detail}")]
    InvalidValue { what: &'static str, detail: String },
    #[error("stored data is invalid: {0}")]
    Corrupt(String),
}

pub type Result<T, E = StorageError> = std::result::Result<T, E>;
