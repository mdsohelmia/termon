//! Sync through a folder the user picks (iCloud Drive, Dropbox, Syncthing, a
//! network share): each device writes its library there, encrypted, and
//! merges the others' (see `termon-sync`).
//!
//! Synced: hosts (without passwords; keys by fingerprint), groups, tags,
//! snippets, trusted host keys (only ever added), and deletions. Not synced:
//! passwords, private keys, passphrases, settings, command history, layouts.
//!
//! Everything read from another device is validated exactly as if typed into
//! a form; what fails is skipped and counted, never saved.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

use termon_hosts::{
    AuthMethod, ConnectionSettings, GroupId, HostDraft, HostGroup, HostId, HostOs, KeyId,
    normalize_host,
};
use termon_secrets::{Secret, SecretSlot};
use termon_snippets::{SnippetDraft, SnippetId};
use termon_storage::{
    Database, DeletedRecord, KnownHost, RecordKind, StoredGroup, SyncApply, SyncState, SyncedHost,
    SyncedSnippet,
};
use termon_sync::{
    Device, FolderVault, GroupRecord, HostRecord, Kind, KnownHostRecord, Plan, Snapshot,
    SnippetRecord, SyncError, Tombstone, VaultKey,
};
use time::OffsetDateTime;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::{AppCore, CoreError};

/// The longest device name.
const MAX_DEVICE_NAME: usize = 64;

/// Shared by every [`SyncService`] handle: one sync at a time, and the vault
/// key once read from the credential store.
#[derive(Default)]
pub(crate) struct Shared {
    key: Mutex<Option<(Uuid, Arc<VaultKey>)>>,
    running: Mutex<()>,
}

/// Turning sync on.
pub struct SyncSetup {
    /// The folder picked; Termon works in a `Termon Sync` folder inside it.
    pub folder: PathBuf,
    pub device_name: String,
    pub passphrase: Secret,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStatus {
    Off,
    On {
        folder: PathBuf,
        device_name: String,
        last_synced_at: Option<OffsetDateTime>,
    },
    /// The vault key changed on another device (one was removed): this one
    /// needs the new passphrase.
    NeedsPassphrase {
        folder: PathBuf,
        device_name: String,
    },
}

/// What one sync did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    /// Records added, changed or deleted here.
    pub changes: usize,
    /// Other devices read.
    pub devices: usize,
    /// Other devices' files that couldn't be read (an older key, damage).
    pub unreadable: usize,
    /// Records from other devices that failed validation and were skipped.
    pub skipped: usize,
    /// Host keys not added because devices disagree about them.
    pub conflicting_host_keys: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: Uuid,
    /// `None` when its file can't be read with the current key.
    pub name: Option<String>,
    pub this_device: bool,
    pub last_synced_at: Option<OffsetDateTime>,
}

#[derive(Clone)]
pub struct SyncService {
    core: AppCore,
    db: Database,
    shared: Arc<Shared>,
}

fn device_name(name: &str) -> Result<String, CoreError> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_DEVICE_NAME
        || name.chars().any(char::is_control)
    {
        return Err(CoreError::SyncInput(format!(
            "Name this device in 1 to {MAX_DEVICE_NAME} characters."
        )));
    }
    Ok(name.to_owned())
}

/// Runs blocking vault work (files, key derivation) off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, SyncError> + Send + 'static,
) -> Result<T, CoreError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| CoreError::ShutDown)?
        .map_err(CoreError::from)
}

impl SyncService {
    pub(crate) fn new(core: AppCore, db: Database, shared: Arc<Shared>) -> Self {
        Self { core, db, shared }
    }

    pub fn status(&self) -> impl Future<Output = Result<SyncStatus, CoreError>> + use<> {
        let this = self.clone();
        self.core.run(async move { this.status_now().await })
    }

