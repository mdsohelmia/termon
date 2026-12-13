//! The sync folder: `<chosen folder>/Termon Sync/` holds `vault.json` (the
//! wrapped vault key and how to derive the passphrase key) and
//! `devices/<device id>.tsync`, one encrypted snapshot per device. Each file
//! has one writer, so folder services never have to merge a file; a device
//! only ever writes its own.
//!
//! Every write goes to a temporary file first and is then moved into place,
//! so a reader never sees half a file.

use std::{
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    SyncError,
    crypto::{KdfParams, VaultKey, check_passphrase, random_salt},
    model::{FORMAT, Snapshot},
};

/// The folder Termon makes inside the one the user picks.
pub const VAULT_DIR: &str = "Termon Sync";
const HEADER_FILE: &str = "vault.json";
const DEVICES_DIR: &str = "devices";
const EXTENSION: &str = "tsync";
/// Largest file read: a header, or a device's whole library.
const HEADER_LIMIT: u64 = 64 * 1024;
const SNAPSHOT_LIMIT: u64 = 32 * 1024 * 1024;

/// `vault.json`. Public: holds no secret in the clear.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub format: u32,
    /// Changes whenever the vault key does (a device was removed).
    pub key_id: Uuid,
    salt: String,
    kdf: KdfParams,
    /// The vault key sealed with the passphrase key.
    wrapped_key: String,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    format: u32,
    key_id: Uuid,
    device: Uuid,
    sealed: String,
}

/// A device's file, as listed without opening it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceFile {
    pub id: Uuid,
    pub modified: Option<OffsetDateTime>,
}

/// Other devices' snapshots that could be opened, and how many couldn't.
#[derive(Debug, Default)]
pub struct Remotes {
    pub snapshots: Vec<Snapshot>,
    /// Sealed with an older key (the device hasn't caught up yet, or was
    /// removed), damaged, or not Termon's.
    pub unreadable: usize,
}

fn wrap_aad(key_id: Uuid) -> Vec<u8> {
    format!("termon-sync/v1/vault-key/{key_id}").into_bytes()
}

