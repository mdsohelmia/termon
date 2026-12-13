# Fleet agent, phase 3 (Record): implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every fleet thread becomes a stored job with an audit of every
command Termon ran or refused, per host. The Fleet page lists past jobs with
their audit and report (Copy as Markdown). "Check all servers" runs a
read-only health audit that ends in a saved report.

**Architecture:** A migration adds `fleet_jobs` and `fleet_audit`;
`termon-storage` gets a `FleetRepository`. `termon-agent`'s fleet tools
report every action as a `FleetRecord` through a new `FleetBackend::record`;
the plan engine tells its runner what each command is (step, check, verify,
rollback), so plan commands are recorded per host. `termon-core`'s
`FleetServers` owns a job: it creates the row when the session opens, writes
records in order through one writer task, and ends the job when dropped.
Jobs left running when Termon quit are marked interrupted at the next start.
The UI adds a jobs column and a job view to the Fleet page, a "Write report"
button, and "Check all servers".

**Tech stack:** Rust 2024, sqlx 0.9 (SQLite, STRICT tables), tokio, GPUI Kit 0.13.

**Spec:** `docs/superpowers/specs/2026-12-12-fleet-agent-design.md` (phase 3:
Storage, Report, job list, health-audit job, "App quit during a plan").

**Builds on phases 1–2** (uncommitted on `main`): `termon-fleet`,
`termon-rollout` (`Runner`, `run`, `Report`), `termon-agent/src/fleet.rs`
(`FleetTools`, `FleetBackend`, `FleetStop`, `submit_plan`, `Via`),
`termon-core/src/fleet.rs` (`FleetServers`, `FleetRules`), the Fleet page
(`termon-ui/src/fleet/mod.rs`) and `AgentPanel` with `Target::Fleet`.

**Decisions (where the spec leaves room):**
- **A job is one fleet thread** (one session). Kinds: `chat` (the user's
  thread) and `health` ("Check all servers"). Its title follows the
  session's title; its scope is the thread's scope.
- **Records are written by core, not the UI,** from the tools themselves, so
  a plan's audit is stored even if the panel has gone.
- **Per-host records:** each host of a `fleet_run`, each read/listing, and
  each plan command (step, check, verify, rollback) is one row; each
  `submit_plan` call also gets one `plan` row with the report; refusals and
  denials are rows too. `fleet_hosts` isn't recorded (it changes nothing
  and runs nothing).
- **Status:** `running` while the session lives, `ended` when it ends,
  `interrupted` if Termon quit (or crashed) first, set at the next start.
- **Report:** "Write report" asks Claude for a fixed-section Markdown report
  (Summary, Cause, Changes per host, Verification, What's left); the reply of
  that turn is saved as the job's report. A health job saves its report
  automatically when its first turn ends.
- **Retention:** the 200 most recent jobs are kept (older ones and their
  audit are deleted when a job starts). "Clear fleet history" in the jobs
  column deletes all ended jobs. Local only: never synced.
- **What is stored:** commands as sent (max 4 KiB) and the first 4 KiB of
  output. Output can contain secrets a server prints; the database is
  owner-only like the rest. `SECURITY.md` says so.
- No chat transcripts are stored (as today).

**Commands** (always through `rtk proxy`):
- `rtk proxy cargo fmt --all`
- `rtk proxy cargo clippy --workspace --all-targets -- -D warnings`
- `rtk proxy cargo test --workspace` (or `-p CRATE`)

**Rules for every task:** don't commit unless the user asks (then no
Co-Authored-By / "Generated with" lines). Never edit an applied migration —
add a new file. Never touch the real `~/.ssh`. Don't launch the GUI, Docker
or OrbStack. The product is "Termon". Keep the disk in mind: don't run
several full workspace builds in parallel.

---

## File map

- Create `migrations/20261212000001_fleet_jobs.sql`.
- Create `crates/termon-storage/src/fleet.rs`; modify `src/lib.rs`,
  `src/database.rs`; create `crates/termon-storage/tests/fleet.rs`.
- Modify `crates/termon-rollout/src/engine.rs` (+ `lib.rs`, `tests.rs`):
  `CommandKind`, `Runner::run(host, command, kind)`.
- Modify `crates/termon-agent/src/fleet.rs`, `src/lib.rs`: `FleetRecord`,
  `RecordKind`, `RecordOutcome`, `FleetBackend::record`, calls in every tool,
  `Via` records plan commands.
- Modify `crates/termon-agent/src/playbook.rs`: `REPORT_PROMPT`,
  `HEALTH_CHECK_PROMPT`.
