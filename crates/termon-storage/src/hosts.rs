use std::collections::HashMap;

use sqlx::{FromRow, Sqlite, SqlitePool, Transaction};
use termon_hosts::{
    AuthMethod, ConnectionSettings, GroupId, Host, HostGroup, HostId, HostOs, KeyId, ValidatedHost,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    error::{Result, StorageError},
    sql,
};

/// Persistence for hosts, host groups and tags.
#[derive(Clone, Debug)]
pub struct HostRepository {
    pool: SqlitePool,
}

#[derive(FromRow)]
struct HostRow {
    id: String,
    name: String,
    hostname: String,
    port: i64,
    username: String,
    auth_method: String,
    key_id: Option<String>,
    password_saved: bool,
    os: String,
    group_id: Option<String>,
    notes: String,
    favorite: bool,
    connect_timeout_secs: i64,
    keepalive_interval_secs: i64,
    forward_agent: bool,
    created_at: String,
    updated_at: String,
    last_connected_at: Option<String>,
}

impl HostRow {
    fn into_host(self, tags: Vec<String>) -> Result<Host> {
        let corrupt = |what: &str| StorageError::Corrupt(format!("host {}: {what}", self.id));
        Ok(Host {
            id: HostId::from_uuid(sql::parse_uuid(&self.id)?),
            port: u16::try_from(self.port).map_err(|_| corrupt("port"))?,
            auth_method: AuthMethod::from_key(&self.auth_method)
                .ok_or_else(|| corrupt("auth method"))?,
            key_id: self
                .key_id
                .as_deref()
                .map(sql::parse_uuid)
                .transpose()?
                .map(KeyId::from_uuid),
            password_saved: self.password_saved,
            os: HostOs::from_key(&self.os),
            group_id: self
                .group_id
                .as_deref()
                .map(sql::parse_uuid)
                .transpose()?
                .map(GroupId::from_uuid),
            connection: ConnectionSettings {
                connect_timeout_secs: u16::try_from(self.connect_timeout_secs)
                    .map_err(|_| corrupt("connect timeout"))?,
                keepalive_interval_secs: u16::try_from(self.keepalive_interval_secs)
                    .map_err(|_| corrupt("keepalive interval"))?,
                forward_agent: self.forward_agent,
            },
            created_at: sql::parse_time(&self.created_at)?,
            updated_at: sql::parse_time(&self.updated_at)?,
            last_connected_at: self
                .last_connected_at
                .as_deref()
                .map(sql::parse_time)
                .transpose()?,
            name: self.name,
            hostname: self.hostname,
            username: self.username,
            notes: self.notes,
            favorite: self.favorite,
            tags,
        })
    }
}

/// Column list shared by host queries; a macro so queries stay `&'static str` literals.
macro_rules! select_hosts {
    () => {
        "SELECT id, name, hostname, port, username, auth_method, key_id, password_saved, os, \
         group_id, notes, favorite, connect_timeout_secs, keepalive_interval_secs, forward_agent, created_at, updated_at, \
         last_connected_at FROM hosts"
    };
}

impl HostRepository {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// All hosts, with tags in their saved order. Unsorted; presentation sorts.
    pub async fn list_hosts(&self) -> Result<Vec<Host>> {
        let rows: Vec<HostRow> = sqlx::query_as(select_hosts!())
            .fetch_all(&self.pool)
            .await?;
        let tag_rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT host_tags.host_id, tags.name FROM host_tags
             JOIN tags ON tags.id = host_tags.tag_id
             ORDER BY host_tags.host_id, host_tags.position",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut tags: HashMap<String, Vec<String>> = HashMap::new();
        for (host_id, tag) in tag_rows {
            tags.entry(host_id).or_default().push(tag);
        }
        rows.into_iter()
            .map(|row| {
                let host_tags = tags.remove(&row.id).unwrap_or_default();
                row.into_host(host_tags)
            })
            .collect()
    }

    pub async fn get_host(&self, id: HostId) -> Result<Host> {
        let mut tx = self.pool.begin().await?;
        let host = fetch_host(&mut tx, id).await?;
        tx.commit().await?;
        Ok(host)
    }

