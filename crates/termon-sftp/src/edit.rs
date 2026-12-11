//! Editing a text file on the server: read it whole, then save it back
//! without losing it to a dropped connection and without silently
//! overwriting someone else's change.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use russh_sftp::{client::fs::Metadata, protocol::OpenFlags};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{RemoteFs, RemotePath, SftpError, check_name, remote_io};

/// Files larger than this aren't opened for editing.
pub const TEXT_LIMIT: u64 = 2 * 1024 * 1024;

/// What a file looked like when it was read or saved. Saving compares it
/// with the file on the server to notice a change made meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl Stamp {
    fn of(meta: &Metadata) -> Self {
        Self {
            size: meta.size.unwrap_or(0),
            modified: meta
                .mtime
                .map(|secs| UNIX_EPOCH + Duration::from_secs(secs.into())),
        }
    }
}

/// A text file read from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextFile {
    pub text: String,
    pub stamp: Stamp,
}

/// How a save went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    /// A new copy was written beside the file and swapped in at once
    /// (OpenSSH's `posix-rename`), keeping the permissions and owner.
    Swapped(Stamp),
    /// Written over the file in place: the server can't swap atomically,
    /// the file is a link, or its owner couldn't be kept on a new copy.
    InPlace(Stamp),
}

impl Saved {
    pub fn stamp(self) -> Stamp {
        match self {
            Saved::Swapped(stamp) | Saved::InPlace(stamp) => stamp,
        }
    }
}

/// Whether `bytes` look like text we can edit: UTF-8 without NUL bytes.
pub fn as_text(bytes: Vec<u8>) -> Result<String, SftpError> {
    if bytes.contains(&0) {
        return Err(SftpError::NotText);
    }
    String::from_utf8(bytes).map_err(|_| SftpError::NotText)
}

impl RemoteFs {
    /// Reads `file` for editing: a regular file of at most `limit` bytes,
    /// holding UTF-8 text.
    pub async fn read_text(&self, file: &RemotePath, limit: u64) -> Result<TextFile, SftpError> {
        let meta = self.sftp.metadata(file.as_str()).await?;
        if meta.is_dir() {
            return Err(SftpError::IsFolder);
        }
        let size = meta.size.unwrap_or(0);
        if size > limit {
            return Err(SftpError::TooLarge(size));
        }
        let mut remote = self.sftp.open(file.as_str()).await?;
        let mut bytes = Vec::with_capacity(size as usize);
        // One more than the limit tells a file that grew meanwhile.
        let read = (&mut remote)
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(remote_io);
        let _ = remote.shutdown().await;
        read?;
        if bytes.len() as u64 > limit {
            return Err(SftpError::TooLarge(bytes.len() as u64));
        }
        Ok(TextFile {
            text: as_text(bytes)?,
            stamp: Stamp::of(&meta),
        })
    }

    /// Saves `text` to `file`. Unless `force` is set, a file that changed on
    /// the server since `expected` (when it was read) is an
    /// [`SftpError::Changed`] and nothing is written.
    pub async fn save_text(
        &self,
        file: &RemotePath,
        text: &str,
        expected: Stamp,
        force: bool,
    ) -> Result<Saved, SftpError> {
        let name = file.name().ok_or(SftpError::IsFolder)?.to_owned();
        let link = self.sftp.symlink_metadata(file.as_str()).await;
        let meta = match self.sftp.metadata(file.as_str()).await {
            Ok(meta) => Some(meta),
            Err(error) => match crate::SftpError::from(error) {
                // Deleted meanwhile: a change too; with `force`, recreate it.
                SftpError::NotFound => None,
                other => return Err(other),
            },
        };
        if !force && meta.as_ref().map(Stamp::of) != Some(expected) {
            return Err(SftpError::Changed);
        }
        let is_link = link.as_ref().is_ok_and(|l| l.is_symlink());
        if let (Some(meta), false) = (&meta, is_link)
            && let Some(saved) = self.swap_in(file, &name, text, meta).await?
        {
            return Ok(Saved::Swapped(saved));
        }
        self.write_whole(file, text).await?;
        let after = self.sftp.metadata(file.as_str()).await?;
        Ok(Saved::InPlace(Stamp::of(&after)))
    }

    /// Writes a copy beside `file` with its permissions and owner, then
    /// swaps it in. `None` when that can't be done here (no `posix-rename`,
    /// the owner can't be kept, no room for the copy's name); nothing is
    /// left behind then.
    async fn swap_in(
        &self,
        file: &RemotePath,
        name: &str,
        text: &str,
        meta: &Metadata,
    ) -> Result<Option<Stamp>, SftpError> {
        let dir = file.parent();
        let Some(temp) = self.free_temp(&dir, name).await? else {
            return Ok(None);
        };
        let written = async {
            let mut remote = self
                .sftp
                .open_with_flags(
                    temp.as_str(),
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                )
                .await?;
            remote.write_all(text.as_bytes()).await.map_err(remote_io)?;
            remote.shutdown().await.map_err(remote_io)?;
            let mut keep = Metadata::empty();
            keep.permissions = meta.permissions.map(|mode| mode & 0o7777);
            if let (Some(uid), Some(gid)) = (meta.uid, meta.gid) {
                keep.uid = Some(uid);
                keep.gid = Some(gid);
            }
            // Changing the owner needs privileges; checked below.
            let _ = self.sftp.set_metadata(temp.as_str(), keep).await;
            let copy = self.sftp.metadata(temp.as_str()).await?;
            let same_owner = (copy.uid, copy.gid) == (meta.uid, meta.gid);
            if !same_owner {
                return Ok(false);
            }
            Ok::<_, SftpError>(self.sftp.posix_rename(temp.as_str(), file.as_str()).await?)
        }
        .await;
        match written {
            Ok(true) => {
                let after = self.sftp.metadata(file.as_str()).await?;
                Ok(Some(Stamp::of(&after)))
            }
            Ok(false) => {
                let _ = self.sftp.remove_file(temp.as_str()).await;
                Ok(None)
            }
            Err(error) => {
                let _ = self.sftp.remove_file(temp.as_str()).await;
                Err(error)
            }
        }
    }

    /// A name for the copy, `.<name>.termon-save[-n]`, that isn't taken.
    async fn free_temp(
        &self,
        dir: &RemotePath,
        name: &str,
    ) -> Result<Option<RemotePath>, SftpError> {
        for n in 0..5 {
            let candidate = if n == 0 {
                format!(".{name}.termon-save")
            } else {
                format!(".{name}.termon-save-{n}")
            };
            if check_name(&candidate).is_err() {
                return Ok(None);
            }
            let path = dir.join(&candidate)?;
            if !self.exists(&path).await? {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    async fn write_whole(&self, file: &RemotePath, text: &str) -> Result<(), SftpError> {
        let mut remote = self
            .sftp
            .open_with_flags(
                file.as_str(),
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE,
            )
            .await?;
        let written = remote.write_all(text.as_bytes()).await.map_err(remote_io);
        let closed = remote.shutdown().await.map_err(remote_io);
        written.and(closed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_utf8_without_nul_is_text() {
        assert_eq!(as_text(b"server {\n}\n".to_vec()).unwrap(), "server {\n}\n");
        assert_eq!(as_text("café".as_bytes().to_vec()).unwrap(), "café");
        assert_eq!(
            as_text(vec![0x7f, b'E', b'L', b'F', 0]),
            Err(SftpError::NotText)
        );
        assert_eq!(as_text(vec![0xff, 0xfe]), Err(SftpError::NotText));
    }
}