- Create `crates/termon-core/src/fleet_jobs.rs` (`FleetJobs` service,
  `JobRecorder`, `job_markdown`); modify `src/fleet.rs` (`FleetServers` owns
  a recorder, implements `record`, `job_id()`), `src/agent.rs`
  (`fleet_servers(rules, scope, kind)`), `src/lib.rs` (startup: mark
  interrupted; `fleet_jobs()` accessor); tests in
  `crates/termon-core/tests/fleet_jobs.rs`.
- Create `crates/termon-ui/src/fleet/jobs.rs` (jobs column, job view);
  modify `src/fleet/mod.rs`, `src/agent/panel.rs` (job kind, report turn,
  title → job), `src/tests.rs`.
- Docs: `docs/AI_AGENT.md`, `SECURITY.md`, `README.md`, `ARCHITECTURE.md`
  (if it lists tables/services), the spec's status.

---

### Task 1: migration and `FleetRepository`

**Files:** `migrations/20261212000001_fleet_jobs.sql`,
`crates/termon-storage/src/{fleet.rs,lib.rs,database.rs}`,
`crates/termon-storage/tests/fleet.rs`

- [x] **Step 1: migration.**

```sql
-- Fleet agent jobs (one per fleet thread) and their audit: every command
-- Termon ran or refused for the agent, per host. Local only, never synced.
CREATE TABLE fleet_jobs (
    id         TEXT PRIMARY KEY NOT NULL,
    title      TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
    scope      TEXT NOT NULL CHECK (length(scope) BETWEEN 1 AND 500),
    kind       TEXT NOT NULL CHECK (kind IN ('chat', 'health')),
    status     TEXT NOT NULL CHECK (status IN ('running', 'ended', 'interrupted')),
    started_at TEXT NOT NULL,
    ended_at   TEXT,
    report_md  TEXT CHECK (report_md IS NULL OR length(report_md) <= 65536)
) STRICT;
CREATE INDEX fleet_jobs_recent ON fleet_jobs (started_at DESC);

CREATE TABLE fleet_audit (
    id          INTEGER PRIMARY KEY,
    job_id      TEXT NOT NULL REFERENCES fleet_jobs (id) ON DELETE CASCADE,
    at          TEXT NOT NULL,
    -- No foreign key: the record outlives the host.
    host_id     TEXT,
    host_name   TEXT CHECK (host_name IS NULL OR length(host_name) <= 200),
    kind        TEXT NOT NULL CHECK (kind IN
        ('run', 'read', 'list', 'plan', 'step', 'check', 'verify', 'rollback')),
    command     TEXT NOT NULL CHECK (length(command) <= 4096),
    exit_status INTEGER,
    output_head TEXT CHECK (output_head IS NULL OR length(output_head) <= 4096),
    outcome     TEXT NOT NULL CHECK (outcome IN
        ('ok', 'failed', 'denied', 'refused', 'interrupted'))
) STRICT;
CREATE INDEX fleet_audit_job ON fleet_audit (job_id, id);
```

- [x] **Step 2: tests first** in `crates/termon-storage/tests/fleet.rs`:

