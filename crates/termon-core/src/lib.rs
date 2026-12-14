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

mod agent;
mod completion;
mod error;
mod files;
mod fleet;
mod fleet_jobs;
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

pub use agent::{
    ADAPTER_ENV, AGENT_COMMAND_TIMEOUT, AGENT_OUTPUT_LIMIT, AgentService, ServerTools, SnippetIdea,
    parse_snippet_idea, provider_of,
};
pub use completion::{COMPLETIONS_DIR, SpecProblem, load_specs};
pub use error::CoreError;
pub use files::{
    Authorized, Cancel, Entry, EntryKind, RemoteFiles, RemotePath, Saved, SftpError, Stamp,
    TEXT_LIMIT, TextFile, check_name,
};
pub use fleet::{
    FLEET_COMMAND_TIMEOUT, FLEET_OUTPUT_LIMIT, FleetRules, FleetServers, fleet_levels, fleet_rules,
};
pub use fleet_jobs::{FleetJobs, MAX_JOBS, job_markdown};
pub use history::{HistoryEntry, HistoryService};
pub use hosts::{HostCatalog, HostService, PasswordChange};
pub use keys::{KeyImport, KeyService};
pub use layout::{
    Layout, LayoutNode, LayoutService, MAX_PANES_PER_TAB, MAX_TABS, SplitAxis, normalized,
};
pub use sessions::{
    CommandError, KnownHostService, SessionEvent, SessionFailure, SessionGroup, SessionHandle,
    SessionInput, SessionService, ShellId,
};
pub use stats::{
    Disk, Load, Memory, Mount, Process, STATS_COMMAND, ServerStats, StatsUpdate, Traffic,
};
pub use termon_secrets::{Secret, SecretError};
pub use termon_ssh::{
    ChallengeField, CommandOutput, PtySize, SecretRequest, ServerKey, ShellInput, SshError, Stage,
};
/// Reply channels carried by [`SessionEvent`] questions.
pub use tokio::sync::oneshot;

/// Set to `memory` to keep secrets in process memory instead of the OS
/// credential store (development and UI review only; nothing persists).
pub const SECRET_STORE_ENV: &str = "TERMON_SECRET_STORE";
pub use openssh_import::{ImportCandidate, ImportPreview, ImportResult, OpenSshImport};
pub use settings::SettingsService;
pub use snippets::{PackAdded, SnippetService};
pub use sync::{DeviceInfo, SyncReport, SyncService, SyncSetup, SyncStatus, folder_has_vault};
pub use termon_snippets::{
    FieldError as SnippetFieldError, FillError, LIBRARY, Pack as SnippetPack, Placeholder,
    Relevance, Snippet, SnippetDraft, SnippetField, SnippetId, fill, for_host, placeholders,
    problem as placeholder_problem,
};
pub use termon_storage::{AuditKind, AuditOutcome, AuditRow, Job, JobId, JobKind, JobStatus};
pub use termon_sync::{MIN_PASSPHRASE_CHARS, SyncError, VAULT_DIR as SYNC_FOLDER_NAME};

/// The running application core. Cheap to clone.
#[derive(Clone)]
pub struct AppCore {
    inner: Arc<Inner>,
}

struct Inner {
    /// Always `Some` until the core is dropped.
    runtime: Option<Runtime>,
    database: Database,
    secrets: Arc<dyn SecretStore>,
    paths: AppPaths,
    sync: Arc<sync::Shared>,
    agent: Arc<agent::Shared>,
}

impl AppCore {
    /// Resolves data locations, starts the I/O runtime, and opens the database.
    ///
    /// Blocks the calling thread until the database is migrated.
    pub fn start(paths: AppPaths) -> Result<Self, CoreError> {
        let in_memory = std::env::var(SECRET_STORE_ENV).is_ok_and(|value| value == "memory");
        if in_memory {
            tracing::warn!("secrets are kept in memory only ({SECRET_STORE_ENV}=memory)");
            return Self::start_with_memory_secrets(paths);
        }
        let core = Self::start_with(paths, Arc::new(KeyringStore::default()))?;
        core.spawn(move_legacy_secrets(
            core.inner.database.clone(),
            core.inner.paths.clone(),
        ));
        Ok(core)
    }

    /// Like [`AppCore::start`], with secrets kept in process memory: for
    /// tests and UI review, over a real data folder.
    pub fn start_with_memory_secrets(paths: AppPaths) -> Result<Self, CoreError> {
        Self::start_with(paths, Arc::new(MemoryStore::new()))
    }

    fn start_with(paths: AppPaths, secrets: Arc<dyn SecretStore>) -> Result<Self, CoreError> {
        if paths.ensure_data_dir()? {
            tracing::info!("moved data from before the rename to Termon");
        }
        let runtime = io_runtime(2)?;
        let database = runtime.block_on(Database::open(&paths.database_file()))?;
        Ok(Self::assemble(runtime, database, secrets, paths))
    }

