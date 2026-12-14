//! Fleet agent jobs and their audit.
//!
//! A job is one fleet thread; its audit is every command Termon ran or
//! refused for the agent, per host. Local only, never synced.

use sqlx::{FromRow, SqlitePool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    error::{Result, StorageError},
    sql,
};

/// Longest command and output kept per audit row, in bytes.
pub const AUDIT_TEXT: usize = 4096;
const TITLE_CHARS: usize = 200;
const SCOPE_CHARS: usize = 500;
const HOST_NAME_CHARS: usize = 200;
const REPORT_BYTES: usize = 65536;

/// Identifies a fleet job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(pub Uuid);

impl std::fmt::Display for JobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// What started a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    /// The user's fleet thread.
    Chat,
    /// "Check all servers".
    Health,
}

/// Where a job is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Ended,
    /// Termon quit (or crashed) while the job was running.
    Interrupted,
}

/// What an audit row records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditKind {
    Run,
    Read,
    List,
    Plan,
    Step,
    Check,
    Verify,
    Rollback,
}

/// How an audited action ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditOutcome {
    Ok,
    Failed,
    Denied,
    Refused,
    Interrupted,
}

macro_rules! text_enum {
    ($ty:ident, $what:literal, { $($variant:ident => $text:literal),+ $(,)? }) => {
        impl $ty {
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }

            fn parse(text: &str) -> Result<Self> {
                match text {
                    $($text => Ok(Self::$variant),)+
                    other => Err(StorageError::Corrupt(format!(concat!($what, " {:?}"), other))),
                }
            }
        }
    };
}

text_enum!(JobKind, "fleet job kind", { Chat => "chat", Health => "health" });
text_enum!(JobStatus, "fleet job status", {
    Running => "running",
    Ended => "ended",
    Interrupted => "interrupted",
});
text_enum!(AuditKind, "fleet audit kind", {
    Run => "run",
    Read => "read",
    List => "list",
    Plan => "plan",
    Step => "step",
    Check => "check",
    Verify => "verify",
    Rollback => "rollback",
});
text_enum!(AuditOutcome, "fleet audit outcome", {
    Ok => "ok",
    Failed => "failed",
    Denied => "denied",
    Refused => "refused",
    Interrupted => "interrupted",
});

/// A job about to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewJob {
    pub title: String,
    pub scope: String,
    pub kind: JobKind,
}

/// A job as listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub id: JobId,
    pub title: String,
    pub scope: String,
    pub kind: JobKind,
    pub status: JobStatus,
    pub started_at: OffsetDateTime,
    pub ended_at: Option<OffsetDateTime>,
    pub has_report: bool,
    pub audit_count: u32,
    /// Only filled by [`FleetRepository::job`].
    pub report_md: Option<String>,
    /// Bypass permissions was turned on in the thread.
    pub bypass: bool,
}

/// An audit row about to be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAudit {
    pub host_id: Option<String>,
    pub host_name: Option<String>,
    pub kind: AuditKind,
    pub command: String,
    pub exit_status: Option<u32>,
    pub output_head: Option<String>,
    pub outcome: AuditOutcome,
}

/// A stored audit row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRow {
    pub at: OffsetDateTime,
    pub host_id: Option<String>,
    pub host_name: Option<String>,
    pub kind: AuditKind,
    pub command: String,
    pub exit_status: Option<u32>,
    pub output_head: Option<String>,
    pub outcome: AuditOutcome,
}

/// Persistence for fleet jobs and their audit.
#[derive(Clone, Debug)]
pub struct FleetRepository {
    pool: SqlitePool,
}

#[derive(FromRow)]
struct JobRow {
    id: String,
    title: String,
    scope: String,
    kind: String,
    status: String,
    started_at: String,
    ended_at: Option<String>,
    has_report: bool,
    audit_count: i64,
    report_md: Option<String>,
    bypass: bool,
}

impl JobRow {
    fn into_job(self) -> Result<Job> {
        Ok(Job {
            id: JobId(sql::parse_uuid(&self.id)?),
            title: self.title,
            scope: self.scope,
            kind: JobKind::parse(&self.kind)?,
            status: JobStatus::parse(&self.status)?,
            started_at: sql::parse_time(&self.started_at)?,
            ended_at: self.ended_at.as_deref().map(sql::parse_time).transpose()?,
            has_report: self.has_report,
            audit_count: u32::try_from(self.audit_count).unwrap_or(u32::MAX),
            report_md: self.report_md,
            bypass: self.bypass,
        })
    }
}