```rust
use termon_storage::{
    AuditKind, AuditOutcome, Database, JobKind, JobStatus, NewAudit, NewJob,
};

fn job(title: &str) -> NewJob {
    NewJob { title: title.into(), scope: "tag:web".into(), kind: JobKind::Chat }
}

fn audit(host: &str, command: &str) -> NewAudit {
    NewAudit {
        host_id: Some(format!("id-{host}")),
        host_name: Some(host.into()),
        kind: AuditKind::Run,
        command: command.into(),
        exit_status: Some(0),
        output_head: Some("ok".into()),
        outcome: AuditOutcome::Ok,
    }
}

#[tokio::test]
async fn a_job_keeps_its_audit_in_order_and_ends() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let id = fleet.start_job(&job("Disk check")).await.unwrap();
    fleet.add_audit(id, &audit("web-1", "df -h")).await.unwrap();
    fleet.add_audit(id, &audit("web-2", "df -h")).await.unwrap();
    fleet.set_title(id, "Disk full on web-2").await.unwrap();
    fleet.save_report(id, "# Report\nAll good").await.unwrap();
    fleet.end_job(id).await.unwrap();

    let jobs = fleet.jobs(50).await.unwrap();
    assert_eq!(jobs.len(), 1);
    let j = &jobs[0];
    assert_eq!((j.title.as_str(), j.status, j.audit_count), ("Disk full on web-2", JobStatus::Ended, 2));
    assert!(j.ended_at.is_some() && j.has_report);
    let rows = fleet.audit(id).await.unwrap();
    let hosts: Vec<_> = rows.iter().map(|r| r.host_name.as_deref().unwrap()).collect();
    assert_eq!(hosts, ["web-1", "web-2"]);
    assert_eq!(fleet.job(id).await.unwrap().report_md.as_deref(), Some("# Report\nAll good"));
}

#[tokio::test]
async fn running_jobs_are_interrupted_at_the_next_start() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let running = fleet.start_job(&job("a")).await.unwrap();
    let ended = fleet.start_job(&job("b")).await.unwrap();
    fleet.end_job(ended).await.unwrap();
    assert_eq!(fleet.interrupt_running().await.unwrap(), 1);
    assert_eq!(fleet.job(running).await.unwrap().status, JobStatus::Interrupted);
    assert_eq!(fleet.job(ended).await.unwrap().status, JobStatus::Ended);
}

#[tokio::test]
async fn long_text_is_cut_to_fit_and_old_jobs_go() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let id = fleet.start_job(&NewJob { title: "t".repeat(500), ..job("x") }).await.unwrap();
    let mut long = audit("h", &"x".repeat(10_000));
    long.output_head = Some("é".repeat(5_000));
    fleet.add_audit(id, &long).await.unwrap();
    let row = &fleet.audit(id).await.unwrap()[0];
    assert!(row.command.len() <= 4096 && row.output_head.as_ref().unwrap().len() <= 4096);
    assert!(fleet.job(id).await.unwrap().title.chars().count() <= 200);

    fleet.end_job(id).await.unwrap();
    for i in 0..5 {
        let j = fleet.start_job(&job(&format!("j{i}"))).await.unwrap();
        fleet.end_job(j).await.unwrap();
    }
    assert_eq!(fleet.trim(3).await.unwrap(), 3);
    assert_eq!(fleet.jobs(50).await.unwrap().len(), 3);
    assert!(fleet.audit(id).await.unwrap().is_empty(), "its audit went with it");
}

#[tokio::test]
async fn clearing_keeps_running_jobs() {
    let db = Database::open_in_memory().await.unwrap();
    let fleet = db.fleet();
    let running = fleet.start_job(&job("a")).await.unwrap();
    let ended = fleet.start_job(&job("b")).await.unwrap();
    fleet.end_job(ended).await.unwrap();
    assert_eq!(fleet.clear_ended().await.unwrap(), 1);
    let left: Vec<_> = fleet.jobs(50).await.unwrap().into_iter().map(|j| j.id).collect();
    assert_eq!(left, [running]);
    fleet.delete_job(running).await.unwrap();
    assert!(fleet.jobs(50).await.unwrap().is_empty());
}
```

  Run `rtk proxy cargo test -p termon-storage --test fleet` — FAIL.

- [x] **Step 3: implement** `crates/termon-storage/src/fleet.rs`:

```rust
//! Fleet agent jobs and their audit.

use sqlx::{FromRow, SqlitePool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{error::Result, sql, StorageError};

/// Longest command and output kept per audit row, in bytes.
pub const AUDIT_TEXT: usize = 4096;
const TITLE_CHARS: usize = 200;
const SCOPE_CHARS: usize = 500;
const REPORT_BYTES: usize = 65536;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(pub Uuid);

impl std::fmt::Display for JobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind { Chat, Health }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus { Running, Ended, Interrupted }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditKind { Run, Read, List, Plan, Step, Check, Verify, Rollback }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditOutcome { Ok, Failed, Denied, Refused, Interrupted }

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
}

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
```

  Then: `as_str`/`parse` pairs for the four enums (`"chat"`, `"health"`;
  `"running"`, `"ended"`, `"interrupted"`; `"run"`, `"read"`, `"list"`,
  `"plan"`, `"step"`, `"check"`, `"verify"`, `"rollback"`; `"ok"`, `"failed"`,
  `"denied"`, `"refused"`, `"interrupted"`), unknown text →
  `StorageError::Corrupt`. Helpers:

