//! SFTP for Termon: browsing a server's files and moving files both ways
//! over an SSH connection's `sftp` subsystem (`russh-sftp`). GPUI-free.
//!
//! Rules (see SECURITY.md):
//! - Names from the server are only used as a single path component
//!   ([`check_name`]); listings skip names with `/`, NUL or control
//!   characters, so a server can't steer a download outside its folder.
//! - Downloads never replace a local file. They're written to a hidden
//!   partial file in the chosen folder and then given the first free name
//!   (`name`, `name (1).ext`, …). A failed or cancelled download leaves
//!   nothing behind.
//! - Uploads never replace a remote file unless the caller asks.
//! - Folders are deleted only when empty.
//! - Edited files are saved only if unchanged on the server since they were
//!   read (unless the user says to overwrite), by swapping in a complete copy
//!   where the server allows it.

mod authorized_keys;
mod edit;
mod local;
mod path;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use russh_sftp::{
    client::{SftpSession, error::Error as ClientError},
    protocol::{OpenFlags, StatusCode},
};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub use authorized_keys::Authorized;
pub use edit::{Saved, Stamp, TEXT_LIMIT, TextFile, as_text};
pub use path::{RemotePath, check_name};

/// Bytes moved per read/write; the library pipelines requests underneath.
const CHUNK: usize = 256 * 1024;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SftpError {
    #[error("This server doesn’t offer file access (SFTP).")]
    Unavailable,
    #[error("“{0}” can’t be used as a file name.")]
    BadName(String),
    #[error("“{0}” already exists.")]
    Exists(String),
    #[error("No such file or folder.")]
    NotFound,
    #[error("Permission denied.")]
    PermissionDenied,
    #[error("Folders can’t be transferred yet; choose files.")]
    IsFolder,
    #[error("Cancelled.")]
    Cancelled,
    #[error("The server didn’t answer in time.")]
    Timeout,
    #[error("The connection closed.")]
    Closed,
    #[error("The server refused: {0}")]
    Server(String),
    #[error("Couldn’t use the file on this computer: {0}")]
    Local(String),
    #[error("The file is too large to edit here ({0} bytes; the limit is 2 MB).")]
    TooLarge(u64),
    #[error("This doesn’t look like a text file (it isn’t UTF-8 text).")]
    NotText,
    #[error("The file changed on the server since it was opened.")]
    Changed,
}

impl From<ClientError> for SftpError {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::Status(status) => match status.status_code {
                StatusCode::NoSuchFile => SftpError::NotFound,
                StatusCode::PermissionDenied => SftpError::PermissionDenied,
                StatusCode::NoConnection | StatusCode::ConnectionLost => SftpError::Closed,
                _ if status.error_message.is_empty() => {
                    SftpError::Server(status.status_code.to_string())
                }
                _ => SftpError::Server(status.error_message),
            },
            ClientError::Timeout => SftpError::Timeout,
            ClientError::IO(_) => SftpError::Closed,
            ClientError::Limited(message) | ClientError::UnexpectedBehavior(message) => {
                SftpError::Server(message)
            }
            ClientError::UnexpectedPacket => SftpError::Server("unexpected reply".into()),
        }
    }
}

impl From<std::io::Error> for SftpError {
    fn from(error: std::io::Error) -> Self {
        SftpError::Local(error.to_string())
    }
}

/// Stops a transfer between chunks. Clones share the flag.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Folder,
    File,
    /// A device, socket or pipe.
    Other,
}

/// One item in a folder listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// For a symbolic link, the kind of what it points to (`Other` when
    /// that can't be read).
    pub kind: EntryKind,
    pub link: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Unix mode bits, when the server sends them.
    pub permissions: Option<u32>,
}

/// An open SFTP session. Cheap to clone; every clone uses the same channel.
/// Its futures need a Tokio runtime.
#[derive(Clone)]
pub struct RemoteFs {
    sftp: Arc<SftpSession>,
}

