use sqlx::{FromRow, SqlitePool};
use termon_keys::{KeyId, SshKey};

use crate::{
    error::{Result, StorageError},
    sql,
};

/// Public metadata of a key about to be saved. The private key goes to the
/// credential store, never through this type.
#[derive(Debug, Clone)]
pub struct NewKey {
    pub id: KeyId,
    pub name: String,
    pub algorithm: String,
    pub fingerprint: String,
    pub public_key: String,
    pub encrypted: bool,
    pub passphrase_saved: bool,
}

/// Persistence for saved SSH keys (public metadata only).
#[derive(Clone, Debug)]
pub struct KeyRepository {
    pool: SqlitePool,
}

#[derive(FromRow)]
struct KeyRow {
    id: String,
    name: String,
    algorithm: String,
    fingerprint: String,
    public_key: String,
    encrypted: bool,
    passphrase_saved: bool,
    created_at: String,
}

impl KeyRow {
    fn into_key(self) -> Result<SshKey> {
        Ok(SshKey {
            id: KeyId::from_uuid(sql::parse_uuid(&self.id)?),
            created_at: sql::parse_time(&self.created_at)?,
            name: self.name,
            algorithm: self.algorithm,
            fingerprint: self.fingerprint,
            public_key: self.public_key,
            encrypted: self.encrypted,
            passphrase_saved: self.passphrase_saved,
        })
    }
}

/// Column list shared by key queries; a macro so queries stay `&'static str` literals.
macro_rules! select_keys {
    () => {
        "SELECT id, name, algorithm, fingerprint, public_key, encrypted, passphrase_saved, \
         created_at FROM ssh_keys"
    };
}

impl KeyRepository {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// All keys, by name.
    pub async fn list_keys(&self) -> Result<Vec<SshKey>> {
        let rows: Vec<KeyRow> =
            sqlx::query_as(concat!(select_keys!(), " ORDER BY name COLLATE NOCASE"))
                .fetch_all(&self.pool)
                .await?;
        rows.into_iter().map(KeyRow::into_key).collect()
    }

    pub async fn get_key(&self, id: KeyId) -> Result<SshKey> {
        let row: Option<KeyRow> = sqlx::query_as(concat!(select_keys!(), " WHERE id = ?"))
            .bind(id.to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.ok_or(StorageError::NotFound("key"))?.into_key()
    }

    /// The saved key with this fingerprint, if any.
    pub async fn find_by_fingerprint(&self, fingerprint: &str) -> Result<Option<SshKey>> {
        let row: Option<KeyRow> = sqlx::query_as(concat!(select_keys!(), " WHERE fingerprint = ?"))
            .bind(fingerprint)
            .fetch_optional(&self.pool)
            .await?;
        row.map(KeyRow::into_key).transpose()
    }

    /// Saves key metadata. Fails with [`StorageError::DuplicateKey`] if the
    /// same key (by fingerprint) is already saved.
    pub async fn create_key(&self, key: &NewKey) -> Result<SshKey> {
        // The unique index on the fingerprint decides, so two at once can't
        // both win.
        let inserted = sqlx::query(
            "INSERT INTO ssh_keys (id, name, algorithm, fingerprint, public_key, encrypted, \
             passphrase_saved, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(key.id.to_string())
        .bind(&key.name)
        .bind(&key.algorithm)
        .bind(&key.fingerprint)
        .bind(&key.public_key)
        .bind(key.encrypted)
        .bind(key.passphrase_saved)
        .bind(sql::format_time(sql::now())?)
        .execute(&self.pool)
        .await;
        if let Err(error) = inserted {
            if sql::is_unique_violation(&error)
                && let Some(existing) = self.find_by_fingerprint(&key.fingerprint).await?
            {
                return Err(StorageError::DuplicateKey(existing.name));
            }
            return Err(error.into());
        }
        self.get_key(key.id).await
    }

    pub async fn rename_key(&self, id: KeyId, name: &str) -> Result<SshKey> {
        let result = sqlx::query("UPDATE ssh_keys SET name = ? WHERE id = ?")
            .bind(name)
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        sql::affected(result, "key")?;
        self.get_key(id).await
    }

    /// Deletes a key. Hosts that used it keep their settings but lose the
    /// reference (`ON DELETE SET NULL`).
    pub async fn delete_key(&self, id: KeyId) -> Result<()> {
        let result = sqlx::query("DELETE FROM ssh_keys WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        sql::affected(result, "key")
    }
}
