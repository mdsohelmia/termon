//! Fleet jobs: one per fleet thread, with the audit of everything the
//! fleet tools did, stored locally (never synced).

use std::sync::Arc;

use termon_agent::{FleetRecord, RecordKind, RecordOutcome};
use termon_storage::{
    AuditKind, AuditOutcome, AuditRow, FleetRepository, Job, JobId, NewAudit, NewJob,
};
use time::OffsetDateTime;
use tokio::sync::{mpsc, oneshot, watch};

use crate::{AppCore, CoreError};

/// Jobs kept; older ended jobs go when a new one starts.
pub const MAX_JOBS: u32 = 200;
/// Jobs listed: every one kept, and running ones (never trimmed) besides.
const LIST_LIMIT: u32 = MAX_JOBS * 5;

/// Past and running fleet jobs, for the Fleet page.
#[derive(Clone)]
pub struct FleetJobs {
    core: AppCore,
    repo: FleetRepository,
}

impl FleetJobs {
    pub(crate) fn new(core: AppCore, repo: FleetRepository) -> Self {
        Self { core, repo }
    }

    /// The newest jobs first, without their reports.
    pub fn list(&self) -> impl Future<Output = Result<Vec<Job>, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core
            .run(async move { Ok(repo.jobs(LIST_LIMIT).await?) })
    }

    /// One job, with its report, and its audit in the order it was written.
    pub fn load(
        &self,
        id: JobId,
    ) -> impl Future<Output = Result<(Job, Vec<AuditRow>), CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core
            .run(async move { Ok((repo.job(id).await?, repo.audit(id).await?)) })
    }

    /// Saves (or replaces) the job's Markdown report.
    pub fn save_report(
        &self,
        id: JobId,
        report_md: &str,
    ) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let repo = self.repo.clone();
        let report_md = report_md.to_owned();
        self.core
            .run(async move { Ok(repo.save_report(id, &report_md).await?) })
    }

    pub fn set_title(
        &self,
        id: JobId,
        title: &str,
    ) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let repo = self.repo.clone();
        let title = title.to_owned();
        self.core
            .run(async move { Ok(repo.set_title(id, &title).await?) })
    }

    /// Deletes the job and its audit.
    pub fn delete(&self, id: JobId) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move { Ok(repo.delete_job(id).await?) })
    }

    /// Deletes every job that isn't running. Returns how many went.
    pub fn clear_ended(&self) -> impl Future<Output = Result<u64, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move { Ok(repo.clear_ended().await?) })
    }

    /// Marks every running job interrupted, as each start does for the
    /// jobs Termon left running. Returns how many.
    pub fn interrupt_running(&self) -> impl Future<Output = Result<u64, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core
            .run(async move { Ok(repo.interrupt_running().await?) })
    }

    /// The job as Markdown ([`job_markdown`]), for Copy as Markdown.
    pub fn markdown(&self, id: JobId) -> impl Future<Output = Result<String, CoreError>> + use<> {
        let load = self.load(id);
        async move {
            let (job, rows) = load.await?;
            Ok(job_markdown(&job, &rows))
        }
    }
}

/// Writes one job's audit: the job starts when the recorder is made (so
/// [`JobRecorder::job_id`] resolves at once, for the UI's title and report)
/// and ends when its last clone is dropped, after every record (and report)
/// is written. A job that ends with no audit and no report is deleted
/// instead: a thread that never used a fleet tool leaves nothing in the
/// history.
#[derive(Clone)]
pub(crate) struct JobRecorder {
    inner: Arc<Recorder>,
}

struct Recorder {
    /// Closes (ending the job) when the last clone goes.
    writes: mpsc::UnboundedSender<Write>,
    /// `None` until the job is stored; then its id, or `None` if it
    /// couldn't be.
    id: watch::Receiver<Option<Option<JobId>>>,
}

/// What the job's writer writes, in the order it was asked.
enum Write {
    Record(FleetRecord),
    /// The report, and where to say whether it was saved.
    Report(String, oneshot::Sender<Result<(), CoreError>>),
    /// Bypass permissions was turned on.
    Bypass,
}

impl JobRecorder {
    /// Starts `job` on the core's runtime (trimming old jobs) and the one
    /// task that writes its records, in order.
    pub(crate) fn start(core: &AppCore, job: NewJob) -> Self {
        let (writes, receiver) = mpsc::unbounded_channel();
        let (announce, id) = watch::channel(None);
        core.spawn(write(core.fleet_repo(), job, receiver, announce));
        Self {
            inner: Arc::new(Recorder { writes, id }),
        }
    }

