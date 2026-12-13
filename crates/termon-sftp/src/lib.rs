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
//! - Uploads never replace a remote file unless the caller asks. A
//!   replacement is uploaded beside the file and swapped in when complete,
//!   so a failed or cancelled upload leaves the old file as it was.
//! - Folders are deleted only when empty.
//! - Edited files are saved only if unchanged on the server since they were
//!   read (unless the user says to overwrite), by swapping in a complete copy
//!   where the server allows it.

mod authorized_keys;
mod edit;
mod local;
mod path;

use std::{
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use russh_sftp::{
    client::{SftpSession, error::Error as ClientError, fs::Metadata},
    protocol::{OpenFlags, StatusCode},
};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt};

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
    #[error(
        "The file is too large to edit here ({}; the limit is {}).",
        size_text(*size),
        size_text(*limit)
    )]
    TooLarge { size: u64, limit: u64 },
    #[error("This doesn’t look like a text file (it isn’t UTF-8 text).")]
    NotText,
    #[error("The file changed on the server since it was opened.")]
    Changed,
    #[error("That isn’t an OpenSSH public key.")]
    NotPublicKey,
}

/// `512 bytes`, `4 KB`, `2.5 MB`: binary units, one decimal unless exact.
fn size_text(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    let (unit, name) = match bytes {
        MB.. => (MB, "MB"),
        KB.. => (KB, "KB"),
        _ => return format!("{bytes} bytes"),
    };
    if bytes.is_multiple_of(unit) {
        format!("{} {name}", bytes / unit)
    } else {
        format!("{:.1} {name}", bytes as f64 / unit as f64)
    }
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
            // russh-sftp's word for a channel that's gone (the connection
            // dropped), not a refusal.
            ClientError::UnexpectedBehavior(message) if message == "session closed" => {
                SftpError::Closed
            }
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
                modified: modified(&meta),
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
            copy(
                &mut remote,
                &mut local,
                cancel,
                &mut progress,
                remote_io,
                SftpError::from,
            )
            .await?;
            local.flush().await?;
            local.sync_all().await?;
            Ok(())
        }
        .await;
        let _ = remote.shutdown().await;
        drop(local);
        let saved = match copied {
            Ok(()) => {
                let (from, dir) = (partial.clone(), into.to_owned());
                tokio::task::spawn_blocking(move || local::publish(&from, &dir, &name))
                    .await
                    .map_err(|error| SftpError::Local(error.to_string()))?
                    .map_err(SftpError::from)
            }
            Err(error) => Err(error),
        };
        if saved.is_err() {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        saved
    }

    /// Copies the local `file` into the remote folder `into` under its own
    /// name. An existing file there is an [`SftpError::Exists`] unless
    /// `replace` is set. A failed or cancelled upload leaves the folder as it
    /// was: a new file is removed, and a replacement is written beside the
    /// old file and swapped in only when complete (see [`RemoteFs::save_text`]
    /// for when that can't be done and it's written in place instead).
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
        let old = if replace {
            self.stat(&target).await?
        } else {
            None
        };
        let Some(old) = old else {
            let mut remote = self
                .sftp
                .open_with_flags(
                    target.as_str(),
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                )
                .await?;
            let copied = async {
                copy(
                    &mut local,
                    &mut remote,
                    cancel,
                    &mut progress,
                    SftpError::from,
                    remote_io,
                )
                .await?;
                remote.shutdown().await.map_err(remote_io)
            }
            .await;
            if let Err(error) = copied {
                let _ = remote.shutdown().await;
                let _ = self.sftp.remove_file(target.as_str()).await;
                return Err(error);
            }
            return Ok(target);
        };
        if old.is_dir() {
            return Err(SftpError::Exists(name));
        }

        if !self.is_link(&target).await {
            let swapped = self
                .swap_in(&target, &old, async |remote| {
                    copy(
                        &mut local,
                        remote,
                        cancel,
                        &mut progress,
                        SftpError::from,
                        remote_io,
                    )
                    .await
                })
                .await?;
            if swapped.is_some() {
                return Ok(target);
            }
        }
        // Can't swap here: write over the file. Stopping part way would
        // leave it cut short, so this part isn't cancelled.
        if cancel.is_cancelled() {
            return Err(SftpError::Cancelled);
        }
        local.seek(SeekFrom::Start(0)).await?;
        let mut remote = self
            .sftp
            .open_with_flags(
                target.as_str(),
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
            )
            .await?;
        let copied = copy(
            &mut local,
            &mut remote,
            &Cancel::default(),
            &mut progress,
            SftpError::from,
            remote_io,
        )
        .await;
        let closed = remote.shutdown().await.map_err(remote_io);
        copied.and(closed)?;
        Ok(target)
    }

    async fn exists(&self, path: &RemotePath) -> Result<bool, SftpError> {
        Ok(found(self.sftp.symlink_metadata(path.as_str()).await)?.is_some())
    }

    /// What's at `path`, following links; `None` when nothing is.
    async fn stat(&self, path: &RemotePath) -> Result<Option<Metadata>, SftpError> {
        found(self.sftp.metadata(path.as_str()).await)
    }

    async fn is_link(&self, path: &RemotePath) -> bool {
        self.sftp
            .symlink_metadata(path.as_str())
            .await
            .is_ok_and(|meta| meta.is_symlink())
    }
}

/// Metadata, or `None` for "no such file".
fn found(result: Result<Metadata, ClientError>) -> Result<Option<Metadata>, SftpError> {
    match result {
        Ok(meta) => Ok(Some(meta)),
        Err(error) => match SftpError::from(error) {
            SftpError::NotFound => Ok(None),
            other => Err(other),
        },
    }
}

fn modified(meta: &Metadata) -> Option<SystemTime> {
    meta.mtime
        .map(|secs| UNIX_EPOCH + Duration::from_secs(secs.into()))
}

/// Copies `from` into `to` a chunk at a time, stopping when cancelled.
/// `progress` gets the bytes copied so far.
async fn copy<R, W>(
    from: &mut R,
    to: &mut W,
    cancel: &Cancel,
    progress: &mut impl FnMut(u64),
    read_error: fn(std::io::Error) -> SftpError,
    write_error: fn(std::io::Error) -> SftpError,
) -> Result<(), SftpError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0; CHUNK];
    let mut done = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(SftpError::Cancelled);
        }
        let read = from.read(&mut buffer).await.map_err(read_error)?;
        if read == 0 {
            return Ok(());
        }
        to.write_all(&buffer[..read]).await.map_err(write_error)?;
        done += read as u64;
        progress(done);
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

#[cfg(test)]
mod error_tests {
    use super::*;

    #[test]
    fn a_closed_channel_is_closed_not_a_refusal() {
        assert_eq!(
            SftpError::from(ClientError::UnexpectedBehavior("session closed".into())),
            SftpError::Closed
        );
        assert_eq!(
            SftpError::from(ClientError::UnexpectedBehavior("odd".into())),
            SftpError::Server("odd".into())
        );
    }
}
