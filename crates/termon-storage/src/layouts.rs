use sqlx::SqlitePool;

use crate::{error::Result, sql};

/// Stores the window layout document (JSON, checked by `termon-core`).
#[derive(Clone, Debug)]
pub struct LayoutRepository {
    pool: SqlitePool,
}

impl LayoutRepository {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// The saved layout, if any.
    pub async fn load(&self) -> Result<Option<String>> {
        Ok(
            sqlx::query_scalar("SELECT layout FROM workspace_layouts WHERE id = 1")
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Replaces the saved layout.
    pub async fn save(&self, layout: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO workspace_layouts (id, layout, updated_at) VALUES (1, ?, ?) \
             ON CONFLICT (id) DO UPDATE SET layout = excluded.layout, updated_at = excluded.updated_at",
        )
        .bind(layout)
        .bind(sql::format_time(sql::now())?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