```rust
/// At most `max` bytes, cut at a char boundary.
fn cut_bytes(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// At most `max` chars, never empty (SQL checks a length of at least 1).
fn cut_chars(text: &str, max: usize, empty: &str) -> String {
    let text = text.trim();
    let text = if text.is_empty() { empty } else { text };
    text.chars().take(max).collect()
}
```

  `FleetRepository { pool }` with (each one SQL statement; parse rows with a
  private `JobRow`/`AuditDbRow` `FromRow` struct like `history.rs`):
  - `start_job(&NewJob) -> Result<JobId>`: id `Uuid::now_v7()`, status
    `running`, `started_at = sql::now()`, title/scope cut with
    `cut_chars(_, TITLE_CHARS, "Fleet thread")` / `(_, SCOPE_CHARS, "all")`.
  - `set_title(JobId, &str)`, `save_report(JobId, &str)` (cut to
    `REPORT_BYTES`), `end_job(JobId)` (`status='ended', ended_at=now`
    `WHERE id=? AND status='running'`), all via `sql::affected(…, "fleet job")`
    except `end_job`, which is fine to match nothing.
  - `interrupt_running() -> Result<u64>`: `UPDATE … SET status='interrupted',
    ended_at=? WHERE status='running'`.
  - `add_audit(JobId, &NewAudit)`: `at = sql::now()`, command and output cut
    with `cut_bytes(_, AUDIT_TEXT)`, host_name with `cut_chars(_, 200, "?")`.
  - `jobs(limit) -> Vec<Job>`: newest first, with
    `(SELECT count(*) FROM fleet_audit a WHERE a.job_id = j.id) AS audit_count`
    and `report_md IS NOT NULL AS has_report`; `report_md: None`.
  - `job(JobId) -> Result<Job>` (with `report_md`; `NotFound("fleet job")`).
  - `audit(JobId) -> Vec<AuditRow>` ordered by `id`.
  - `trim(keep: u32) -> Result<u64>`: delete ended/interrupted jobs beyond
    the newest `keep` (running jobs never): `DELETE FROM fleet_jobs WHERE
    status <> 'running' AND id NOT IN (SELECT id FROM fleet_jobs ORDER BY
    started_at DESC, rowid DESC LIMIT ?)`.
  - `clear_ended() -> Result<u64>`, `delete_job(JobId)`.

  Register: `mod fleet;` and `pub use fleet::{AUDIT_TEXT, AuditKind,
  AuditOutcome, AuditRow, FleetRepository, Job, JobId, JobKind, JobStatus,
  NewAudit, NewJob};` in `lib.rs`; `pub fn fleet(&self) -> FleetRepository`
  in `database.rs`.

  Note the `trim` test: 6 jobs, keep 3 → 3 deleted; the oldest (`id`) goes.
  Because timestamps are whole seconds, order ties by `rowid DESC`.

- [x] **Step 4:** `rtk proxy cargo test -p termon-storage` — PASS.

---

### Task 2: the engine says what each command is

**Files:** `crates/termon-rollout/src/{engine.rs,lib.rs,tests.rs}`,
callers in `crates/termon-agent/src/fleet.rs` (`Via`) and any other
`Runner` impls (grep `impl.*Runner for`).

- [x] **Step 1: test (red)** in `tests.rs`: the fake runner records the
  kind too; in `a_failed_check_rolls_back_that_host_and_its_batch_and_stops`
  (or a new test) assert host c saw
  `[(Step,"s1"),(Check,"c1"),(Step,"s2"),(Check,"c2"),(Rollback,"r2"),(Rollback,"r1")]`
  and the canary's verify commands are `Verify`.

- [x] **Step 2:**

```rust
/// What a plan command is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandKind {
    Step,
    Check,
    Verify,
    Rollback,
}

pub trait Runner: Send + Sync + 'static {
    fn run(&self, host: String, command: String, kind: CommandKind) -> BoxFuture<Result<Ran, String>>;
    // may_change unchanged
}
```

  Pass the right kind at each call site in `engine.rs` (`apply` → `Step`,
  `check` → its caller passes `Check` or `Verify`: give `check()` a `kind`
  parameter; `undo` → `Rollback`). Export `CommandKind`. Update every fake.
  `Via` ignores `kind` for now (Task 3 uses it).

- [x] **Step 3:** `rtk proxy cargo test -p termon-rollout -p termon-agent` — PASS.

---

### Task 3: agent: `FleetRecord` from every tool

**Files:** `crates/termon-agent/src/{fleet.rs,lib.rs}` (+ `tests/client.rs`
fakes if they implement `FleetBackend`)

- [x] **Step 1: types** (in `fleet.rs`, re-exported from `lib.rs`):

