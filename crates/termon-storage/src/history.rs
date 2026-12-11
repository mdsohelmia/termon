use sqlx::{FromRow, SqlitePool};
use termon_hosts::HostId;
use time::OffsetDateTime;

use crate::{error::Result, sql};

/// Commands kept per host; the least recently used go first.
pub const HISTORY_PER_HOST: i64 = 500;

/// A command run on a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRecord {
    pub host: HostId,
    pub command: String,
    pub uses: u32,
    pub last_used_at: OffsetDateTime,
}

/// Persistence for the terminal's command history.
#[derive(Clone, Debug)]
pub struct HistoryRepository {
    pool: SqlitePool,
}

#[derive(FromRow)]
struct Row {
    host_id: String,
    command: String,
    uses: i64,
    last_used_at: String,
}

impl HistoryRepository {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Counts one more use of `command` on `host`, then trims the host's
    /// history to [`HISTORY_PER_HOST`].
    pub async fn record(&self, host: HostId, command: &str) -> Result<()> {
        let host = host.as_uuid().to_string();
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO command_history (host_id, command, uses, last_used_at) \
             VALUES (?, ?, 1, ?) \
             ON CONFLICT (host_id, command) DO UPDATE SET \
             uses = uses + 1, last_used_at = excluded.last_used_at",
        )
        .bind(&host)
        .bind(command)
        .bind(sql::format_time(sql::now())?)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            // Timestamps are whole seconds, so ties are common: the command
            // just run always stays.
            "DELETE FROM command_history WHERE host_id = ?1 AND command <> ?3 AND command NOT IN \
             (SELECT command FROM command_history WHERE host_id = ?1 \
              ORDER BY command = ?3 DESC, last_used_at DESC, uses DESC, rowid DESC LIMIT ?2)",
        )
        .bind(&host)
        .bind(HISTORY_PER_HOST)
        .bind(command)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The most recently used commands across all hosts.
    pub async fn recent(&self, limit: u32) -> Result<Vec<HistoryRecord>> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT host_id, command, uses, last_used_at FROM command_history \
             ORDER BY last_used_at DESC LIMIT ?",
        )
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(HistoryRecord {
                    host: HostId::from_uuid(sql::parse_uuid(&row.host_id)?),
                    command: row.command,
                    uses: u32::try_from(row.uses).unwrap_or(u32::MAX),
                    last_used_at: sql::parse_time(&row.last_used_at)?,
                })
            })
            .collect()
    }

    /// Forgets every saved command. Returns how many were removed.
    pub async fn clear(&self) -> Result<u64> {
        let result = sqlx::query("DELETE FROM command_history")
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }
}