    async fn status_now(&self) -> Result<SyncStatus, CoreError> {
        let Some(state) = self.db.sync().state().await? else {
            return Ok(SyncStatus::Off);
        };
        let folder = PathBuf::from(&state.folder);
        let vault = FolderVault::in_folder(&folder);
        let current = blocking(move || vault.header().map(|h| h.key_id)).await;
        if matches!(current, Ok(id) if id != state.key_id) {
            return Ok(SyncStatus::NeedsPassphrase {
                folder,
                device_name: state.device_name,
            });
        }
        Ok(SyncStatus::On {
            folder,
            device_name: state.device_name,
            last_synced_at: state.last_synced_at,
        })
    }

    /// Starts a vault in `setup.folder`, or joins the one there, then syncs.
    pub fn turn_on(
        &self,
        setup: SyncSetup,
    ) -> impl Future<Output = Result<SyncReport, CoreError>> + use<> {
        let this = self.clone();
        self.core.run(async move {
            let name = device_name(&setup.device_name)?;
            let vault = FolderVault::in_folder(&setup.folder);
            let passphrase = setup.passphrase;
            let (header, key) = blocking(move || {
                if vault.exists() {
                    vault.unlock(passphrase.expose())
                } else {
                    vault.create(passphrase.expose())
                }
            })
            .await?;
            this.keep_key(header.key_id, key).await?;
            let previous = this.db.sync().state().await?;
            let state = SyncState {
                folder: setup.folder.to_string_lossy().into_owned(),
                device_id: previous.map(|p| p.device_id).unwrap_or_else(Uuid::now_v7),
                device_name: name,
                key_id: header.key_id,
                last_synced_at: None,
            };
            this.db.sync().save_state(&state).await?;
            this.sync_locked().await
        })
    }

    /// Takes the new passphrase after the key changed elsewhere.
    pub fn unlock(
        &self,
        passphrase: Secret,
    ) -> impl Future<Output = Result<SyncReport, CoreError>> + use<> {
        let this = self.clone();
        self.core.run(async move {
            let mut state = this.state().await?;
            let vault = FolderVault::in_folder(std::path::Path::new(&state.folder));
            let (header, key) = blocking(move || vault.unlock(passphrase.expose())).await?;
            let old = state.key_id;
            this.keep_key(header.key_id, key).await?;
            state.key_id = header.key_id;
            this.db.sync().save_state(&state).await?;
            this.forget_key(old, header.key_id).await;
            this.sync_locked().await
        })
    }

    /// Merges the other devices' changes and publishes this one's.
    pub fn sync_now(&self) -> impl Future<Output = Result<SyncReport, CoreError>> + use<> {
        let this = self.clone();
        self.core.run(async move { this.sync_locked().await })
    }

    /// The devices in the folder.
    pub fn devices(&self) -> impl Future<Output = Result<Vec<DeviceInfo>, CoreError>> + use<> {
        let this = self.clone();
        self.core.run(async move {
            let state = this.state().await?;
            let key = this.key(state.key_id).await?;
            let vault = FolderVault::in_folder(std::path::Path::new(&state.folder));
            let me = state.device_id;
            let key_id = state.key_id;
            let (files, others) =
                blocking(move || Ok((vault.device_files()?, vault.read_others(&key, key_id, me)?)))
                    .await?;
            let names: HashMap<Uuid, (String, OffsetDateTime)> = others
                .snapshots
                .into_iter()
                .map(|s| (s.device.id, (s.device.name, s.written_at)))
                .collect();
            let mut devices: Vec<DeviceInfo> = files
                .into_iter()
                .map(|file| {
                    if file.id == me {
                        DeviceInfo {
                            id: me,
                            name: Some(state.device_name.clone()),
                            this_device: true,
                            last_synced_at: state.last_synced_at,
                        }
                    } else {
                        let known = names.get(&file.id);
                        DeviceInfo {
                            id: file.id,
                            name: known.map(|(name, _)| name.clone()),
                            this_device: false,
                            last_synced_at: known.map(|(_, at)| *at),
                        }
                    }
                })
                .collect();
            devices.sort_by_key(|d| (!d.this_device, d.name.clone()));
            Ok(devices)
        })
    }