    pub async fn create_host(&self, input: &ValidatedHost) -> Result<Host> {
        let id = HostId::new();
        let now = sql::format_time(sql::now())?;
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO hosts (id, name, hostname, port, username, auth_method, key_id, os, \
             group_id, notes, favorite, connect_timeout_secs, keepalive_interval_secs, \
             forward_agent, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(&input.name)
        .bind(&input.hostname)
        .bind(i64::from(input.port))
        .bind(&input.username)
        .bind(input.auth_method.as_key())
        .bind(input.key_id.map(|id| id.to_string()))
        .bind(input.os.as_key())
        .bind(input.group_id.map(|id| id.to_string()))
        .bind(&input.notes)
        .bind(input.favorite)
        .bind(i64::from(input.connection.connect_timeout_secs))
        .bind(i64::from(input.connection.keepalive_interval_secs))
        .bind(input.connection.forward_agent)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        replace_tags(&mut tx, id, &input.tags).await?;
        let host = fetch_host(&mut tx, id).await?;
        tx.commit().await?;
        Ok(host)
    }

    pub async fn update_host(&self, id: HostId, input: &ValidatedHost) -> Result<Host> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            "UPDATE hosts SET name = ?, hostname = ?, port = ?, username = ?, auth_method = ?, \
             key_id = ?, os = ?, group_id = ?, notes = ?, favorite = ?, connect_timeout_secs = ?, \
             keepalive_interval_secs = ?, forward_agent = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&input.name)
        .bind(&input.hostname)
        .bind(i64::from(input.port))
        .bind(&input.username)
        .bind(input.auth_method.as_key())
        .bind(input.key_id.map(|id| id.to_string()))
        .bind(input.os.as_key())
        .bind(input.group_id.map(|id| id.to_string()))
        .bind(&input.notes)
        .bind(input.favorite)
        .bind(i64::from(input.connection.connect_timeout_secs))
        .bind(i64::from(input.connection.keepalive_interval_secs))
        .bind(input.connection.forward_agent)
        .bind(sql::format_time(sql::now())?)
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StorageError::NotFound("host"));
        }
        replace_tags(&mut tx, id, &input.tags).await?;
        delete_orphan_tags(&mut tx).await?;
        let host = fetch_host(&mut tx, id).await?;
        tx.commit().await?;
        Ok(host)
    }

    /// Copies a host (and its tags) under the name “<name> copy”.
    pub async fn duplicate_host(&self, id: HostId) -> Result<Host> {
        let source = self.get_host(id).await?;
        let mut name = format!("{} copy", source.name);
        if name.chars().count() > 128 {
            name = name.chars().take(128).collect();
        }
        let input = ValidatedHost {
            name,
            hostname: source.hostname,
            port: source.port,
            username: source.username,
            auth_method: source.auth_method,
            key_id: source.key_id,
            os: source.os,
            group_id: source.group_id,
            tags: source.tags,
            notes: source.notes,
            favorite: false,
            connection: source.connection,
        };
        self.create_host(&input).await
    }

    pub async fn set_favorite(&self, id: HostId, favorite: bool) -> Result<()> {
        let result = sqlx::query("UPDATE hosts SET favorite = ?, updated_at = ? WHERE id = ?")
            .bind(favorite)
            .bind(sql::format_time(sql::now())?)
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StorageError::NotFound("host"));
        }
        Ok(())
    }

    /// Records whether a password for this host is in the credential store.
    /// The password itself is never written here.
    /// Records the detected operating system.
    pub async fn set_os(&self, id: HostId, os: HostOs) -> Result<()> {
        let result = sqlx::query("UPDATE hosts SET os = ? WHERE id = ?")
            .bind(os.as_key())
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StorageError::NotFound("host"));
        }
        Ok(())
    }

    pub async fn set_password_saved(&self, id: HostId, saved: bool) -> Result<()> {
        let result = sqlx::query("UPDATE hosts SET password_saved = ? WHERE id = ?")
            .bind(saved)
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StorageError::NotFound("host"));
        }
        Ok(())
    }

    pub async fn delete_host(&self, id: HostId) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query("DELETE FROM hosts WHERE id = ?")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StorageError::NotFound("host"));
        }
        delete_orphan_tags(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn list_groups(&self) -> Result<Vec<HostGroup>> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT id, name FROM host_groups ORDER BY name COLLATE NOCASE")
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter()
            .map(|(id, name)| {
                Ok(HostGroup {
                    id: GroupId::from_uuid(sql::parse_uuid(&id)?),
                    name,
                })
            })
            .collect()
    }

    /// Creates a group. `name` must already be validated with
    /// [`HostGroup::validate_name`].
    pub async fn create_group(&self, name: &str) -> Result<HostGroup> {
        let exists: Option<String> =
            sqlx::query_scalar("SELECT id FROM host_groups WHERE name = ? COLLATE NOCASE")
                .bind(name)
                .fetch_optional(&self.pool)
                .await?;
        if exists.is_some() {
            return Err(StorageError::DuplicateGroup(name.to_string()));
        }
        let group = HostGroup {
            id: GroupId::new(),
            name: name.to_string(),
        };
        let now = sql::format_time(sql::now())?;
        sqlx::query(
            "INSERT INTO host_groups (id, name, created_at, updated_at) VALUES (?, ?, ?, ?)",
        )
        .bind(group.id.to_string())
        .bind(&group.name)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(group)
    }

    /// Deletes a group. Its hosts are kept and become ungrouped.
    pub async fn delete_group(&self, id: GroupId) -> Result<()> {
        let result = sqlx::query("DELETE FROM host_groups WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(StorageError::NotFound("group"));
        }
        Ok(())
    }

    /// Records a successful connection, for the Recent list.
    pub async fn mark_connected(&self, id: HostId, at: OffsetDateTime) -> Result<()> {
        sqlx::query("UPDATE hosts SET last_connected_at = ? WHERE id = ?")
            .bind(sql::format_time(at)?)
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

async fn fetch_host(tx: &mut Transaction<'_, Sqlite>, id: HostId) -> Result<Host> {
    let row: Option<HostRow> = sqlx::query_as(concat!(select_hosts!(), " WHERE id = ?"))
        .bind(id.to_string())
        .fetch_optional(&mut **tx)
        .await?;
    let row = row.ok_or(StorageError::NotFound("host"))?;
    let tags: Vec<String> = sqlx::query_scalar(
        "SELECT tags.name FROM host_tags JOIN tags ON tags.id = host_tags.tag_id
         WHERE host_tags.host_id = ? ORDER BY host_tags.position",
    )
    .bind(id.to_string())
    .fetch_all(&mut **tx)
    .await?;
    row.into_host(tags)
}

pub(crate) async fn replace_tags(
    tx: &mut Transaction<'_, Sqlite>,
    host: HostId,
    tags: &[String],
) -> Result<()> {
    sqlx::query("DELETE FROM host_tags WHERE host_id = ?")
        .bind(host.to_string())
        .execute(&mut **tx)
        .await?;
    for (position, tag) in tags.iter().enumerate() {
        sqlx::query("INSERT INTO tags (id, name) VALUES (?, ?) ON CONFLICT DO NOTHING")
            .bind(Uuid::now_v7().to_string())
            .bind(tag)
            .execute(&mut **tx)
            .await?;
        let tag_id: String =
            sqlx::query_scalar("SELECT id FROM tags WHERE name = ? COLLATE NOCASE")
                .bind(tag)
                .fetch_one(&mut **tx)
                .await?;
        sqlx::query("INSERT INTO host_tags (host_id, tag_id, position) VALUES (?, ?, ?)")
            .bind(host.to_string())
            .bind(tag_id)
            .bind(position as i64)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

pub(crate) async fn delete_orphan_tags(tx: &mut Transaction<'_, Sqlite>) -> Result<()> {
    sqlx::query("DELETE FROM tags WHERE id NOT IN (SELECT tag_id FROM host_tags)")
        .execute(&mut **tx)
        .await?;
    Ok(())
}
