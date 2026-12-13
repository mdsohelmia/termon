//! What sync needs from the database: deletions remembered by triggers, this
//! device's sync settings, and applying a merge in one transaction.
//!
//! Records arriving here were validated by the caller. Applying keeps
//! device-local fields as they are (whether a password is saved, when the
//! host was last connected) and copies the record's own timestamps, so the
//! next export matches what was merged and nothing bounces back.

use sqlx::{Sqlite, SqlitePool, Transaction};
use termon_hosts::{GroupId, HostId, ValidatedHost};
use termon_snippets::{SnippetId, ValidatedSnippet};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{KnownHost, error::Result, hosts, known_hosts, snippets, sql};

/// This device's sync settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncState {
    /// The folder the user picked (the vault is inside it).
    pub folder: String,
    pub device_id: Uuid,
    pub device_name: String,
    /// The vault key this device holds.
    pub key_id: Uuid,
    pub last_synced_at: Option<OffsetDateTime>,
}

/// What kind of record a deletion is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RecordKind {
    Host,
    Group,
    Snippet,
}

impl RecordKind {
    /// Stored key (`sync_tombstones.kind`). Never change an existing value.
    pub fn as_key(self) -> &'static str {
        match self {
            RecordKind::Host => "host",
            RecordKind::Group => "group",
            RecordKind::Snippet => "snippet",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "host" => Some(RecordKind::Host),
            "group" => Some(RecordKind::Group),
            "snippet" => Some(RecordKind::Snippet),
            _ => None,
        }
    }

    fn delete_query(self) -> &'static str {
        match self {
            RecordKind::Host => "DELETE FROM hosts WHERE id = ?",
            RecordKind::Group => "DELETE FROM host_groups WHERE id = ?",
            RecordKind::Snippet => "DELETE FROM snippets WHERE id = ?",
        }
    }
}

/// A deleted record, remembered for other devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedRecord {
    pub kind: RecordKind,
    pub id: Uuid,
    pub deleted_at: OffsetDateTime,
}