fn snapshot_aad(key_id: Uuid, device: Uuid) -> Vec<u8> {
    format!("termon-sync/v1/device/{key_id}/{device}").into_bytes()
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, SyncError> {
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > limit {
        return Err(SyncError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(SyncError::TooLarge);
    }
    Ok(bytes)
}

/// Writes `bytes` to `path` through a temporary file beside it.
fn write_atomically(path: &Path, bytes: &[u8], replace: bool) -> Result<(), SyncError> {
    let dir = path
        .parent()
        .ok_or_else(|| SyncError::Io("no folder".into()))?;
    let temp = dir.join(format!(".{}.tmp", Uuid::now_v7()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        if replace {
            fs::rename(&temp, path)?;
        } else {
            // A link fails if the name is taken: never replaces.
            fs::hard_link(&temp, path)?;
            fs::remove_file(&temp)?;
        }
        Ok::<_, std::io::Error>(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            SyncError::AlreadySetUp
        } else {
            SyncError::from(error)
        }
    })
}

/// A sync folder on disk (or in a folder a cloud service syncs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderVault {
    root: PathBuf,
}

impl FolderVault {
    /// The vault inside the folder the user picked.
    pub fn in_folder(chosen: &Path) -> Self {
        Self {
            root: chosen.join(VAULT_DIR),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn header_path(&self) -> PathBuf {
        self.root.join(HEADER_FILE)
    }

    fn device_path(&self, id: Uuid) -> PathBuf {
        self.root
            .join(DEVICES_DIR)
            .join(format!("{id}.{EXTENSION}"))
    }

    pub fn exists(&self) -> bool {
        self.header_path().is_file()
    }

    pub fn header(&self) -> Result<Header, SyncError> {
        let path = self.header_path();
        if !path.exists() {
            return Err(SyncError::NotSetUp);
        }
        let header: Header = serde_json::from_slice(&read_limited(&path, HEADER_LIMIT)?)
            .map_err(|_| SyncError::Corrupt("vault.json".into()))?;
        if header.format != FORMAT {
            return Err(SyncError::Corrupt(format!(
                "vault format {} (update Termon)",
                header.format
            )));
        }
        Ok(header)
    }

    fn new_header(passphrase: &str) -> Result<(Header, VaultKey), SyncError> {
        check_passphrase(passphrase)?;
        let key = VaultKey::generate()?;
        let salt = random_salt()?;
        let kdf = KdfParams::RECOMMENDED;
        let key_id = Uuid::new_v4();
        let wrapping = kdf.derive(passphrase, &salt)?;
        let wrapped = wrapping.seal(key.as_bytes(), &wrap_aad(key_id))?;
        let header = Header {
            format: FORMAT,
            key_id,
            salt: STANDARD.encode(salt),
            kdf,
            wrapped_key: STANDARD.encode(wrapped),
        };
        Ok((header, key))
    }

    fn write_header(&self, header: &Header, replace: bool) -> Result<(), SyncError> {
        fs::create_dir_all(self.root.join(DEVICES_DIR))?;
        let json = serde_json::to_vec_pretty(header).map_err(|_| SyncError::Crypto)?;
        write_atomically(&self.header_path(), &json, replace)
    }

    /// Starts a new vault. Refuses a folder that already has one.
    pub fn create(&self, passphrase: &str) -> Result<(Header, VaultKey), SyncError> {
        if self.exists() {
            return Err(SyncError::AlreadySetUp);
        }
        let (header, key) = Self::new_header(passphrase)?;
        self.write_header(&header, false)?;
        Ok((header, key))
    }

    /// The vault key, for a device joining with the passphrase.
    pub fn unlock(&self, passphrase: &str) -> Result<(Header, VaultKey), SyncError> {
        let header = self.header()?;
        let salt = STANDARD
            .decode(&header.salt)
            .map_err(|_| SyncError::Corrupt("salt".into()))?;
        let wrapped = STANDARD
            .decode(&header.wrapped_key)
            .map_err(|_| SyncError::Corrupt("wrapped key".into()))?;
        if salt.len() < 16 {
            return Err(SyncError::Corrupt("salt".into()));
        }
        let wrapping = header.kdf.derive(passphrase, &salt)?;
        let bytes = wrapping
            .open(&wrapped, &wrap_aad(header.key_id))
            .ok_or(SyncError::WrongPassphrase)?;
        let key =
            VaultKey::from_slice(&bytes).ok_or_else(|| SyncError::Corrupt("wrapped key".into()))?;
        Ok((header, key))
    }

    /// A new vault key and passphrase (after removing a device). Other
    /// devices' files can't be read until they join again; the removed one
    /// can't read anything written from now on.
    pub fn rekey(
        &self,
        passphrase: &str,
        new_passphrase: &str,
    ) -> Result<(Header, VaultKey), SyncError> {
        self.unlock(passphrase)?;
        let (header, key) = Self::new_header(new_passphrase)?;
        self.write_header(&header, true)?;
        Ok((header, key))
    }

    /// Writes this device's snapshot.
    pub fn write_snapshot(
        &self,
        key: &VaultKey,
        key_id: Uuid,
        snapshot: &Snapshot,
    ) -> Result<(), SyncError> {
        let device = snapshot.device.id;
        let json =
            zeroize::Zeroizing::new(serde_json::to_vec(snapshot).map_err(|_| SyncError::Crypto)?);
        if json.len() as u64 > SNAPSHOT_LIMIT {
            return Err(SyncError::TooLarge);
        }
        let envelope = Envelope {
            format: FORMAT,
            key_id,
            device,
            sealed: STANDARD.encode(key.seal(&json, &snapshot_aad(key_id, device))?),
        };
        let bytes = serde_json::to_vec(&envelope).map_err(|_| SyncError::Crypto)?;
        fs::create_dir_all(self.root.join(DEVICES_DIR))?;
        write_atomically(&self.device_path(device), &bytes, true)
    }

    /// Device files present, by id. Other names (a cloud service's
    /// “conflicted copy”, temporary files) are ignored.
    pub fn device_files(&self) -> Result<Vec<DeviceFile>, SyncError> {
        let dir = self.root.join(DEVICES_DIR);
        let Ok(entries) = fs::read_dir(&dir) else {
            return Ok(Vec::new());
        };
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some(EXTENSION) {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .map(OffsetDateTime::from);
            files.push(DeviceFile { id, modified });
        }
        files.sort_by_key(|f| f.id);
        Ok(files)
    }

    /// Opens one device's snapshot; `None` when it can't be read with `key`.
    fn read_snapshot(&self, key: &VaultKey, key_id: Uuid, id: Uuid) -> Option<Snapshot> {
        let bytes = read_limited(&self.device_path(id), SNAPSHOT_LIMIT + 1024 * 1024).ok()?;
        let envelope: Envelope = serde_json::from_slice(&bytes).ok()?;
        if envelope.format != FORMAT || envelope.key_id != key_id || envelope.device != id {
            return None;
        }
        let sealed = STANDARD.decode(&envelope.sealed).ok()?;
        let json = key.open(&sealed, &snapshot_aad(key_id, id))?;
        let snapshot: Snapshot = serde_json::from_slice(&json).ok()?;
        (snapshot.format == FORMAT && snapshot.device.id == id).then_some(snapshot)
    }

    /// Every other device's snapshot readable with the current key.
    pub fn read_others(
        &self,
        key: &VaultKey,
        key_id: Uuid,
        me: Uuid,
    ) -> Result<Remotes, SyncError> {
        let mut remotes = Remotes::default();
        for file in self.device_files()? {
            if file.id == me {
                continue;
            }
            match self.read_snapshot(key, key_id, file.id) {
                Some(snapshot) => remotes.snapshots.push(snapshot),
                None => remotes.unreadable += 1,
            }
        }
        Ok(remotes)
    }

    /// Deletes a device's file (it's gone from the list; pair with
    /// [`FolderVault::rekey`] so it can't read on).
    pub fn remove_device(&self, id: Uuid) -> Result<(), SyncError> {
        match fs::remove_file(self.device_path(id)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}