```rust
/// One thing the fleet tools did or refused, for the job's audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetRecord {
    /// `(id, name)`; `None` when no single host was involved (a refusal
    /// before hosts were known, a whole plan).
    pub host: Option<(String, String)>,
    pub kind: RecordKind,
    /// The command, or what was read or listed (`/etc/hosts`), or the plan's
    /// summary.
    pub command: String,
    pub exit_status: Option<u32>,
    /// What it printed or returned, or why it was refused; the store keeps
    /// the first 4 KiB.
    pub output: Option<String>,
    pub outcome: RecordOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind { Run, Read, List, Plan, Step, Check, Verify, Rollback }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOutcome { Ok, Failed, Denied, Refused, Interrupted }
```

  `FleetBackend` gains (required; must not block, the store writes later):

```rust
    /// Keeps `record` in the job's audit.
    fn record(&self, record: FleetRecord);
```

- [x] **Step 2: tests (red)** in `fleet.rs` `mod tests`; the fake backend
  pushes records into a `Mutex<Vec<FleetRecord>>`:
  - `fleet_run_records_each_host`: `fleet_run` on two hosts (`uptime`) →
    two `Run` records, one per host, `Ok`, `exit_status Some(0)`, output
    present; a host whose run errs → `Failed` with the error as output.
  - `refusals_and_denials_are_recorded`: forbidden command → one `Run`
    record `Refused` with the reason, host `None`; a denied single-host
    command → `Denied` with that host.
  - `reads_and_listings_are_recorded`: `fleet_read_file` → `Read` with the
    path as `command`, outcome `Ok`, output the text; missing file →
    `Failed`.
  - `a_plan_records_every_command_and_itself`: a two-host plan → per host
    `Step`, `Check`, `Verify` records (canary also a second `Verify`), then
    one `Plan` record (host `None`, command = `plan.summary()`, output = the
    report text, outcome `Ok`); a failing check → `Rollback` records and
    the `Plan` record `Failed`; a refused plan → one `Plan` record
    `Refused` with the reasons; Stop mid-step → the hung step's record is
    `Interrupted` (see Step 3: record it when the future is dropped).
  - `a_dropped_call_still_records_the_plan` (extend the existing
    dropped-call test): the `Plan` record arrives.

- [x] **Step 3: implement.**
  - A helper `fn note(&self, host: Option<&FleetHost>, kind, command, result: Note)`
    building the record; `Note` maps `Ok(CommandResult)` → exit status,
    `per_host(&r)` as output, `Ok`/`Failed` by status; errors →
    `Failed`; and explicit `Refused(why)` / `Denied` / `Interrupted`.
  - `fleet_run`: every refusal/denial path records once (host `None`
    before hosts are resolved, else the single host); `run_many` records
    per host from its `slots` (`Done(Ok)`, `Done(Err)` → `Failed`,
    `Unfinished` → `Interrupted`, `Broken` → `Failed`).
  - `fleet_read_file` / `fleet_list_dir`: `Read`/`List`, `command` = the
    path, output the content (or listing, or error).
  - `submit_plan`: refusal/denial/busy → one `Plan` record; after the
    engine, the `Plan` record with the report text, outcome `Ok` if
    `report.ok()`, `Interrupted` if `Ending::Stopped`, else `Failed`. Write
    it in the spawned task next to the existing audit, so a dropped call
    still records.
  - `Via::run(host, command, kind)`: wraps the backend future; when it
    resolves, records `Step`/`Check`/`Verify`/`Rollback` for that host with
    its result. If the future is dropped before resolving (Stop), record
    `Interrupted`: use a small guard struct whose `Drop` records
    `Interrupted` unless disarmed after a result. `Via` needs the host's
    name: give it a `HashMap<String, String>` id → name built from the
    reviewed batches.
  - The UI-facing `AgentEvent::Audit` stays as it is.

- [x] **Step 4:** `rtk proxy cargo test -p termon-agent` — PASS. Build
  `termon-core` (it must implement `record`; a no-op is fine until Task 4).

---

### Task 4: core: jobs and the recorder

**Files:** create `crates/termon-core/src/fleet_jobs.rs`; modify
`src/fleet.rs`, `src/agent.rs`, `src/lib.rs`; tests
`crates/termon-core/tests/fleet_jobs.rs` (+ update `tests/fleet.rs` calls).