/// A group with its timestamps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredGroup {
    pub id: GroupId,
    pub name: String,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct SyncedHost {
    pub id: HostId,
    pub host: ValidatedHost,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct SyncedSnippet {
    pub id: SnippetId,
    pub snippet: ValidatedSnippet,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// One merge's changes, applied together or not at all.
#[derive(Debug, Clone, Default)]
pub struct SyncApply {
    /// `(from, into)`: two devices made a group of the same name; the hosts
    /// and snippets of `from` move to `into`, and `from` is deleted.
    pub group_merges: Vec<(GroupId, GroupId)>,
    pub deletions: Vec<DeletedRecord>,
    pub groups: Vec<StoredGroup>,
    pub hosts: Vec<SyncedHost>,
    pub snippets: Vec<SyncedSnippet>,
    /// Added only where no key is saved for that host and port.
    pub known_hosts: Vec<KnownHost>,
}

#[derive(Clone, Debug)]
pub struct SyncRepository {
    pool: SqlitePool,
}

impl SyncRepository {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn state(&self) -> Result<Option<SyncState>> {
        let row: Option<(String, String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT folder, device_id, device_name, key_id, last_synced_at FROM sync_state \
             WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        row.map(|(folder, device_id, device_name, key_id, last)| {
            Ok(SyncState {
                folder,
                device_id: sql::parse_uuid(&device_id)?,
                device_name,
                key_id: sql::parse_uuid(&key_id)?,
                last_synced_at: last.as_deref().map(sql::parse_time).transpose()?,
            })
        })
        .transpose()
    }

    pub async fn save_state(&self, state: &SyncState) -> Result<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO sync_state \
             (id, folder, device_id, device_name, key_id, last_synced_at) \
             VALUES (1, ?, ?, ?, ?, ?)",
        )
        .bind(&state.folder)
        .bind(state.device_id.to_string())
        .bind(&state.device_name)
        .bind(state.key_id.to_string())
        .bind(state.last_synced_at.map(sql::format_time).transpose()?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Turns sync off on this device. Tombstones stay, in case it's turned
    /// on again.
    pub async fn clear_state(&self) -> Result<()> {
        sqlx::query("DELETE FROM sync_state")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn groups(&self) -> Result<Vec<StoredGroup>> {
        let rows: Vec<(String, String, String, String)> =
            sqlx::query_as("SELECT id, name, created_at, updated_at FROM host_groups")
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter()
            .map(|(id, name, created, updated)| {
                Ok(StoredGroup {
                    id: GroupId::from_uuid(sql::parse_uuid(&id)?),
                    name,
                    created_at: sql::parse_time(&created)?,
                    updated_at: sql::parse_time(&updated)?,
                })
            })
            .collect()
    }

    pub async fn deletions(&self) -> Result<Vec<DeletedRecord>> {
        let rows: Vec<(String, String, String)> =
            sqlx::query_as("SELECT kind, id, deleted_at FROM sync_tombstones")
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter()
            .filter_map(|(kind, id, at)| {
                let Some(kind) = RecordKind::from_key(&kind) else {
                    tracing::warn!(kind, "skipping a deletion of an unknown kind");
                    return None;
                };
                Some((kind, id, at))
            })
            .map(|(kind, id, at)| {
                Ok(DeletedRecord {
                    kind,
                    id: sql::parse_uuid(&id)?,
                    deleted_at: sql::parse_time(&at)?,
                })
            })
            .collect()
    }

    /// Applies a merge in one transaction.
    pub async fn apply(&self, changes: &SyncApply) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        // Moving hosts into a group inserted later in this transaction.
        sqlx::query("PRAGMA defer_foreign_keys = ON")
            .execute(&mut *tx)
            .await?;
        for (from, into) in &changes.group_merges {
            let (from, into) = (from.to_string(), into.to_string());
            sqlx::query("UPDATE hosts SET group_id = ? WHERE group_id = ?")
                .bind(&into)
                .bind(&from)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT OR IGNORE INTO snippet_groups (snippet_id, group_id) \
                 SELECT snippet_id, ? FROM snippet_groups WHERE group_id = ?",
            )
            .bind(&into)
            .bind(&from)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM snippet_groups WHERE group_id = ?")
                .bind(&from)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM host_groups WHERE id = ?")
                .bind(&from)
                .execute(&mut *tx)
                .await?;
        }
        for deletion in &changes.deletions {
            sqlx::query(deletion.kind.delete_query())
                .bind(deletion.id.to_string())
                .execute(&mut *tx)
                .await?;
            // Keep the original time, not the trigger's "now".
            sqlx::query(
                "INSERT OR REPLACE INTO sync_tombstones (kind, id, deleted_at) VALUES (?, ?, ?)",
            )
            .bind(deletion.kind.as_key())
            .bind(deletion.id.to_string())
            .bind(sql::format_time(deletion.deleted_at)?)
            .execute(&mut *tx)
            .await?;
        }
        for group in &changes.groups {
            sqlx::query(
                "INSERT INTO host_groups (id, name, created_at, updated_at) VALUES (?, ?, ?, ?) \
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name, \
                 updated_at = excluded.updated_at",
            )
            .bind(group.id.to_string())
            .bind(&group.name)
            .bind(sql::format_time(group.created_at)?)
            .bind(sql::format_time(group.updated_at)?)
            .execute(&mut *tx)
            .await?;
        }
        for synced in &changes.hosts {
            upsert_host(&mut tx, synced).await?;
        }
        hosts::delete_orphan_tags(&mut tx).await?;
        for synced in &changes.snippets {
            upsert_snippet(&mut tx, synced).await?;
        }
        for key in &changes.known_hosts {
            known_hosts::insert_if_absent(&mut *tx, key).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

async fn upsert_host(tx: &mut Transaction<'_, Sqlite>, synced: &SyncedHost) -> Result<()> {
    let query = sqlx::query(
        "INSERT INTO hosts (id, name, hostname, port, username, auth_method, key_id, os, \
         group_id, notes, favorite, connect_timeout_secs, keepalive_interval_secs, \
         forward_agent, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (id) DO UPDATE SET name = excluded.name, hostname = excluded.hostname, \
         port = excluded.port, username = excluded.username, \
         auth_method = excluded.auth_method, key_id = excluded.key_id, os = excluded.os, \
         group_id = excluded.group_id, notes = excluded.notes, favorite = excluded.favorite, \
         connect_timeout_secs = excluded.connect_timeout_secs, \
         keepalive_interval_secs = excluded.keepalive_interval_secs, \
         forward_agent = excluded.forward_agent, updated_at = excluded.updated_at",
    )
    .bind(synced.id.to_string());
    hosts::bind_host(query, &synced.host)
        .bind(sql::format_time(synced.created_at)?)
        .bind(sql::format_time(synced.updated_at)?)
        .execute(&mut **tx)
        .await?;
    hosts::replace_tags(tx, synced.id, synced.host.tags()).await
}

async fn upsert_snippet(tx: &mut Transaction<'_, Sqlite>, synced: &SyncedSnippet) -> Result<()> {
    let input = &synced.snippet;
    sqlx::query(
        "INSERT INTO snippets (id, name, body, run_immediately, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT (id) DO UPDATE SET name = excluded.name, body = excluded.body, \
         run_immediately = excluded.run_immediately, updated_at = excluded.updated_at",
    )
    .bind(synced.id.to_string())
    .bind(&input.name)
    .bind(&input.body)
    .bind(input.run_immediately)
    .bind(sql::format_time(synced.created_at)?)
    .bind(sql::format_time(synced.updated_at)?)
    .execute(&mut **tx)
    .await?;
    snippets::replace_links(tx, synced.id, input).await
}