impl RemoteFs {
    /// Starts SFTP on a subsystem stream (`Connection::open_sftp`).
    pub async fn start<S>(stream: S) -> Result<Self, SftpError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let sftp = SftpSession::new(stream).await.map_err(|error| {
            tracing::info!(%error, "SFTP didn't start");
            SftpError::Unavailable
        })?;
        Ok(Self {
            sftp: Arc::new(sftp),
        })
    }

    /// The folder the server starts in, usually the user's home.
    pub async fn home(&self) -> Result<RemotePath, SftpError> {
        let path = self.sftp.canonicalize(".").await?;
        Ok(RemotePath::parse(&path).unwrap_or_else(RemotePath::root))
    }

    /// The folder's contents: folders first, then by name (ignoring case).
    pub async fn list(&self, dir: &RemotePath) -> Result<Vec<Entry>, SftpError> {
        let mut entries = Vec::new();
        let mut skipped = 0usize;
        for item in self.sftp.read_dir(dir.as_str()).await? {
            let name = item.file_name();
            if check_name(&name).is_err() {
                skipped += 1;
                continue;
            }
            let mut meta = item.metadata();
            let link = meta.is_symlink();
            if link {
                // Show a link as what it points to, so links to folders open.
                if let Ok(target) = self.sftp.metadata(dir.join(&name)?.as_str()).await {
                    meta = target;
                }
            }
            let kind = if meta.is_dir() {
                EntryKind::Folder
            } else if meta.is_regular() {
                EntryKind::File
            } else {
                EntryKind::Other
            };
            entries.push(Entry {
                name,
                kind,
                link,
                size: meta.size.unwrap_or(0),
                modified: meta
                    .mtime
                    .map(|secs| UNIX_EPOCH + Duration::from_secs(secs.into())),
                permissions: meta.permissions,
            });
        }
        if skipped > 0 {
            tracing::warn!(skipped, "skipped entries with unusable names");
        }
        entries.sort_by(|a, b| {
            (a.kind != EntryKind::Folder)
                .cmp(&(b.kind != EntryKind::Folder))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(entries)
    }

    /// Creates the folder `name` in `dir`.
    pub async fn create_folder(
        &self,
        dir: &RemotePath,
        name: &str,
    ) -> Result<RemotePath, SftpError> {
        let path = dir.join(name)?;
        if self.exists(&path).await? {
            return Err(SftpError::Exists(name.to_owned()));
        }
        self.sftp.create_dir(path.as_str()).await?;
        Ok(path)
    }

    /// Renames `from` to `to` within `dir`; refuses to replace anything.
    pub async fn rename(&self, dir: &RemotePath, from: &str, to: &str) -> Result<(), SftpError> {
        let (old, new) = (dir.join(from)?, dir.join(to)?);
        if from != to && self.exists(&new).await? {
            return Err(SftpError::Exists(to.to_owned()));
        }
        self.sftp.rename(old.as_str(), new.as_str()).await?;
        Ok(())
    }

    /// Deletes a file or link, or an empty folder.
    pub async fn delete(&self, dir: &RemotePath, entry: &Entry) -> Result<(), SftpError> {
        let path = dir.join(&entry.name)?;
        if entry.kind == EntryKind::Folder && !entry.link {
            self.sftp.remove_dir(path.as_str()).await.map_err(|error| {
                match SftpError::from(error) {
                    // SFTP v3 has no "not empty" code; this is the usual reason.
                    SftpError::Server(_) => SftpError::Server("the folder isn’t empty".into()),
                    other => other,
                }
            })?;
        } else {
            self.sftp.remove_file(path.as_str()).await?;
        }
        Ok(())
    }

    /// Copies the remote `file` into the local folder `into`, under its own
    /// name or the first free variant. `progress` gets the bytes copied so
    /// far. Returns where it was saved.
    pub async fn download(
        &self,
        file: &RemotePath,
        into: &Path,
        cancel: &Cancel,
        mut progress: impl FnMut(u64) + Send,
    ) -> Result<PathBuf, SftpError> {
        let name = file.name().ok_or(SftpError::IsFolder)?.to_owned();
        check_name(&name)?;
        if !tokio::fs::metadata(into).await?.is_dir() {
            return Err(SftpError::Local("the destination isn’t a folder".into()));
        }
        if self.sftp.metadata(file.as_str()).await?.is_dir() {
            return Err(SftpError::IsFolder);
        }
        let mut remote = self.sftp.open(file.as_str()).await?;
        let (partial, mut local) = local::create_partial(into, &name).await?;
        let copied = async {
            let mut buffer = vec![0; CHUNK];
            let mut done = 0u64;
            loop {
                if cancel.is_cancelled() {
                    return Err(SftpError::Cancelled);
                }
                let read = remote.read(&mut buffer).await.map_err(remote_io)?;
                if read == 0 {
                    break;
                }
                local.write_all(&buffer[..read]).await?;
                done += read as u64;
                progress(done);
            }
            local.flush().await?;
            local.sync_all().await?;
            Ok(())
        }
        .await;
        let _ = remote.shutdown().await;
        drop(local);
        let saved = copied.and_then(|()| Ok(local::publish(&partial, into, &name)?));
        if saved.is_err() {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        saved
    }

    /// Copies the local `file` into the remote folder `into` under its own
    /// name. An existing file there is an [`SftpError::Exists`] unless
    /// `replace` is set. A failed or cancelled upload of a new file removes
    /// what was written.
    pub async fn upload(
        &self,
        file: &Path,
        into: &RemotePath,
        replace: bool,
        cancel: &Cancel,
        mut progress: impl FnMut(u64) + Send,
    ) -> Result<RemotePath, SftpError> {
        let name = file
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| SftpError::BadName(file.display().to_string()))?
            .to_owned();
        let target = into.join(&name)?;
        let mut local = tokio::fs::File::open(file).await?;
        if local.metadata().await?.is_dir() {
            return Err(SftpError::IsFolder);
        }
        if !replace && self.exists(&target).await? {
            return Err(SftpError::Exists(name));
        }
        let flags = OpenFlags::WRITE
            | OpenFlags::CREATE
            | if replace {
                OpenFlags::TRUNCATE
            } else {
                OpenFlags::EXCLUDE
            };
        let mut remote = self.sftp.open_with_flags(target.as_str(), flags).await?;
        let copied = async {
            let mut buffer = vec![0; CHUNK];
            let mut done = 0u64;
            loop {
                if cancel.is_cancelled() {
                    return Err(SftpError::Cancelled);
                }
                let read = local.read(&mut buffer).await?;
                if read == 0 {
                    break;
                }
                remote.write_all(&buffer[..read]).await.map_err(remote_io)?;
                done += read as u64;
                progress(done);
            }
            remote.shutdown().await.map_err(remote_io)?;
            Ok(())
        }
        .await;
        if let Err(error) = copied {
            let _ = remote.shutdown().await;
            if !replace {
                let _ = self.sftp.remove_file(target.as_str()).await;
            }
            return Err(error);
        }
        Ok(target)
    }

    async fn exists(&self, path: &RemotePath) -> Result<bool, SftpError> {
        match self.sftp.symlink_metadata(path.as_str()).await {
            Ok(_) => Ok(true),
            Err(error) => match SftpError::from(error) {
                SftpError::NotFound => Ok(false),
                other => Err(other),
            },
        }
    }
}

/// I/O errors on a remote file carry the SFTP error inside.
fn remote_io(error: std::io::Error) -> SftpError {
    match error.kind() {
        std::io::ErrorKind::TimedOut => SftpError::Timeout,
        _ => match error.into_inner() {
            Some(inner) => match inner.downcast::<ClientError>() {
                Ok(client) => SftpError::from(*client),
                Err(other) => SftpError::Server(other.to_string()),
            },
            None => SftpError::Closed,
        },
    }
}
