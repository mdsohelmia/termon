//! Adding a public key to the server's `~/.ssh/authorized_keys`, as
//! `ssh-copy-id` does: the folder is created with mode 700 and the file with
//! mode 600 if missing; otherwise the key is appended. Nothing in the file is
//! ever removed or rewritten, and a key already there isn't added twice.

use russh_sftp::protocol::{FileAttributes, OpenFlags};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

use crate::{RemoteFs, RemotePath, SftpError, remote_io};

/// The largest `authorized_keys` read to look for the key.
const READ_LIMIT: u64 = 1024 * 1024;

/// What adding a key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Authorized {
    Added,
    /// The key was already in the file.
    AlreadyThere,
}

fn mode(permissions: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(permissions),
        ..FileAttributes::empty()
    }
}

/// `<algorithm> <base64> [comment]` on one line, or `None`.
fn key_line(public_key: &str) -> Option<(String, String)> {
    let line = public_key.trim();
    if line.is_empty() || line.chars().any(char::is_control) {
        return None;
    }
    let mut fields = line.split_whitespace();
    let (algorithm, blob) = (fields.next()?, fields.next()?);
    let looks_right = (algorithm.starts_with("ssh-")
        || algorithm.starts_with("ecdsa-")
        || algorithm.starts_with("sk-"))
        && blob.len() >= 16
        && blob
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='));
    looks_right.then(|| (line.to_owned(), blob.to_owned()))
}

impl RemoteFs {
    /// Adds `public_key` to `~/.ssh/authorized_keys` for the signed-in user.
    pub async fn authorize_key(&self, public_key: &str) -> Result<Authorized, SftpError> {
        let (line, blob) = key_line(public_key)
            .ok_or_else(|| SftpError::Server("that isn’t an OpenSSH public key".into()))?;
        let home = self.home().await?;
        let dir = home.join(".ssh")?;
        match self.sftp.metadata(dir.as_str()).await {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(SftpError::Exists("~/.ssh".into())),
            Err(error) => match SftpError::from(error) {
                SftpError::NotFound => {
                    self.sftp.create_dir(dir.as_str()).await?;
                    // Some servers don't take a mode with mkdir; set it after.
                    self.sftp.set_metadata(dir.as_str(), mode(0o700)).await?;
                }
                other => return Err(other),
            },
        }

        let file: RemotePath = dir.join("authorized_keys")?;
        match self.sftp.metadata(file.as_str()).await {
            Ok(meta) if meta.is_dir() => Err(SftpError::IsFolder),
            Ok(meta) => {
                let current = self.read_text(&file, READ_LIMIT).await?.text;
                let present = current.lines().any(|l| {
                    !l.trim_start().starts_with('#') && l.split_whitespace().any(|f| f == blob)
                });
                if present {
                    return Ok(Authorized::AlreadyThere);
                }
                let mut text = String::new();
                if !current.is_empty() && !current.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&line);
                text.push('\n');
                let mut handle = self
                    .sftp
                    .open_with_flags(file.as_str(), OpenFlags::WRITE | OpenFlags::APPEND)
                    .await?;
                // Servers that ignore APPEND still write at the end.
                let size = meta.size.unwrap_or(current.len() as u64);
                handle
                    .seek(std::io::SeekFrom::Start(size))
                    .await
                    .map_err(remote_io)?;
                handle.write_all(text.as_bytes()).await.map_err(remote_io)?;
                handle.shutdown().await.map_err(remote_io)?;
                Ok(Authorized::Added)
            }
            Err(error) => match SftpError::from(error) {
                SftpError::NotFound => {
                    let mut handle = self
                        .sftp
                        .open_with_flags_and_attributes(
                            file.as_str(),
                            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                            mode(0o600),
                        )
                        .await?;
                    handle
                        .write_all(format!("{line}\n").as_bytes())
                        .await
                        .map_err(remote_io)?;
                    handle.shutdown().await.map_err(remote_io)?;
                    self.sftp.set_metadata(file.as_str(), mode(0o600)).await?;
                    Ok(Authorized::Added)
                }
                other => Err(other),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_line_public_keys_are_written() {
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl me@laptop";
        let (line, blob) = key_line(key).unwrap();
        assert_eq!(line, key);
        assert!(blob.starts_with("AAAAC3"));
        assert!(key_line("ssh-ed25519 AAAA\ncommand=\"rm\" ssh-rsa AAAA").is_none());
        assert!(key_line("-----BEGIN OPENSSH PRIVATE KEY-----").is_none());
        assert!(key_line("ssh-ed25519 not*base64*at*all").is_none());
        assert!(key_line("").is_none());
    }
}