#[derive(FromRow)]
struct AuditDbRow {
    at: String,
    host_id: Option<String>,
    host_name: Option<String>,
    kind: String,
    command: String,
    exit_status: Option<i64>,
    output_head: Option<String>,
    outcome: String,
}

impl AuditDbRow {
    fn into_row(self) -> Result<AuditRow> {
        Ok(AuditRow {
            at: sql::parse_time(&self.at)?,
            host_id: self.host_id,
            host_name: self.host_name,
            kind: AuditKind::parse(&self.kind)?,
            command: self.command,
            exit_status: self
                .exit_status
                .map(|status| u32::try_from(status).unwrap_or(u32::MAX)),
            output_head: self.output_head,
            outcome: AuditOutcome::parse(&self.outcome)?,
        })
    }
}

/// The `SELECT` list of a job row, without `report_md`.
macro_rules! job_columns {
    () => {
        "j.id, j.title, j.scope, j.kind, j.status, j.started_at, j.ended_at, \
         j.report_md IS NOT NULL AS has_report, j.bypass <> 0 AS bypass, \
         (SELECT count(*) FROM fleet_audit a WHERE a.job_id = j.id) AS audit_count"
    };
}

impl FleetRepository {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    /// Starts a running job and returns its id.
    pub async fn start_job(&self, job: &NewJob) -> Result<JobId> {
        let id = JobId(Uuid::now_v7());
        sqlx::query(
            "INSERT INTO fleet_jobs (id, title, scope, kind, status, started_at) \
             VALUES (?, ?, ?, ?, 'running', ?)",
        )
        .bind(id.to_string())
        .bind(cut_chars(&job.title, TITLE_CHARS, "Fleet thread"))
        .bind(cut_chars(&job.scope, SCOPE_CHARS, "all"))
        .bind(job.kind.as_str())
        .bind(sql::format_time(sql::now())?)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    pub async fn set_title(&self, id: JobId, title: &str) -> Result<()> {
        let result = sqlx::query("UPDATE fleet_jobs SET title = ? WHERE id = ?")
            .bind(cut_chars(title, TITLE_CHARS, "Fleet thread"))
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        sql::affected(result, "fleet job")
    }

    /// Saves (or replaces) the job's Markdown report.
    pub async fn save_report(&self, id: JobId, report_md: &str) -> Result<()> {
        let result = sqlx::query("UPDATE fleet_jobs SET report_md = ? WHERE id = ?")
            .bind(cut_bytes(report_md, REPORT_BYTES))
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        sql::affected(result, "fleet job")
    }

    /// Marks the job as having had Bypass permissions on.
    pub async fn mark_bypass(&self, id: JobId) -> Result<()> {
        let result = sqlx::query("UPDATE fleet_jobs SET bypass = 1 WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        sql::affected(result, "fleet job")
    }

    /// Ends a running job. A job that already ended (or is gone) is left as is.
    pub async fn end_job(&self, id: JobId) -> Result<()> {
        sqlx::query(
            "UPDATE fleet_jobs SET status = 'ended', ended_at = ? \
             WHERE id = ? AND status = 'running'",
        )
        .bind(sql::format_time(sql::now())?)
        .bind(id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Ends a running job as [`end_job`](Self::end_job) does, unless it's
    /// empty (no audit and no report): then it's deleted, as it never did
    /// anything worth keeping.
    pub async fn finish_job(&self, id: JobId) -> Result<()> {
        let discarded = sqlx::query(
            "DELETE FROM fleet_jobs WHERE id = ? AND status = 'running' \
             AND report_md IS NULL \
             AND NOT EXISTS (SELECT 1 FROM fleet_audit a WHERE a.job_id = fleet_jobs.id)",
        )
        .bind(id.to_string())
        .execute(&self.pool)
        .await?;
        if discarded.rows_affected() == 0 {
            self.end_job(id).await?;
        }
        Ok(())
    }

    /// For use at startup, on the jobs left running when Termon last quit:
    /// deletes the empty ones (no audit and no report), as
    /// [`finish_job`](Self::finish_job) would have, and marks the rest
    /// interrupted. Returns how many were marked.
    pub async fn interrupt_running(&self) -> Result<u64> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "DELETE FROM fleet_jobs WHERE status = 'running' AND report_md IS NULL \
             AND NOT EXISTS (SELECT 1 FROM fleet_audit a WHERE a.job_id = fleet_jobs.id)",
        )
        .execute(&mut *tx)
        .await?;
        let result = sqlx::query(
            "UPDATE fleet_jobs SET status = 'interrupted', ended_at = ? WHERE status = 'running'",
        )
        .bind(sql::format_time(sql::now())?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected())
    }

    /// Appends an audit row; command and output are cut to [`AUDIT_TEXT`] bytes.
    pub async fn add_audit(&self, id: JobId, audit: &NewAudit) -> Result<()> {
        sqlx::query(
            "INSERT INTO fleet_audit \
             (job_id, at, host_id, host_name, kind, command, exit_status, output_head, outcome) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(sql::format_time(sql::now())?)
        .bind(audit.host_id.as_deref())
        .bind(
            audit
                .host_name
                .as_deref()
                .map(|name| cut_chars(name, HOST_NAME_CHARS, "?")),
        )
        .bind(audit.kind.as_str())
        .bind(cut_bytes(&audit.command, AUDIT_TEXT))
        .bind(audit.exit_status.map(i64::from))
        .bind(
            audit
                .output_head
                .as_deref()
                .map(|output| cut_bytes(output, AUDIT_TEXT)),
        )
        .bind(audit.outcome.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The newest jobs first, without their reports.
    pub async fn jobs(&self, limit: u32) -> Result<Vec<Job>> {
        let rows: Vec<JobRow> = sqlx::query_as(concat!(
            "SELECT ",
            job_columns!(),
            ", NULL AS report_md FROM fleet_jobs j \
             ORDER BY j.started_at DESC, j.rowid DESC LIMIT ?"
        ))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(JobRow::into_job).collect()
    }

    /// One job, with its report.
    pub async fn job(&self, id: JobId) -> Result<Job> {
        let row: Option<JobRow> = sqlx::query_as(concat!(
            "SELECT ",
            job_columns!(),
            ", j.report_md FROM fleet_jobs j WHERE j.id = ?"
        ))
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.ok_or(StorageError::NotFound("fleet job"))?.into_job()
    }

    /// The job's audit, in the order it was written.
    pub async fn audit(&self, id: JobId) -> Result<Vec<AuditRow>> {
        let rows: Vec<AuditDbRow> = sqlx::query_as(
            "SELECT at, host_id, host_name, kind, command, exit_status, output_head, outcome \
             FROM fleet_audit WHERE job_id = ? ORDER BY id",
        )
        .bind(id.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(AuditDbRow::into_row).collect()
    }

    /// Deletes finished jobs (and their audit) beyond the newest `keep`.
    /// Running jobs are never deleted. Returns how many jobs went.
    pub async fn trim(&self, keep: u32) -> Result<u64> {
        let result = sqlx::query(
            // Timestamps are whole seconds, so ties are common: the later
            // insert counts as newer.
            "DELETE FROM fleet_jobs WHERE status <> 'running' AND id NOT IN \
             (SELECT id FROM fleet_jobs ORDER BY started_at DESC, rowid DESC LIMIT ?)",
        )
        .bind(i64::from(keep))
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// Deletes every job that isn't running. Returns how many went.
    pub async fn clear_ended(&self) -> Result<u64> {
        let result = sqlx::query("DELETE FROM fleet_jobs WHERE status <> 'running'")
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    /// Deletes an ended (or interrupted) job and its audit. A running job
    /// isn't deleted: its audit is still being written. Either way it's
    /// [`StorageError::NotFound`] if no job went.
    pub async fn delete_job(&self, id: JobId) -> Result<()> {
        let result = sqlx::query("DELETE FROM fleet_jobs WHERE id = ? AND status <> 'running'")
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        sql::affected(result, "fleet job")
    }
}

/// At most `max` bytes, cut at a char boundary.
fn cut_bytes(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// At most `max` chars without control characters (NUL, line breaks,
/// escapes…), never empty (SQL checks a length of at least 1): `empty`
/// when nothing else is left.
fn cut_chars(text: &str, max: usize, empty: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    let text = text.trim();
    let text = if text.is_empty() { empty } else { text };
    text.chars().take(max).collect()
}