    /// Starts a core over an in-memory database, for tests.
    pub fn start_in_memory() -> Result<Self, CoreError> {
        let runtime = io_runtime(1)?;
        let database = runtime.block_on(Database::open_in_memory())?;
        let paths = AppPaths::at(std::env::temp_dir());
        Ok(Self::assemble(
            runtime,
            database,
            Arc::new(MemoryStore::new()),
            paths,
        ))
    }

    fn assemble(
        runtime: Runtime,
        database: Database,
        secrets: Arc<dyn SecretStore>,
        paths: AppPaths,
    ) -> Self {
        // Jobs still running were left so when Termon last quit; mark them
        // before any new one starts.
        match runtime.block_on(database.fleet().interrupt_running()) {
            Ok(0) => {}
            Ok(count) => tracing::info!(count, "fleet jobs marked interrupted"),
            Err(error) => tracing::warn!(%error, "couldn't mark unfinished fleet jobs"),
        }
        Self {
            inner: Arc::new(Inner {
                runtime: Some(runtime),
                database,
                secrets,
                paths,
                sync: Arc::default(),
                agent: Arc::default(),
            }),
        }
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

    /// Completion specs: built-in, plus the user's in the data folder's
    /// [`COMPLETIONS_DIR`]. Reads files; call once at startup.
    pub fn completion_specs(&self) -> (termon_suggest::Specs, Vec<SpecProblem>) {
        load_specs(&self.inner.paths.data_dir().join(COMPLETIONS_DIR))
    }

    /// Fleet jobs and their audit.
    pub fn fleet_jobs(&self) -> FleetJobs {
        FleetJobs::new(self.clone(), self.fleet_repo())
    }

    pub(crate) fn fleet_repo(&self) -> termon_storage::FleetRepository {
        self.inner.database.fleet()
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

    pub fn agent(&self) -> AgentService {
        AgentService::new(self.clone(), self.inner.agent.clone())
    }

    pub fn settings(&self) -> SettingsService {
        SettingsService::new(self.clone(), self.inner.database.settings())
    }

    /// Runs `future` on the I/O runtime and returns a handle that can be
    /// awaited from any executor.
    pub(crate) fn run<T, E, F>(
        &self,
        future: F,
    ) -> impl Future<Output = Result<T, E>> + use<T, E, F>
    where
        T: Send + 'static,
        E: From<ShutDown> + Send + 'static,
        F: Future<Output = Result<T, E>> + Send + 'static,
    {
        let handle = self.inner.runtime().spawn(future);
        async move { handle.await.map_err(|_| ShutDown)? }
    }

    pub(crate) fn runtime(&self) -> &tokio::runtime::Runtime {
        self.inner.runtime()
    }

    /// Starts a background task on the I/O runtime.
    pub(crate) fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        self.inner.runtime().spawn(future);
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
    ///
    /// Fleet audit records still queued for a job's writer (see
    /// `fleet_jobs::JobRecorder`) may be lost here: the database closes
    /// without waiting for them, and a job whose thread was still open is
    /// never ended. The next start marks it interrupted
    /// ([`FleetRepository::interrupt_running`](termon_storage::FleetRepository::interrupt_running)),
    /// so the history says it was cut short rather than showing it complete.
    pub fn shutdown(&self) {
        let database = self.inner.database.clone();
        self.inner.runtime().block_on(async move {
            let _ = tokio::time::timeout(Duration::from_secs(2), database.close()).await;
        });
        tracing::info!("core shut down");
    }
}

impl Inner {
    fn runtime(&self) -> &Runtime {
        self.runtime
            .as_ref()
            .expect("the runtime lives as long as the core")
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let Some(runtime) = self.runtime.take() else {
            return;
        };
        // The last handle can go inside a task on the runtime itself (a
        // service call still running when the UI let go), where dropping a
        // runtime panics. There, let it wind down without waiting.
        if tokio::runtime::Handle::try_current().is_ok() {
            runtime.shutdown_background();
        }
    }
}

/// The I/O runtime, with `workers` threads.
fn io_runtime(workers: usize) -> Result<Runtime, CoreError> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .thread_name("termon-io")
        .enable_all()
        .build()
        .map_err(CoreError::Runtime)
}

/// The runtime stopped before a task on it finished.
pub(crate) struct ShutDown;

impl From<ShutDown> for CoreError {
    fn from(_: ShutDown) -> Self {
        CoreError::ShutDown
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::AppCore;

    #[test]
    fn the_last_handle_can_go_inside_a_task_on_the_runtime() {
        let core = AppCore::start_in_memory().unwrap();
        let held = core.clone();
        let (done, finished) = std::sync::mpsc::channel();
        core.spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(held);
            done.send(()).unwrap();
        });
        drop(core);
        finished
            .recv_timeout(Duration::from_secs(5))
            .expect("the task outlives the core and ends cleanly");
    }
}