- [x] **Step 1: tests (red)** in `tests/fleet_jobs.rs`, using the same test
  harness as `tests/fleet.rs` (in-memory core, test SSH server, a trusted
  host):
  - `a_fleet_thread_is_a_job_with_its_audit`: `fleet_servers(rules, scope,
    JobKind::Chat)` → a `running` job exists with that scope; run a fleet
    command through the backend (`FleetBackend::run` + `record`, or the
    scripted agent with `fleet all uptime` as `tests/fleet.rs` does) → the
    job's audit has one `run` row per host with output; dropping every
    clone of `FleetServers` → the job is `ended` (poll the repo briefly).
  - `records_are_written_in_order`: 50 records sent quickly → stored in
    the same order.
  - `jobs_left_running_are_interrupted_when_termon_starts`: start a job on a
    file database under a temp dir, drop the core without ending it, open
    a new core on the same data dir → `interrupted`. (Follow how other core
    tests open a core on a temp dir; if none do, test
    `FleetJobs::interrupt_running` directly and that `AppCore::open` calls it.)
  - `markdown_has_the_report_and_the_audit`: `job_markdown(&job, &rows)`
    → starts with `# {title}`, has `Scope:`, `Started:`, the report, then a
    `## Audit` table `| Time | Host | Kind | Command | Exit | Outcome |`
    with `|` and newlines in commands escaped.
  - `old_jobs_are_trimmed_when_a_job_starts`: with `MAX_JOBS` lowered via a
    `#[cfg(test)]`-free constructor parameter or by inserting 201 ended jobs
    through the repo, starting one more leaves 200 ended+1 running ≤ cap.

- [x] **Step 2: implement** `fleet_jobs.rs`:

```rust
//! Fleet jobs: one per fleet thread, with the audit of everything the
//! fleet tools did, stored locally (never synced).

/// Jobs kept; older ended jobs go when a new one starts.
pub const MAX_JOBS: u32 = 200;
```

  - `FleetJobs` service (like `HistoryService`): `list()`, `load(id) ->
    (Job, Vec<AuditRow>)`, `save_report(id, md)`, `set_title(id, title)`,
    `delete(id)`, `clear_ended()`, `markdown(id) -> String` (uses
    `job_markdown`); each through `self.core.run(...)`. Errors as
    `CoreError` like the other services.
  - `JobRecorder`: created by `JobRecorder::start(core, NewJob)`; it
    `start_job`s and `trim(MAX_JOBS)`s on the core runtime, then runs one
    writer task reading an unbounded channel of `FleetRecord`s and calling
    `add_audit` in order. `record(&self, FleetRecord)` sends (never
    blocks). On drop of the last `JobRecorder` clone (it's an `Arc`
    inside), the channel closes; the writer drains it, then `end_job`.
    `job_id()` waits for the id via a `tokio::sync::watch`/`OnceCell`
    the writer sets (the UI gets it asynchronously: expose
    `async fn job_id(&self) -> Option<JobId>`).
  - Map `RecordKind`/`RecordOutcome` → `AuditKind`/`AuditOutcome`
    (one `match` each, in this file).
  - `pub fn job_markdown(job: &Job, rows: &[AuditRow]) -> String`.
  - `src/fleet.rs`: `FleetServers` gains `recorder: JobRecorder`;
    `FleetBackend::record` → `self.recorder.record(r)`; `pub async fn
    job_id(&self)`. `AgentService::fleet_servers(rules, scope, kind:
    JobKind)` creates the recorder with title `"Fleet thread"` (renamed
    later) and the scope's text.
  - `src/lib.rs`: `pub fn fleet_jobs(&self) -> FleetJobs`; when the core
    opens its database (both `open` and `open_in_memory` paths), call
    `db.fleet().interrupt_running()` once, logging errors rather than
    failing startup. Re-export `FleetJobs, JobRecorder` (if the UI needs
    it), `job_markdown`, and the storage types the UI shows (`Job`,
    `JobId`, `JobKind`, `JobStatus`, `AuditRow`, `AuditKind`,
    `AuditOutcome`).

- [x] **Step 3:** `rtk proxy cargo test -p termon-core` — PASS. Update the
  UI's two `fleet_servers` calls with `JobKind::Chat` so it builds.

---

### Task 5: prompts for reports and the health check

**Files:** `crates/termon-agent/src/playbook.rs`, `src/lib.rs`

- [x] **Step 1: test (red):** both constants exist; the report prompt names
  the five sections; the health prompt says read-only, no plans, and ends
  with a per-host status table.

- [x] **Step 2:**

