use sqlx::SqlitePool;
use termon_settings::Settings;

use crate::{
    error::{Result, StorageError},
    sql,
};

/// The `settings` row holding the settings document. Never change it.
const SETTINGS_KEY: &str = "app";

/// Loads and saves the application [`Settings`] document.
#[derive(Clone, Debug)]
pub struct SettingsRepository {
    pool: SqlitePool,
}

impl SettingsRepository {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Returns stored settings, or defaults if none were saved yet.
    ///
    /// A document that no longer parses is logged and replaced by defaults
    /// rather than preventing the application from starting.
    pub async fn load(&self) -> Result<Settings> {
        let value: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
            .bind(SETTINGS_KEY)
            .fetch_optional(&self.pool)
            .await?;
        Ok(match value {
            None => Settings::default(),
            Some(json) => Settings::from_json(&json).unwrap_or_else(|error| {
                tracing::warn!(%error, "stored settings are unreadable; using defaults");
                Settings::default()
            }),
        })
    }

    pub async fn save(&self, settings: &Settings) -> Result<()> {
        let json = settings
            .to_json()
            .map_err(|error| StorageError::InvalidValue {
                what: "settings",
                detail: error.to_string(),
            })?;
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(SETTINGS_KEY)
        .bind(json)
        .bind(sql::format_time(sql::now())?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