    /// Removes another device: deletes its file and changes the vault key
    /// and passphrase, so it can't read anything written from now on. The
    /// other devices ask for the new passphrase.
    pub fn remove_device(
        &self,
        id: Uuid,
        passphrase: Secret,
        new_passphrase: Secret,
    ) -> impl Future<Output = Result<SyncReport, CoreError>> + use<> {
        let this = self.clone();
        self.core.run(async move {
            let mut state = this.state().await?;
            if id == state.device_id {
                return Err(CoreError::SyncInput(
                    "To remove this device, turn sync off on it.".into(),
                ));
            }
            termon_sync::check_passphrase(new_passphrase.expose())?;
            let vault = FolderVault::in_folder(std::path::Path::new(&state.folder));
            let (header, key) = blocking(move || {
                vault.unlock(passphrase.expose())?;
                vault.remove_device(id)?;
                vault.rekey(passphrase.expose(), new_passphrase.expose())
            })
            .await?;
            let old = state.key_id;
            this.keep_key(header.key_id, key).await?;
            state.key_id = header.key_id;
            this.db.sync().save_state(&state).await?;
            this.forget_key(old, header.key_id).await;
            this.sync_locked().await
        })
    }

    /// Stops syncing on this device: its file leaves the folder and its key
    /// leaves the credential store. Hosts and snippets stay as they are.
    pub fn turn_off(&self) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let this = self.clone();
        self.core.run(async move {
            let _one_at_a_time = this.shared.running.lock().await;
            let Some(state) = this.db.sync().state().await? else {
                return Ok(());
            };
            let vault = FolderVault::in_folder(std::path::Path::new(&state.folder));
            let me = state.device_id;
            if let Err(error) = blocking(move || vault.remove_device(me)).await {
                tracing::warn!(%error, "couldn't remove this device's sync file");
            }
            let secrets = this.core.secrets();
            let slot = SecretSlot::SyncKey(state.key_id);
            tokio::task::spawn_blocking(move || secrets.delete(slot))
                .await
                .map_err(|_| CoreError::ShutDown)?
                .map_err(CoreError::Secret)?;
            this.db.sync().clear_state().await?;
            *this.shared.key.lock().await = None;
            Ok(())
        })
    }

    async fn state(&self) -> Result<SyncState, CoreError> {
        self.db
            .sync()
            .state()
            .await?
            .ok_or(CoreError::Sync(SyncError::NotSetUp))
    }

    async fn keep_key(&self, key_id: Uuid, key: VaultKey) -> Result<(), CoreError> {
        let secrets = self.core.secrets();
        let secret = Secret::new(key.to_base64().as_str());
        tokio::task::spawn_blocking(move || secrets.set(SecretSlot::SyncKey(key_id), &secret))
            .await
            .map_err(|_| CoreError::ShutDown)?
            .map_err(CoreError::Secret)?;
        *self.shared.key.lock().await = Some((key_id, Arc::new(key)));
        Ok(())
    }

    async fn forget_key(&self, old: Uuid, current: Uuid) {
        if old == current {
            return;
        }
        let secrets = self.core.secrets();
        let _ = tokio::task::spawn_blocking(move || secrets.delete(SecretSlot::SyncKey(old))).await;
    }

    async fn key(&self, key_id: Uuid) -> Result<Arc<VaultKey>, CoreError> {
        let mut held = self.shared.key.lock().await;
        if let Some((id, key)) = held.as_ref()
            && *id == key_id
        {
            return Ok(key.clone());
        }
        let secrets = self.core.secrets();
        let stored = tokio::task::spawn_blocking(move || secrets.get(SecretSlot::SyncKey(key_id)))
            .await
            .map_err(|_| CoreError::ShutDown)?
            .map_err(CoreError::Secret)?
            .ok_or(CoreError::Sync(SyncError::KeyChanged))?;
        let key = Arc::new(VaultKey::from_base64(stored.expose())?);
        *held = Some((key_id, key.clone()));
        Ok(key)
    }

    async fn sync_locked(&self) -> Result<SyncReport, CoreError> {
        let _one_at_a_time = self.shared.running.lock().await;
        let mut state = self.state().await?;
        let folder = PathBuf::from(&state.folder);
        let vault = FolderVault::in_folder(&folder);
        let header = {
            let vault = vault.clone();
            blocking(move || vault.header()).await?
        };
        if header.key_id != state.key_id {
            return Err(SyncError::KeyChanged.into());
        }
        let key = self.key(state.key_id).await?;
        let device = Device {
            id: state.device_id,
            name: state.device_name.clone(),
        };
        let local = self.export(device.clone()).await?;
        let remotes = {
            let (vault, key, me) = (vault.clone(), key.clone(), state.device_id);
            blocking(move || vault.read_others(&key, header.key_id, me)).await?
        };
        let plan = termon_sync::plan(&local, &remotes.snapshots);
        let mut report = SyncReport {
            devices: remotes.snapshots.len(),
            unreadable: remotes.unreadable,
            conflicting_host_keys: plan.conflicting_host_keys,
            ..SyncReport::default()
        };
        if !plan.is_empty() {
            let (apply, skipped) = self.prepare(&local, plan).await?;
            report.skipped = skipped;
            report.changes = apply.deletions.len()
                + apply.groups.len()
                + apply.hosts.len()
                + apply.snippets.len()
                + apply.known_hosts.len();
            self.db.sync().apply(&apply).await?;
        }
        let snapshot = self.export(device).await?;
        {
            let key_id = header.key_id;
            blocking(move || vault.write_snapshot(&key, key_id, &snapshot)).await?;
        }
        state.last_synced_at = Some(now());
        self.db.sync().save_state(&state).await?;
        if report.changes > 0 || report.skipped > 0 {
            tracing::info!(
                changes = report.changes,
                skipped = report.skipped,
                devices = report.devices,
                "synced"
            );
        }
        Ok(report)
    }

    /// This device's library as a snapshot.
    async fn export(&self, device: Device) -> Result<Snapshot, CoreError> {
        let mut snapshot = Snapshot::empty(device, now());
        let fingerprints: HashMap<KeyId, String> = self
            .db
            .keys()
            .list_keys()
            .await?
            .into_iter()
            .map(|k| (k.id, k.fingerprint))
            .collect();
        snapshot.groups = self
            .db
            .sync()
            .groups()
            .await?
            .into_iter()
            .map(|g| GroupRecord {
                id: g.id.as_uuid(),
                name: g.name,
                updated_at: g.updated_at,
            })
            .collect();
        snapshot.hosts = self
            .db
            .hosts()
            .list_hosts()
            .await?
            .into_iter()
            .map(|h| HostRecord {
                id: h.id.as_uuid(),
                key_fingerprint: h.key_id.and_then(|id| fingerprints.get(&id).cloned()),
                name: h.name,
                hostname: h.hostname,
                port: h.port,
                username: h.username,
                auth_method: h.auth_method.as_key().into(),
                os: h.os.as_key().into(),
                group_id: h.group_id.map(|g| g.as_uuid()),
                tags: h.tags,
                notes: h.notes,
                favorite: h.favorite,
                connect_timeout_secs: h.connection.connect_timeout_secs,
                keepalive_interval_secs: h.connection.keepalive_interval_secs,
                forward_agent: h.connection.forward_agent,
                created_at: h.created_at,
                updated_at: h.updated_at,
            })
            .collect();
        snapshot.snippets = self
            .db
            .snippets()
            .list()
            .await?
            .into_iter()
            .map(|s| SnippetRecord {
                id: s.id.as_uuid(),
                name: s.name,
                body: s.body,
                tags: s.tags,
                run_immediately: s.run_immediately,
                hosts: s.hosts.iter().map(|h| h.as_uuid()).collect(),
                groups: s.groups.iter().map(|g| g.as_uuid()).collect(),
                created_at: s.created_at,
                updated_at: s.updated_at,
            })
            .collect();
        snapshot.known_hosts = self
            .db
            .known_hosts()
            .list()
            .await?
            .into_iter()
            .map(|k| KnownHostRecord {
                host: k.host,
                port: k.port,
                algorithm: k.algorithm,
                public_key: k.public_key,
                fingerprint: k.fingerprint,
            })
            .collect();
        snapshot.tombstones = self
            .db
            .sync()
            .deletions()
            .await?
            .into_iter()
            .map(|d| Tombstone {
                kind: match d.kind {
                    RecordKind::Host => Kind::Host,
                    RecordKind::Group => Kind::Group,
                    RecordKind::Snippet => Kind::Snippet,
                },
                id: d.id,
                deleted_at: d.deleted_at,
            })
            .collect();
        Ok(snapshot)
    }

    /// Turns a merge plan into checked changes; returns them and how many
    /// records were refused.
    async fn prepare(&self, local: &Snapshot, plan: Plan) -> Result<(SyncApply, usize), CoreError> {
        let mut skipped = 0;
        let mut apply = SyncApply {
            deletions: plan
                .tombstones
                .iter()
                .map(|t| DeletedRecord {
                    kind: match t.kind {
                        Kind::Host => RecordKind::Host,
                        Kind::Group => RecordKind::Group,
                        Kind::Snippet => RecordKind::Snippet,
                    },
                    id: t.id,
                    deleted_at: t.deleted_at,
                })
                .collect(),
            ..SyncApply::default()
        };
        let deleted =
            |kind: Kind, id: Uuid| plan.tombstones.iter().any(|t| t.kind == kind && t.id == id);

        // Groups are one per name. When two devices each made one, every
        // device settles on the smaller id: hosts and snippets move to it.
        let mut by_name: HashMap<String, Uuid> = local
            .groups
            .iter()
            .map(|g| (g.name.to_lowercase(), g.id))
            .collect();
        let mut group_ids: HashMap<Uuid, Uuid> = local
            .groups
            .iter()
            .filter(|g| !deleted(Kind::Group, g.id))
            .map(|g| (g.id, g.id))
            .collect();
        let local_groups: HashSet<Uuid> = local.groups.iter().map(|g| g.id).collect();
        let mut incoming = plan.groups.clone();
        incoming.sort_by_key(|g| g.id);
        for group in &incoming {
            let Ok(name) = HostGroup::validate_name(&group.name) else {
                skipped += 1;
                continue;
            };
            let key = name.to_lowercase();
            let held = by_name.get(&key).copied();
            // A group deleted here but made again elsewhere under the same
            // name takes its hosts along rather than leaving them ungrouped.
            let held_deleted = held.is_some_and(|h| deleted(Kind::Group, h));
            match held {
                Some(held) if held != group.id && held < group.id && !held_deleted => {
                    group_ids.insert(group.id, held);
                    continue;
                }
                Some(held) if held != group.id => {
                    if local_groups.contains(&held) {
                        apply
                            .group_merges
                            .push((GroupId::from_uuid(held), GroupId::from_uuid(group.id)));
                    } else {
                        apply.groups.retain(|g| g.id.as_uuid() != held);
                    }
                    for target in group_ids.values_mut() {
                        if *target == held {
                            *target = group.id;
                        }
                    }
                    group_ids.insert(held, group.id);
                }
                _ => {}
            }
            by_name.insert(key, group.id);
            group_ids.insert(group.id, group.id);
            apply.groups.push(StoredGroup {
                id: GroupId::from_uuid(group.id),
                name,
                created_at: group.updated_at,
                updated_at: group.updated_at,
            });
        }
        let group = |id: Option<Uuid>| {
            id.and_then(|id| group_ids.get(&id).copied())
                .map(GroupId::from_uuid)
        };

        let keys: HashMap<String, KeyId> = self
            .db
            .keys()
            .list_keys()
            .await?
            .into_iter()
            .map(|k| (k.fingerprint, k.id))
            .collect();
        let local_hosts: HashMap<Uuid, &HostRecord> =
            local.hosts.iter().map(|h| (h.id, h)).collect();
        let mut host_ids: HashSet<Uuid> = local
            .hosts
            .iter()
            .filter(|h| !deleted(Kind::Host, h.id))
            .map(|h| h.id)
            .collect();
        for record in &plan.hosts {
            let Some(auth_method) = AuthMethod::from_key(&record.auth_method) else {
                skipped += 1;
                continue;
            };
            // Out of range here (a newer version's limits) isn't worth
            // skipping the host over: those values fall back to defaults.
            let connection = ConnectionSettings::or_defaults(
                record.connect_timeout_secs,
                record.keepalive_interval_secs,
                record.forward_agent,
            );
            let draft = HostDraft {
                name: record.name.clone(),
                hostname: record.hostname.clone(),
                port: record.port.to_string(),
                username: record.username.clone(),
                auth_method,
                // A device without the private key can't name it: keep ours.
                key_id: record
                    .key_fingerprint
                    .as_ref()
                    .and_then(|fp| keys.get(fp).copied())
                    .or_else(|| {
                        let mine = local_hosts.get(&record.id)?;
                        (auth_method == AuthMethod::PublicKey)
                            .then_some(mine.key_fingerprint.as_ref())
                            .flatten()
                            .and_then(|fp| keys.get(fp).copied())
                    }),
                // Not knowing the OS isn't a change to it.
                os: match HostOs::from_key(&record.os) {
                    HostOs::Unknown => local_hosts
                        .get(&record.id)
                        .map_or(HostOs::Unknown, |mine| HostOs::from_key(&mine.os)),
                    os => os,
                },
                group_id: group(record.group_id),
                tags: record.tags.join(", "),
                notes: record.notes.clone(),
                favorite: record.favorite,
                forward_agent: connection.forward_agent,
                connect_timeout_secs: connection.connect_timeout_secs,
                keepalive_interval_secs: connection.keepalive_interval_secs,
            };
            let Ok(host) = draft.validate() else {
                tracing::warn!(id = %record.id, "a synced host failed validation; skipped");
                skipped += 1;
                continue;
            };
            host_ids.insert(record.id);
            apply.hosts.push(SyncedHost {
                id: HostId::from_uuid(record.id),
                host,
                created_at: record.created_at,
                updated_at: record.updated_at,
            });
        }

        for record in &plan.snippets {
            let draft = SnippetDraft {
                name: record.name.clone(),
                body: record.body.clone(),
                tags: record.tags.join(", "),
                run_immediately: record.run_immediately,
                hosts: record
                    .hosts
                    .iter()
                    .filter(|id| host_ids.contains(id))
                    .map(|id| HostId::from_uuid(*id))
                    .collect(),
                groups: record
                    .groups
                    .iter()
                    .filter_map(|id| group(Some(*id)))
                    .collect(),
            };
            let Ok(snippet) = draft.validate() else {
                tracing::warn!(id = %record.id, "a synced snippet failed validation; skipped");
                skipped += 1;
                continue;
            };
            apply.snippets.push(SyncedSnippet {
                id: SnippetId::from_uuid(record.id),
                snippet,
                created_at: record.created_at,
                updated_at: record.updated_at,
            });
        }

        for record in &plan.known_hosts {
            let host = normalize_host(&record.host);
            let parsed = termon_keys::parse_public_key(&record.public_key);
            let valid = !host.is_empty()
                && host.len() <= 253
                && !host.chars().any(|c| c.is_control() || c.is_whitespace())
                && record.port > 0
                && parsed.as_ref().is_some_and(|key| {
                    key.fingerprint == record.fingerprint && key.algorithm == record.algorithm
                });
            match parsed.filter(|_| valid) {
                Some(key) => apply.known_hosts.push(KnownHost {
                    host,
                    port: record.port,
                    algorithm: key.algorithm,
                    public_key: key.public_key,
                    fingerprint: key.fingerprint,
                    added_at: now(),
                }),
                None => skipped += 1,
            }
        }
        Ok((apply, skipped))
    }
}

/// The folder already holds Termon sync data (so turning sync on there joins
/// it rather than starting one).
pub fn folder_has_vault(folder: &std::path::Path) -> bool {
    FolderVault::in_folder(folder).exists()
}

fn now() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    now.replace_nanosecond(0).unwrap_or(now)
}