```rust
/// Asks Claude for the job's report. The reply is saved as it is.
pub const REPORT_PROMPT: &str = "Write the report for this job, in Markdown, \
with exactly these sections: ## Summary, ## Cause, ## Changes per host, \
## Verification, ## What's left. Use only what this thread shows; quote \
evidence briefly; write \"None.\" under a section with nothing in it. \
No other text before or after the report.";

/// The health check: read-only, every host in scope, ending in a report.
pub const HEALTH_CHECK_PROMPT: &str = "Check the health of every server in \
scope. Read-only: don't change anything and don't submit plans. Cover load \
and uptime, memory, disk use (flag 80% or more), failed systemd units, \
errors in the last 24 hours of the journal, a pending reboot, TLS \
certificates that expire within 21 days where you find them, and clock \
sync. Use fleet_run on all hosts at once where you can. Then write the \
report in Markdown: ## Hosts, a table with one row per host (host, status \
ok / warn / fail, one-line reason), then ## Problems, one subsection per \
problem with the evidence and the change you'd suggest, then ## What's \
left. No other text after the report.";
```

  Re-export both from `lib.rs`.

- [x] **Step 3:** `rtk proxy cargo test -p termon-agent` — PASS.

---

### Task 6: UI: job kinds, title, report turns

**Files:** `crates/termon-ui/src/agent/panel.rs`, `src/fleet/mod.rs`,
`src/tests.rs`

- [x] **Step 1: tests (red)** in `tests.rs` (scripted agent; the fake fleet
  setup of the existing plan tests):
  - `a_fleet_thread_is_stored_as_a_job`: ask `fleet all uptime` on the
    Fleet page → `core.fleet_jobs().list()` has one running job with the
    thread's scope and a `run` row per host; its title becomes the
    session title (the scripted agent titles the session with the first
    prompt).
  - `write_report_saves_the_reply`: after a turn, click `fleet-report`;
    the scripted agent answers "You said: …" (its default); when the turn
    ends, the job's `report_md` is that reply text. The button is disabled
    while busy and when no job exists yet.
  - `check_all_servers_starts_a_health_job_and_saves_its_report`: click
    `fleet-health` → a new thread (the old one ends) with a `health` job,
    the prompt sent is `HEALTH_CHECK_PROMPT`; when its first turn ends the
    reply is saved as its report.

