//! Application lifecycle and services.
//!
//! Secrets (passwords, private keys, passphrases) go only to the
//! [`SecretStore`]; the database records just whether one was saved.
//!
//! [`AppCore`] owns the I/O runtime and the database. The UI talks to it only
//! through the typed service handles returned by [`AppCore::hosts`] and
//! [`AppCore::settings`]. Every service method returns a future that runs on
//! the core's Tokio runtime, so it can be awaited from any executor (including
//! GPUI's) without the caller depending on Tokio.

mod error;
mod files;
mod history;
mod hosts;
mod keys;
mod layout;
mod openssh_import;
mod sessions;
mod settings;
mod snippets;
mod stats;
mod sync;

use std::{future::Future, sync::Arc, time::Duration};

use termon_platform::AppPaths;
use termon_secrets::{KeyringStore, MemoryStore, SecretStore};
use termon_storage::Database;
use tokio::runtime::Runtime;

pub use error::CoreError;
pub use files::{
    Authorized, Cancel, Entry, EntryKind, RemoteFiles, RemotePath, Saved, SftpError, Stamp,
    TEXT_LIMIT, TextFile, check_name,
};
pub use history::{HistoryEntry, HistoryService};
pub use hosts::{HostCatalog, HostService, PasswordChange};
pub use keys::{KeyImport, KeyService};
pub use layout::{
    Layout, LayoutNode, LayoutService, MAX_PANES_PER_TAB, MAX_TABS, SplitAxis, normalized,
};
pub use sessions::{
    KnownHostService, SessionEvent, SessionFailure, SessionGroup, SessionHandle, SessionInput,
    SessionService, ShellId,
};
pub use stats::{
    Disk, Load, Memory, Mount, Process, STATS_COMMAND, ServerStats, StatsUpdate, Traffic,
};
pub use termon_secrets::{Secret, SecretError};
pub use termon_ssh::{
    ChallengeField, PtySize, SecretRequest, ServerKey, ShellInput, SshError, Stage,
};
/// Reply channels carried by [`SessionEvent`] questions.
pub use tokio::sync::oneshot;

/// Set to `memory` to keep secrets in process memory instead of the OS
/// credential store (development and UI review only; nothing persists).
pub const SECRET_STORE_ENV: &str = "TERMON_SECRET_STORE";
pub use openssh_import::{ImportCandidate, ImportPreview, ImportResult, OpenSshImport};
pub use settings::SettingsService;
pub use snippets::SnippetService;
pub use sync::{DeviceInfo, SyncReport, SyncService, SyncSetup, SyncStatus, folder_has_vault};
pub use termon_snippets::{
    FieldError as SnippetFieldError, FillError, Placeholder, Relevance, Snippet, SnippetDraft,
    SnippetField, SnippetId, fill, for_host, placeholders,
};
pub use termon_sync::{MIN_PASSPHRASE_CHARS, SyncError, VAULT_DIR as SYNC_FOLDER_NAME};

/// The running application core. Cheap to clone.
#[derive(Clone)]
pub struct AppCore {
    inner: Arc<Inner>,
}

struct Inner {
    runtime: Runtime,
    database: Database,
    secrets: Arc<dyn SecretStore>,
    paths: AppPaths,
    sync: Arc<sync::Shared>,
}

impl AppCore {
    /// Resolves data locations, starts the I/O runtime, and opens the database.
    ///
    /// Blocks the calling thread until the database is migrated.
    pub fn start(paths: AppPaths) -> Result<Self, CoreError> {
        if paths.ensure_data_dir()? {
            tracing::info!("moved data from before the rename to Termon");
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("termon-io")
            .enable_all()
            .build()
            .map_err(CoreError::Runtime)?;
        let database = runtime.block_on(Database::open(&paths.database_file()))?;
        let in_memory = std::env::var(SECRET_STORE_ENV).is_ok_and(|value| value == "memory");
        let secrets: Arc<dyn SecretStore> = if in_memory {
            tracing::warn!("secrets are kept in memory only ({SECRET_STORE_ENV}=memory)");
            Arc::new(MemoryStore::new())
        } else {
            Arc::new(KeyringStore::default())
        };
        if !in_memory {
            runtime.spawn(move_legacy_secrets(database.clone(), paths.clone()));
        }
        Ok(Self {
            inner: Arc::new(Inner {
                runtime,
                database,
                secrets,
                paths,
                sync: Arc::default(),
            }),
        })
    }

    /// Starts a core over an in-memory database, for tests.
    pub fn start_in_memory() -> Result<Self, CoreError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(CoreError::Runtime)?;
        let database = runtime.block_on(Database::open_in_memory())?;
        Ok(Self {
            inner: Arc::new(Inner {
                runtime,
                database,
                secrets: Arc::new(MemoryStore::new()),
                paths: AppPaths::at(std::env::temp_dir()),
                sync: Arc::default(),
            }),
        })
    }

    pub fn paths(&self) -> &AppPaths {
        &self.inner.paths
    }

    pub fn hosts(&self) -> HostService {
        HostService::new(self.clone(), self.inner.database.hosts())
    }

