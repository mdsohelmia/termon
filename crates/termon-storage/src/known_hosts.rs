use sqlx::{Executor, FromRow, Sqlite, SqlitePool};
use termon_keys::normalize_host;
use time::OffsetDateTime;

use crate::{
    error::{Result, StorageError},
    sql,
};

/// A host key the user trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownHost {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub public_key: String,
    pub fingerprint: String,
    pub added_at: OffsetDateTime,
}

/// Persistence for trusted host keys. Hosts are matched case-insensitively.
#[derive(Clone, Debug)]
pub struct KnownHostRepository {
    pool: SqlitePool,
}

#[derive(FromRow)]
struct Row {
    host: String,
    port: i64,
    algorithm: String,
    public_key: String,
    fingerprint: String,
    added_at: String,
}

impl Row {
    fn into_known(self) -> Result<KnownHost> {
        Ok(KnownHost {
            port: u16::try_from(self.port)
                .map_err(|_| StorageError::Corrupt(format!("port {}", self.port)))?,
            added_at: sql::parse_time(&self.added_at)?,
            host: self.host,
            algorithm: self.algorithm,
            public_key: self.public_key,
            fingerprint: self.fingerprint,
        })
    }
}

macro_rules! select_known {
    () => {
        "SELECT host, port, algorithm, public_key, fingerprint, added_at FROM known_hosts"
    };
}

/// Saves `key` unless a key is already saved for its host and port.
/// Returns whether it was saved.
pub(crate) async fn insert_if_absent<'e>(
    executor: impl Executor<'e, Database = Sqlite>,
    key: &KnownHost,
) -> Result<bool> {
    let result = sqlx::query(
        "INSERT INTO known_hosts (host, port, algorithm, public_key, fingerprint, added_at) \
         VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (host, port) DO NOTHING",
    )
    .bind(normalize_host(&key.host))
    .bind(i64::from(key.port))
    .bind(&key.algorithm)
    .bind(&key.public_key)
    .bind(&key.fingerprint)
    .bind(sql::format_time(key.added_at)?)
    .execute(executor)
    .await?;
    Ok(result.rows_affected() > 0)
}

impl KnownHostRepository {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn list(&self) -> Result<Vec<KnownHost>> {
        let rows: Vec<Row> = sqlx::query_as(concat!(select_known!(), " ORDER BY host, port"))
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(Row::into_known).collect()
    }

    pub async fn get(&self, host: &str, port: u16) -> Result<Option<KnownHost>> {
        let row: Option<Row> =
            sqlx::query_as(concat!(select_known!(), " WHERE host = ? AND port = ?"))
                .bind(normalize_host(host))
                .bind(i64::from(port))
                .fetch_optional(&self.pool)
                .await?;
        row.map(Row::into_known).transpose()
    }

    /// Trusts a key for a host that has none. Fails with
    /// [`StorageError::HostKeyExists`] rather than replacing a saved key: a
    /// changed key must be removed explicitly first.
    pub async fn trust(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        public_key: &str,
        fingerprint: &str,
    ) -> Result<KnownHost> {
        let key = KnownHost {
            host: host.to_owned(),
            port,
            algorithm: algorithm.to_owned(),
            public_key: public_key.to_owned(),
            fingerprint: fingerprint.to_owned(),
            added_at: sql::now(),
        };
        let added = insert_if_absent(&self.pool, &key).await?;
        let saved = self
            .get(host, port)
            .await?
            .ok_or(StorageError::NotFound("known host"))?;
        if !added && saved.fingerprint != fingerprint {
            return Err(StorageError::HostKeyExists);
        }
        Ok(saved)
    }

    /// Forgets the key saved for a host. Returns whether one was saved.
    pub async fn remove(&self, host: &str, port: u16) -> Result<bool> {
        let result = sqlx::query("DELETE FROM known_hosts WHERE host = ? AND port = ?")
            .bind(normalize_host(host))
            .bind(i64::from(port))
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }
}