- [x] **Step 2: implement.**
  - `AgentPanel` (fleet target) keeps `job_kind: JobKind` for the next
    session (default `Chat`) and passes it to `fleet_servers`. After the
    session starts, it fetches `servers.job_id()` (spawn) and stores
    `job: Option<JobId>`; cleared with the session.
  - On `AgentEvent::Title(t)`: `fleet_jobs().set_title(job, t)` (fire and
    forget; log errors).
  - `report_turn: bool`: set when the panel sends `REPORT_PROMPT` (or the
    health prompt); on `TurnEnded(Ok(Done))` with `report_turn`, take the
    concatenated `Item::Reply` text after the last `Item::User` and
    `save_report(job, text)`; then clear the flag. A cancelled or failed
    turn saves nothing (add a notice "No report saved: the turn didn't
    finish.").
  - Show the report prompt in the thread as a short user line ("Write the
    report") rather than the whole prompt; same for the health check
    ("Check all servers"). Use `Thread::said` with the short text and send
    the full prompt to the session.
  - `FleetPage`: buttons in the header next to Stop all: **Write report**
    (`fleet-report`) and **Check all servers** (`fleet-health`, tooltip
    "A read-only health check of every host in scope, ending in a saved
    report"). Check all servers: if a plan is running → disabled (same
    rule as New thread); else end the current session, start a new one
    with `JobKind::Health`, send the health prompt.

- [x] **Step 3:** `rtk proxy cargo test -p termon-ui` — PASS.

---

### Task 7: UI: jobs column and job view

**Files:** create `crates/termon-ui/src/fleet/jobs.rs`; modify
`src/fleet/mod.rs`, `src/tests.rs`

**Layout:**

```text
┌ Jobs ──────────────┬─ thread ─────────────────────┬─ grid ──────┐
│ ● Current thread   │                              │             │
│ Disk full on web-2 │                              │             │
│   ended · 3 h ago  │                              │             │
│ Health check       │                              │             │
│   interrupted · 1d │                              │             │
│ [Clear history]    │                              │             │
└────────────────────┴──────────────────────────────┴─────────────┘
Clicking a past job replaces thread + grid with:
  Disk full on web-2 · tag:web · ended · started 14:02, 31 min
  [Copy as Markdown] [Delete] [Back to thread]
  Report (Markdown, rendered like Claude's replies) or "No report."
  Audit: rows  time · host · kind · command · exit · outcome  (click a row:
  its output head below it, monospace)
```

- [x] **Step 1: tests (red):**
  - `the_jobs_column_lists_jobs_newest_first_with_status`: two ended jobs
    and the running one (create via `core.fleet_jobs()` / a fleet thread);
    elements `fleet-job-{id}` exist in order; the running one is shown as
    "Current thread".
  - `a_past_job_shows_its_report_and_audit`: click `fleet-job-{id}` →
    `fleet-job-view` with `fleet-audit-row-{n}` per row; clicking a row
    shows `fleet-audit-output-{n}`; `fleet-job-back` returns to the thread.
  - `copy_as_markdown_copies_the_job`: click `fleet-job-copy` → the
    clipboard (test platform) has `job_markdown` text.
  - `delete_and_clear_history`: `fleet-job-delete` removes it (after a
    confirm, if the app has a confirm pattern — grep `confirm` in the UI);
    `fleet-jobs-clear` removes all ended jobs, keeps the current one.
  - `an_interrupted_job_says_so`: a job marked interrupted shows
    "Interrupted: Termon quit while it ran".

- [x] **Step 2: implement** `jobs.rs`:
  - `JobsList` entity: loads `fleet_jobs().list()` on open and whenever the
    panel's thread changes, a turn ends, or a job is deleted; renders the
    column (width 220 px; title one line ellipsis; a second line `status ·
    relative time`; the running job of this page first as "Current
    thread").
  - `JobView` entity: loads `load(id)`; renders the header, buttons, report
    via the same Markdown renderer the panel uses for replies (find it in
    `panel.rs`, `render_item` for `Item::Reply`), and the audit list with
    the output head toggled per row. Outcome colours: ok → muted, failed /
    refused / interrupted → warn, denied → muted.
  - `FleetPage` holds `jobs: Entity<JobsList>`, `viewing: Option<Entity<JobView>>`;
    renders the column always, and either the job view or thread + grid.

- [x] **Step 3:** `rtk proxy cargo test -p termon-ui` — PASS.

---

### Task 8: docs and full verification

- [x] **Step 1:** `docs/AI_AGENT.md`: Fleet agent section — jobs, what is
  recorded (per host, kinds, first 4 KiB), statuses, the report button, the
  health check, Copy as Markdown, retention (200 jobs), Clear history,
  local only. Status line: what was checked by hand (nothing yet for
  phase 3 unless the live check below runs). `SECURITY.md`: the audit
  stores commands and the first 4 KiB of output in the local database
  (owner-only, never synced); server output can include secrets; how to
  clear it. `README.md`: one line. Spec: status "phases 1–3 built" and an
  "As built (phase 3)" note with the decisions above.
- [x] **Step 2:** `rtk proxy cargo fmt --all`; `rtk proxy cargo clippy
  --workspace --all-targets -- -D warnings`; `rtk proxy cargo test
  --workspace`. All clean; note the count.
- [ ] **Step 3: live check (only if the user asks):** "Check all servers"
  on the test server is read-only and allowed: the job, its audit and its
  report should appear in the jobs column. Launch only with test data
  (see the session's launch rules).

---

## Self-review notes

- Spec phase 3: `fleet_jobs` / `fleet_audit` (Task 1), audit of every
  action with kinds run/read/list/plan_step/check/rollback/refused (Tasks
  2–3; `refused` is an outcome here, and `plan_step` is `step`), reports
  (Tasks 5–6), job list (Task 7), health-audit job (Tasks 5–6), "App quit
  during a plan → interrupted with the audit up to that point" (Tasks 1, 4).
- The spec's `fleet_jobs.kind` (incident, deploy, audit) is reduced to
  `chat` and `health`: Termon can't tell an incident from a deploy; Claude's
  title says it.
- Names across tasks: `FleetRepository::{start_job, set_title, save_report,
  end_job, interrupt_running, add_audit, jobs, job, audit, trim,
  clear_ended, delete_job}`, `JobId`, `JobKind::{Chat, Health}`,
  `JobStatus::{Running, Ended, Interrupted}`, `AuditKind`, `AuditOutcome`,
  `NewJob`, `NewAudit`, `AuditRow`, `CommandKind`, `FleetRecord`,
  `RecordKind`, `RecordOutcome`, `FleetBackend::record`, `JobRecorder`,
  `FleetJobs`, `MAX_JOBS`, `job_markdown`, `REPORT_PROMPT`,
  `HEALTH_CHECK_PROMPT`, `fleet_servers(rules, scope, kind)`.
