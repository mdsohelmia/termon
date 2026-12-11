use std::collections::HashMap;

use sqlx::{FromRow, Sqlite, SqlitePool, Transaction};
use termon_hosts::{GroupId, HostId};
use termon_snippets::{Snippet, SnippetId, ValidatedSnippet};

use crate::{
    error::{Result, StorageError},
    sql,
};

/// Persistence for saved commands.
#[derive(Clone, Debug)]
pub struct SnippetRepository {
    pool: SqlitePool,
}

#[derive(FromRow)]
struct SnippetRow {
    id: String,
    name: String,
    body: String,
    run_immediately: bool,
    created_at: String,
    updated_at: String,
}

/// `(snippet id, value)` rows grouped by snippet.
fn grouped(rows: Vec<(String, String)>) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for (id, value) in rows {
        map.entry(id).or_default().push(value);
    }
    map
}

impl SnippetRepository {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Every snippet. Unsorted; presentation sorts.
    pub async fn list(&self) -> Result<Vec<Snippet>> {
        let rows: Vec<SnippetRow> = sqlx::query_as(
            "SELECT id, name, body, run_immediately, created_at, updated_at FROM snippets",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut tags = grouped(
            sqlx::query_as(
                "SELECT snippet_id, name FROM snippet_tags ORDER BY snippet_id, position",
            )
            .fetch_all(&self.pool)
            .await?,
        );
        let mut hosts = grouped(
            sqlx::query_as("SELECT snippet_id, host_id FROM snippet_hosts")
                .fetch_all(&self.pool)
                .await?,
        );
        let mut groups = grouped(
            sqlx::query_as("SELECT snippet_id, group_id FROM snippet_groups")
                .fetch_all(&self.pool)
                .await?,
        );
        rows.into_iter()
            .map(|row| {
                let ids = |list: Option<Vec<String>>| -> Result<Vec<uuid::Uuid>> {
                    list.unwrap_or_default()
                        .iter()
                        .map(|id| sql::parse_uuid(id))
                        .collect()
                };
                let mut host_ids: Vec<HostId> = ids(hosts.remove(&row.id))?
                    .into_iter()
                    .map(HostId::from_uuid)
                    .collect();
                host_ids.sort();
                let mut group_ids: Vec<GroupId> = ids(groups.remove(&row.id))?
                    .into_iter()
                    .map(GroupId::from_uuid)
                    .collect();
                group_ids.sort();
                Ok(Snippet {
                    id: SnippetId::from_uuid(sql::parse_uuid(&row.id)?),
                    tags: tags.remove(&row.id).unwrap_or_default(),
                    hosts: host_ids,
                    groups: group_ids,
                    created_at: sql::parse_time(&row.created_at)?,
                    updated_at: sql::parse_time(&row.updated_at)?,
                    name: row.name,
                    body: row.body,
                    run_immediately: row.run_immediately,
                })
            })
            .collect()
    }

    pub async fn create(&self, input: &ValidatedSnippet) -> Result<SnippetId> {
        let id = SnippetId::new();
        let now = sql::format_time(sql::now())?;
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO snippets (id, name, body, run_immediately, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(&input.name)
        .bind(&input.body)
        .bind(input.run_immediately)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        write_links(&mut tx, id, input).await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn update(&self, id: SnippetId, input: &ValidatedSnippet) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let changed = sqlx::query(
            "UPDATE snippets SET name = ?, body = ?, run_immediately = ?, updated_at = ? \
             WHERE id = ?",
        )
        .bind(&input.name)
        .bind(&input.body)
        .bind(input.run_immediately)
        .bind(sql::format_time(sql::now())?)
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            return Err(StorageError::NotFound("snippet"));
        }
        for query in [
            "DELETE FROM snippet_tags WHERE snippet_id = ?",
            "DELETE FROM snippet_hosts WHERE snippet_id = ?",
            "DELETE FROM snippet_groups WHERE snippet_id = ?",
        ] {
            sqlx::query(query)
                .bind(id.to_string())
                .execute(&mut *tx)
                .await?;
        }
        write_links(&mut tx, id, input).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete(&self, id: SnippetId) -> Result<()> {
        let deleted = sqlx::query("DELETE FROM snippets WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.pool)
            .await?
            .rows_affected();
        if deleted == 0 {
            return Err(StorageError::NotFound("snippet"));
        }
        Ok(())
    }
}

pub(crate) async fn write_links(
    tx: &mut Transaction<'_, Sqlite>,
    id: SnippetId,
    input: &ValidatedSnippet,
) -> Result<()> {
    let id = id.to_string();
    for (position, tag) in input.tags.iter().enumerate() {
        sqlx::query("INSERT INTO snippet_tags (snippet_id, position, name) VALUES (?, ?, ?)")
            .bind(&id)
            .bind(position as i64)
            .bind(tag)
            .execute(&mut **tx)
            .await?;
    }
    for host in &input.hosts {
        sqlx::query("INSERT INTO snippet_hosts (snippet_id, host_id) VALUES (?, ?)")
            .bind(&id)
            .bind(host.to_string())
            .execute(&mut **tx)
            .await?;
    }
    for group in &input.groups {
        sqlx::query("INSERT INTO snippet_groups (snippet_id, group_id) VALUES (?, ?)")
            .bind(&id)
            .bind(group.to_string())
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}
