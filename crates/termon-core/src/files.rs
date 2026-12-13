//! Remote files over a session's connection (SFTP).
//!
//! [`SessionInput::open_files`](crate::SessionInput::open_files) opens SFTP
//! on the tab's live connection, so no second sign-in is needed. Every call
//! here runs on the core runtime and can be awaited from the UI. After a
//! reconnection the old handle reports [`SftpError::Closed`]; open a new one.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use termon_sftp::RemoteFs;
pub use termon_sftp::{
    Authorized, Cancel, Entry, EntryKind, RemotePath, Saved, SftpError, Stamp, TEXT_LIMIT,
    TextFile, check_name,
};

use crate::{AppCore, ShutDown};

impl From<ShutDown> for SftpError {
    fn from(_: ShutDown) -> Self {
        SftpError::Closed
    }
}

/// A session's remote file system. Cheap to clone.
#[derive(Clone)]
pub struct RemoteFiles {
    fs: RemoteFs,
    core: AppCore,
}

impl RemoteFiles {
    pub(crate) fn new(fs: RemoteFs, core: AppCore) -> Self {
        Self { fs, core }
    }

    /// The folder the server starts in, usually the home folder.
    pub fn home(&self) -> impl Future<Output = Result<RemotePath, SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core.run(async move { fs.home().await })
    }

    pub fn list(
        &self,
        dir: RemotePath,
    ) -> impl Future<Output = Result<Vec<Entry>, SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core.run(async move { fs.list(&dir).await })
    }

    pub fn create_folder(
        &self,
        dir: RemotePath,
        name: String,
    ) -> impl Future<Output = Result<RemotePath, SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core
            .run(async move { fs.create_folder(&dir, &name).await })
    }

    pub fn rename(
        &self,
        dir: RemotePath,
        from: String,
        to: String,
    ) -> impl Future<Output = Result<(), SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core
            .run(async move { fs.rename(&dir, &from, &to).await })
    }

    pub fn delete(
        &self,
        dir: RemotePath,
        entry: Entry,
    ) -> impl Future<Output = Result<(), SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core.run(async move { fs.delete(&dir, &entry).await })
    }

    /// Downloads `file` into the local folder `into` without replacing
    /// anything; `done` follows the bytes copied.
    pub fn download(
        &self,
        file: RemotePath,
        into: PathBuf,
        cancel: Cancel,
        done: Arc<AtomicU64>,
    ) -> impl Future<Output = Result<PathBuf, SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core.run(async move {
            fs.download(&file, &into, &cancel, |n| done.store(n, Ordering::Relaxed))
                .await
        })
    }

    /// Uploads the local `file` into `into`; `replace` allows overwriting a
    /// file of the same name.
    pub fn upload(
        &self,
        file: PathBuf,
        into: RemotePath,
        replace: bool,
        cancel: Cancel,
        done: Arc<AtomicU64>,
    ) -> impl Future<Output = Result<RemotePath, SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core.run(async move {
            fs.upload(&file, &into, replace, &cancel, |n| {
                done.store(n, Ordering::Relaxed)
            })
            .await
        })
    }

    /// Reads a text file for editing (at most [`TEXT_LIMIT`] bytes).
    pub fn read_text(
        &self,
        file: RemotePath,
    ) -> impl Future<Output = Result<TextFile, SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core
            .run(async move { fs.read_text(&file, TEXT_LIMIT).await })
    }

    /// Reads a text file of at most `limit` bytes.
    pub fn read_text_within(
        &self,
        file: RemotePath,
        limit: u64,
    ) -> impl Future<Output = Result<TextFile, SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core
            .run(async move { fs.read_text(&file, limit).await })
    }

    /// Saves edited text; [`SftpError::Changed`] if the file changed on the
    /// server since `expected`, unless `force`.
    pub fn save_text(
        &self,
        file: RemotePath,
        text: String,
        expected: Stamp,
        force: bool,
    ) -> impl Future<Output = Result<Saved, SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core
            .run(async move { fs.save_text(&file, &text, expected, force).await })
    }

    /// Creates a text file; [`SftpError::Exists`] if anything is already
    /// there. Never replaces a file.
    pub fn create_text(
        &self,
        file: RemotePath,
        text: String,
    ) -> impl Future<Output = Result<Stamp, SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core
            .run(async move { fs.create_text(&file, &text).await })
    }

    /// Adds a public key to the signed-in user's `~/.ssh/authorized_keys`,
    /// creating the folder (700) and file (600) if missing. Existing lines
    /// are never changed; a key already there isn't added again.
    pub fn authorize_key(
        &self,
        public_key: String,
    ) -> impl Future<Output = Result<Authorized, SftpError>> + use<> {
        let fs = self.fs.clone();
        self.core
            .run(async move { fs.authorize_key(&public_key).await })
    }
}
