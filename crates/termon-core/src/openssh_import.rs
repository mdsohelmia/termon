//! Importing from OpenSSH: hosts from `~/.ssh/config` and trusted keys from
//! `~/.ssh/known_hosts`. Both files are only read. A key already saved for a
//! server is never replaced, even if `known_hosts` has a different one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use termon_hosts::{
    ConfigHost, HostDraft, KnownHostEntry, KnownHostsScan, key_rank, parse_known_hosts,
    parse_ssh_config,
};
use termon_storage::{HostRepository, KnownHostRepository, StorageError};

use crate::{AppCore, CoreError};

/// Larger files aren't read: real ones are far smaller.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// A host from `~/.ssh/config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportCandidate {
    pub host: ConfigHost,
    /// A host with the same address, port and user is already saved.
    pub saved: bool,
}

/// What could be imported.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportPreview {
    /// `None` when there's no `config` file.
    pub hosts: Option<Vec<ImportCandidate>>,
    /// `None` when there's no `known_hosts` file.
    pub known_hosts: Option<KnownHostsScan>,
}

/// What an import did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportResult {
    pub hosts_added: usize,
    pub keys_added: usize,
    /// Servers whose key was already saved, matching.
    pub keys_already_saved: usize,
    /// Servers with a different key already saved: Termon's was kept.
    pub keys_kept: usize,
}

#[derive(Clone)]
pub struct OpenSshImport {
    core: AppCore,
    hosts: HostRepository,
    known_hosts: KnownHostRepository,
}

/// The file's text, `None` if it doesn't exist.
fn read(path: &Path) -> Result<Option<String>, CoreError> {
    let unreadable = |error: std::io::Error| {
        CoreError::Import(format!("Couldn’t read {}: {error}", path.display()))
    };
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unreadable(error)),
    };
    if metadata.len() > MAX_FILE_BYTES {
        return Err(CoreError::Import(format!(
            "{} is too large to be an OpenSSH file.",
            path.display()
        )));
    }
    let bytes = std::fs::read(path).map_err(unreadable)?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

impl OpenSshImport {
    pub(crate) fn new(
        core: AppCore,
        hosts: HostRepository,
        known_hosts: KnownHostRepository,
    ) -> Self {
        Self {
            core,
            hosts,
            known_hosts,
        }
    }

    /// Reads `config` and `known_hosts` in `ssh_dir` (usually `~/.ssh`).
    pub fn preview(
        &self,
        ssh_dir: PathBuf,
    ) -> impl Future<Output = Result<ImportPreview, CoreError>> + use<> {
        let repo = self.hosts.clone();
        self.core.run(async move {
            let config = read(&ssh_dir.join("config"))?;
            let known = read(&ssh_dir.join("known_hosts"))?;
            let saved = repo.list_hosts().await?;
            let hosts = config.map(|text| {
                parse_ssh_config(&text)
                    .into_iter()
                    .map(|host| {
                        let draft = host.draft();
                        let saved = saved.iter().any(|h| {
                            h.hostname.eq_ignore_ascii_case(&host.hostname)
                                && h.port == host.port
                                && (draft.username.is_empty() || h.username == draft.username)
                        });
                        ImportCandidate { host, saved }
                    })
                    .collect()
            });
            Ok(ImportPreview {
                hosts,
                known_hosts: known.map(|text| parse_known_hosts(&text)),
            })
        })
    }

    /// Saves `hosts` and trusts `keys` (one per server: the kind Termon asks
    /// for first), never replacing a saved key.
    pub fn import(
        &self,
        hosts: Vec<HostDraft>,
        keys: Vec<KnownHostEntry>,
    ) -> impl Future<Output = Result<ImportResult, CoreError>> + use<> {
        let (repo, known) = (self.hosts.clone(), self.known_hosts.clone());
        self.core.run(async move {
            let mut result = ImportResult::default();
            for draft in hosts {
                let input = draft.validate().map_err(CoreError::Invalid)?;
                repo.create_host(&input).await?;
                result.hosts_added += 1;
            }

            let mut servers: HashMap<(String, u16), Vec<KnownHostEntry>> = HashMap::new();
            for entry in keys {
                servers
                    .entry((entry.host.clone(), entry.port))
                    .or_default()
                    .push(entry);
            }
            let mut servers: Vec<_> = servers.into_iter().collect();
            servers.sort_by(|a, b| a.0.cmp(&b.0));
            for ((host, port), mut entries) in servers {
                if let Some(saved) = known.get(&host, port).await? {
                    if entries
                        .iter()
                        .any(|e| e.key.fingerprint == saved.fingerprint)
                    {
                        result.keys_already_saved += 1;
                    } else {
                        result.keys_kept += 1;
                    }
                    continue;
                }
                entries.sort_by_key(|e| key_rank(&e.key.algorithm));
                let best = &entries[0].key;
                match known
                    .trust(
                        &host,
                        port,
                        &best.algorithm,
                        &best.public_key,
                        &best.fingerprint,
                    )
                    .await
                {
                    Ok(_) => result.keys_added += 1,
                    // Saved meanwhile (a connection just now): keep it.
                    Err(StorageError::HostKeyExists) => result.keys_kept += 1,
                    Err(error) => return Err(error.into()),
                }
            }
            Ok(result)
        })
    }
}
