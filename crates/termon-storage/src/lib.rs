//! SQLite persistence for Termon.
//!
//! All SQL lives in this crate behind repository types; no other crate builds
//! queries. The database runs in WAL mode with foreign keys enforced, and its
//! files are restricted to the current user.

mod database;
mod error;
mod fleet;
mod history;
mod hosts;
mod keys;
mod known_hosts;
mod layouts;
mod settings;
mod snippets;
mod sql;
mod sync;

pub use database::Database;
pub use error::StorageError;
pub use fleet::{
    AUDIT_TEXT, AuditKind, AuditOutcome, AuditRow, FleetRepository, Job, JobId, JobKind, JobStatus,
    NewAudit, NewJob,
};
pub use history::{HISTORY_PER_HOST, HistoryRecord, HistoryRepository};
pub use hosts::HostRepository;
pub use keys::{KeyRepository, NewKey};
pub use known_hosts::{KnownHost, KnownHostRepository};
pub use layouts::LayoutRepository;
pub use settings::SettingsRepository;
pub use snippets::SnippetRepository;
pub use sync::{
    DeletedRecord, RecordKind, StoredGroup, SyncApply, SyncRepository, SyncState, SyncedHost,
    SyncedSnippet,
};
