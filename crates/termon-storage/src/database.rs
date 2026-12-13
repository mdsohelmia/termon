use std::{path::Path, str::FromStr as _, time::Duration};

use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use termon_platform::{restrict_to_owner, sqlite_companions};

use crate::{
    FleetRepository, HistoryRepository, HostRepository, KeyRepository, KnownHostRepository,
    LayoutRepository, SettingsRepository, SnippetRepository, error::Result,
};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

/// An open, migrated Termon database.
///
/// Cloning is cheap; clones share the connection pool.
#[derive(Clone, Debug)]
pub struct Database {
    pool: SqlitePool,
}

impl Database {
    /// Opens (creating if needed) and migrates the database at `path`.
    ///
    /// Must be called within a Tokio runtime.
    pub async fn open(path: &Path) -> Result<Self> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await?;
        MIGRATOR.run(&pool).await?;

        // SQLite creates files with the process umask; keep them private.
        for file in sqlite_companions(path) {
            restrict_to_owner(&file, false)?;
        }
        tracing::info!(path = %path.display(), "database opened");
        Ok(Self { pool })
    }

    /// Opens a private in-memory database, for tests.
    pub async fn open_in_memory() -> Result<Self> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")?.foreign_keys(true);
        // Every in-memory connection is a separate database, so use exactly one.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        MIGRATOR.run(&pool).await?;
        Ok(Self { pool })
    }

    pub fn hosts(&self) -> HostRepository {
        HostRepository::new(self.pool.clone())
    }

    pub fn keys(&self) -> KeyRepository {
        KeyRepository::new(self.pool.clone())
    }

    pub fn history(&self) -> HistoryRepository {
        HistoryRepository::new(self.pool.clone())
    }

    pub fn known_hosts(&self) -> KnownHostRepository {
        KnownHostRepository::new(self.pool.clone())
    }

    pub fn layouts(&self) -> LayoutRepository {
        LayoutRepository::new(self.pool.clone())
    }

    pub fn snippets(&self) -> SnippetRepository {
        SnippetRepository::new(self.pool.clone())
    }

    pub fn sync(&self) -> crate::SyncRepository {
        crate::SyncRepository::new(self.pool.clone())
    }

    pub fn fleet(&self) -> FleetRepository {
        FleetRepository::new(self.pool.clone())
    }

    pub fn settings(&self) -> SettingsRepository {
        SettingsRepository::new(self.pool.clone())
    }

    /// Closes all connections, checkpointing the WAL.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}
