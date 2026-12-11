//! End-to-end encrypted sync.
//!
//! Each device writes its whole library (hosts, groups, snippets, trusted
//! host keys, and deletions) as one encrypted [`Snapshot`] into a shared
//! folder, and reads the others'. [`plan`] merges them record by record: the
//! newest change wins, a deletion wins a tie. Nothing secret is ever in a
//! snapshot: no passwords, private keys or passphrases.
//!
//! Encryption: a random 256-bit vault key seals every snapshot with
//! XChaCha20-Poly1305. The vault key is stored in the folder only wrapped by a
//! key derived from the sync passphrase with Argon2id, and on each device in
//! the OS credential store. The folder's host (iCloud, Dropbox, a server)
//! only ever sees ciphertext.

mod crypto;
mod folder;
mod merge;
mod model;

pub use crypto::{KdfParams, MIN_PASSPHRASE_CHARS, VaultKey, check_passphrase};
pub use folder::{DeviceFile, FolderVault, Header, Remotes, VAULT_DIR};
pub use merge::{Plan, plan};
pub use model::{
    Device, GroupRecord, HostRecord, Kind, KnownHostRecord, Snapshot, SnippetRecord, Tombstone,
};

/// What can go wrong while syncing.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SyncError {
    #[error("That passphrase doesn’t open this sync folder.")]
    WrongPassphrase,
    #[error("Use a sync passphrase of at least {MIN_PASSPHRASE_CHARS} characters.")]
    WeakPassphrase,
    #[error("This folder already holds Termon sync data.")]
    AlreadySetUp,
    #[error("This folder has no Termon sync data.")]
    NotSetUp,
    #[error("The sync key changed on another device. Enter the passphrase again.")]
    KeyChanged,
    #[error("The sync data is damaged or not from Termon: {0}")]
    Corrupt(String),
    #[error("The sync data is too large.")]
    TooLarge,
    #[error("The sync folder can’t be used: {0}")]
    Io(String),
    #[error("Encryption failed.")]
    Crypto,
}

impl From<std::io::Error> for SyncError {
    fn from(error: std::io::Error) -> Self {
        SyncError::Io(error.to_string())
    }
}