    pub fn keys(&self) -> KeyService {
        KeyService::new(self.clone(), self.inner.database.keys())
    }

    pub fn sessions(&self) -> SessionService {
        SessionService::new(
            self.clone(),
            self.inner.database.hosts(),
            self.inner.database.known_hosts(),
        )
    }

    pub fn layouts(&self) -> LayoutService {
        LayoutService::new(self.clone(), self.inner.database.layouts())
    }

    pub fn snippets(&self) -> SnippetService {
        SnippetService::new(self.clone(), self.inner.database.snippets())
    }

    pub fn history(&self) -> HistoryService {
        HistoryService::new(self.clone(), self.inner.database.history())
    }

    pub fn openssh_import(&self) -> OpenSshImport {
        OpenSshImport::new(
            self.clone(),
            self.inner.database.hosts(),
            self.inner.database.known_hosts(),
        )
    }

    pub fn known_hosts(&self) -> KnownHostService {
        KnownHostService::new(self.clone(), self.inner.database.known_hosts())
    }

    pub(crate) fn secrets(&self) -> Arc<dyn SecretStore> {
        self.inner.secrets.clone()
    }

    pub fn sync(&self) -> SyncService {
        SyncService::new(
            self.clone(),
            self.inner.database.clone(),
            self.inner.sync.clone(),
        )
    }

    pub fn settings(&self) -> SettingsService {
        SettingsService::new(self.clone(), self.inner.database.settings())
    }

    /// Runs `future` on the I/O runtime and returns a handle that can be
    /// awaited from any executor.
    pub(crate) fn run<T, F>(
        &self,
        future: F,
    ) -> impl Future<Output = Result<T, CoreError>> + use<T, F>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, CoreError>> + Send + 'static,
    {
        let handle = self.inner.runtime.spawn(future);
        async move { handle.await.map_err(|_| CoreError::ShutDown)? }
    }

    pub(crate) fn runtime(&self) -> &tokio::runtime::Runtime {
        &self.inner.runtime
    }

    /// Starts a background task on the I/O runtime.
    pub(crate) fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        self.inner.runtime.spawn(future);
    }

    /// Runs a credential-store call on a blocking thread: the OS may show an
    /// unlock prompt, which must never stall the I/O workers or the UI.
    pub(crate) async fn with_secrets<T, F>(&self, call: F) -> Result<T, CoreError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn SecretStore) -> Result<T, SecretError> + Send + 'static,
    {
        let store = self.secrets();
        tokio::task::spawn_blocking(move || call(store.as_ref()))
            .await
            .map_err(|_| CoreError::ShutDown)?
            .map_err(CoreError::Secret)
    }

    /// Closes the database and stops the runtime. Call once, on quit.
    pub fn shutdown(&self) {
        let database = self.inner.database.clone();
        self.inner.runtime.block_on(async move {
            let _ = tokio::time::timeout(Duration::from_secs(2), database.close()).await;
        });
        tracing::info!("core shut down");
    }
}

/// Marks that Keychain entries from before the rename have been moved.
const SECRETS_MOVED_MARKER: &str = ".keychain-renamed";

/// Moves Keychain entries filed under the pre-rename service name
/// (`dev.terminus.Terminus`) to the current one, once. Only ids known to the
/// database are looked up. Failures are logged and retried next start.
async fn move_legacy_secrets(database: Database, paths: AppPaths) {
    let marker = paths.data_dir().join(SECRETS_MOVED_MARKER);
    if marker.exists() {
        return;
    }
    let slots = async {
        let hosts = database.hosts().list_hosts().await?;
        let keys = database.keys().list_keys().await?;
        let mut slots: Vec<termon_secrets::SecretSlot> = hosts
            .iter()
            .filter(|host| host.password_saved)
            .map(|host| termon_secrets::SecretSlot::HostPassword(host.id.as_uuid()))
            .collect();
        for key in &keys {
            slots.push(termon_secrets::SecretSlot::PrivateKey(key.id.as_uuid()));
            if key.passphrase_saved {
                slots.push(termon_secrets::SecretSlot::KeyPassphrase(key.id.as_uuid()));
            }
        }
        Ok::<_, termon_storage::StorageError>(slots)
    }
    .await;
    let slots = match slots {
        Ok(slots) => slots,
        Err(error) => {
            tracing::warn!(%error, "couldn't list secrets to move after the rename");
            return;
        }
    };
    let result = tokio::task::spawn_blocking(move || {
        termon_secrets::move_secrets(&KeyringStore::legacy(), &KeyringStore::default(), slots)
    })
    .await;
    match result {
        Ok(Ok(moved)) => {
            if moved > 0 {
                tracing::info!(moved, "moved keychain entries to the Termon service");
            }
            if let Err(error) = std::fs::write(&marker, b"") {
                tracing::warn!(%error, "couldn't record the keychain move");
            }
        }
        Ok(Err(error)) => tracing::warn!(%error, "moving keychain entries failed; will retry"),
        Err(_) => {}
    }
}