    /// Keeps `record` in the job's audit. Never blocks.
    pub(crate) fn record(&self, record: FleetRecord) {
        // Fails only if the job couldn't be stored; that was logged.
        let _ = self.inner.writes.send(Write::Record(record));
    }

    /// Marks the job: Bypass permissions was turned on. Queued in order,
    /// like a record. Never blocks.
    pub(crate) fn mark_bypass(&self) {
        let _ = self.inner.writes.send(Write::Bypass);
    }

    /// Saves (or replaces) the job's report. It's queued at once, behind
    /// the records before it, so it's written before the job ends (and an
    /// empty job isn't deleted under it), even if the thread ends now.
    pub(crate) fn save_report(
        &self,
        report_md: &str,
    ) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let (reply, saved) = oneshot::channel();
        let queued = self
            .inner
            .writes
            .send(Write::Report(report_md.to_owned(), reply))
            .is_ok();
        async move {
            if !queued {
                return Err(CoreError::NotFound("fleet job"));
            }
            // Dropped unanswered: the job was never stored.
            saved.await.unwrap_or(Err(CoreError::NotFound("fleet job")))
        }
    }

    /// The job's id once it's stored; `None` if it couldn't be.
    pub(crate) async fn job_id(&self) -> Option<JobId> {
        let mut id = self.inner.id.clone();
        id.wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|id| id.flatten())
    }
}

async fn write(
    repo: FleetRepository,
    job: NewJob,
    mut writes: mpsc::UnboundedReceiver<Write>,
    announce: watch::Sender<Option<Option<JobId>>>,
) {
    let id = match repo.start_job(&job).await {
        Ok(id) => id,
        Err(error) => {
            tracing::warn!(%error, "couldn't start a fleet job; its audit isn't kept");
            announce.send_replace(Some(None));
            return;
        }
    };
    if let Err(error) = repo.trim(MAX_JOBS).await {
        tracing::warn!(%error, "couldn't trim old fleet jobs");
    }
    announce.send_replace(Some(Some(id)));
    while let Some(next) = writes.recv().await {
        match next {
            Write::Record(record) => {
                if let Err(error) = repo.add_audit(id, &audit(record)).await {
                    tracing::warn!(%error, "couldn't keep a fleet audit row");
                }
            }
            Write::Report(report_md, reply) => {
                let saved = repo.save_report(id, &report_md).await;
                let _ = reply.send(saved.map_err(CoreError::from));
            }
            Write::Bypass => {
                if let Err(error) = repo.mark_bypass(id).await {
                    tracing::warn!(%error, "couldn't mark a fleet job's bypass");
                }
            }
        }
    }
    if let Err(error) = repo.finish_job(id).await {
        tracing::warn!(%error, "couldn't end a fleet job");
    }
}

fn audit(record: FleetRecord) -> NewAudit {
    let (host_id, host_name) = record.host.unzip();
    NewAudit {
        host_id,
        host_name,
        kind: audit_kind(record.kind),
        command: record.command,
        exit_status: record.exit_status,
        output_head: record.output,
        outcome: audit_outcome(record.outcome),
    }
}

fn audit_kind(kind: RecordKind) -> AuditKind {
    match kind {
        RecordKind::Run => AuditKind::Run,
        RecordKind::Read => AuditKind::Read,
        RecordKind::List => AuditKind::List,
        RecordKind::Plan => AuditKind::Plan,
        RecordKind::Step => AuditKind::Step,
        RecordKind::Check => AuditKind::Check,
        RecordKind::Verify => AuditKind::Verify,
        RecordKind::Rollback => AuditKind::Rollback,
    }
}

fn audit_outcome(outcome: RecordOutcome) -> AuditOutcome {
    match outcome {
        RecordOutcome::Ok => AuditOutcome::Ok,
        RecordOutcome::Failed => AuditOutcome::Failed,
        RecordOutcome::Denied => AuditOutcome::Denied,
        RecordOutcome::Refused => AuditOutcome::Refused,
        RecordOutcome::Interrupted => AuditOutcome::Interrupted,
    }
}

/// The job as Markdown: title, scope and times, the report, then the audit
/// as a table, one row per record. The title and scope are plain text (see
/// [`plain`]); cells can't break the table or inject HTML: see [`cell`] and
/// [`code_cell`].
pub fn job_markdown(job: &Job, rows: &[AuditRow]) -> String {
    let mut md = format!("# {}\n\n", plain(&one_line(&job.title)));
    md.push_str(&format!("Scope: {}  \n", plain(&one_line(&job.scope))));
    md.push_str(&format!("Started: {}  \n", stamp(job.started_at)));
    if let Some(ended) = job.ended_at {
        md.push_str(&format!("Ended: {}  \n", stamp(ended)));
    }
    md.push_str(&format!("Status: {}\n\n", job.status.as_str()));
    if job.bypass {
        md.push_str("**Bypass permissions was on in this thread.**\n\n");
    }
    match job.report_md.as_deref().map(str::trim) {
        Some(report) if !report.is_empty() => {
            md.push_str(report);
            md.push_str("\n\n");
        }
        _ => md.push_str("_No report._\n\n"),
    }
    md.push_str("## Audit\n\n");
    if rows.is_empty() {
        md.push_str("Nothing was run.\n");
        return md;
    }
    md.push_str("| Time | Host | Kind | Command | Exit | Outcome |\n");
    md.push_str("| --- | --- | --- | --- | --- | --- |\n");
    for row in rows {
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            stamp(row.at),
            cell(row.host_name.as_deref().unwrap_or("—")),
            row.kind.as_str(),
            code_cell(&row.command),
            row.exit_status
                .map_or_else(|| "—".to_owned(), |status| status.to_string()),
            row.outcome.as_str(),
        ));
    }
    md
}

/// `2027-01-15 08:00:00 UTC`.
fn stamp(at: OffsetDateTime) -> String {
    let at = at.to_offset(time::UtcOffset::UTC);
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// `text` on one line, for a heading or a line of its own.
fn one_line(text: &str) -> String {
    text.split(['\r', '\n'])
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text` as plain Markdown text: whatever could start a link, an image,
/// emphasis, a code span, an entity or HTML is backslash-escaped.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(
            c,
            '\\' | '[' | ']' | '!' | '<' | '>' | '&' | '*' | '_' | '`' | '#'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `text` safe inside a table cell: `&`, `<` and `>` as HTML entities,
/// backslashes and `|` escaped, line breaks as `<br>`.
fn cell(text: &str) -> String {
    text.trim()
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace('\n', "<br>")
}

/// `text` as a code span inside a table cell, on one line: fenced with one
/// backtick more than its longest run of them (padded with spaces if it
/// starts or ends with one), `|` escaped (GFM unescapes `\|` in cells, even
/// in code spans), line breaks as spaces. Nothing else is escaped: a code
/// span shows its text as is, so HTML in it is never HTML, and an entity
/// would show as `&lt;`.
fn code_cell(text: &str) -> String {
    let text = text
        .trim()
        .split(['\r', '\n'])
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        return "—".to_owned();
    }
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{}{pad}{fence}", text.replace('|', "\\|"))
}

#[cfg(test)]
mod tests {
    use super::{code_cell, job_markdown};
    use termon_storage::{Job, JobId, JobKind, JobStatus};

    #[test]
    fn title_and_scope_are_plain_text_in_the_markdown() {
        let job = Job {
            id: JobId(uuid::Uuid::nil()),
            title: "[x](https://evil) ![i](https://t/p.png) <img src=x> &amp; *b* _i_ `c` \\"
                .into(),
            scope: "tag:<b>web</b>, host:[db](https://evil)".into(),
            kind: JobKind::Chat,
            status: JobStatus::Ended,
            started_at: time::OffsetDateTime::UNIX_EPOCH,
            ended_at: None,
            has_report: false,
            audit_count: 0,
            report_md: None,
            bypass: false,
        };
        let md = job_markdown(&job, &[]);
        assert!(!md.contains("Bypass"), "said only when it was on");
        let mut lines = md.lines();
        assert_eq!(
            lines.next(),
            Some(
                "# \\[x\\](https://evil) \\!\\[i\\](https://t/p.png) \\<img src=x\\> \\&amp; \\*b\\* \\_i\\_ \\`c\\` \\\\"
            )
        );
        assert_eq!(lines.next(), Some(""));
        assert_eq!(
            lines.next(),
            Some("Scope: tag:\\<b\\>web\\</b\\>, host:\\[db\\](https://evil)  ")
        );
    }

    #[test]
    fn code_cells_fence_past_their_backticks() {
        assert_eq!(code_cell("uptime"), "`uptime`");
        assert_eq!(code_cell("`id`"), "`` `id` ``");
        assert_eq!(code_cell("a ``` b"), "````a ``` b````");
        assert_eq!(code_cell("a | b\n  \nc"), "`a \\| b c`");
        assert_eq!(code_cell(" \n"), "—");
    }
}
