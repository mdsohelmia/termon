//! The fleet session's `termon` tools: Claude investigates many servers at
//! once. Termon, not Claude, enforces what may run where:
//! - forbidden commands never run ([`termon_fleet::forbidden`]);
//! - on more than one host, only read-only checks ([`termon_fleet::read_only`]),
//!   in parallel, without asking;
//! - on one host, anything else follows the host's level: read-only hosts
//!   refuse, `Ask` hosts ask the user, `Autonomous` hosts run it;
//! - file reads and listings ask once per host, except on `Autonomous` hosts;
//! - changes on several hosts go through a plan (`submit_plan`): reviewed by
//!   [`termon_rollout::review`], approved by the user (or counted down when
//!   every host is `Autonomous`), and run by [`termon_rollout::run`], one
//!   plan at a time.
//!
//! [`FleetStop`] ends what's running or waiting for an answer.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use serde::Deserialize;
use termon_fleet::{Level, Target};
use tokio::sync::{Semaphore, mpsc, watch};

use crate::policy::{Action, Decision};
use crate::tools::{Approver, BoxFuture, CommandResult, DirEntry, MAX_ENTRIES, MAX_READ, describe};
use crate::{AgentEvent, AuditEntry, HostRun, OUTPUT_SHOWN, Outcome};

/// Hosts one fleet command runs on at once.
pub const FLEET_PARALLEL: usize = 8;
/// The most hosts one fleet command may run on.
pub const MAX_FLEET_HOSTS: usize = 50;
/// How much of each host's stdout Claude gets.
pub const PER_HOST_STDOUT: usize = 6 * 1024;
/// How much of each host's stderr Claude gets, kept apart so errors aren't
/// pushed out by output.
pub const PER_HOST_STDERR: usize = 2 * 1024;

/// What a host is told when Stop cut its run short.
const INTERRUPTED: &str = "interrupted by Stop (state unknown)";
const STOPPED: &str = "Stopped by the user.";
const DECLINED: &str = "The user declined this. Don't retry it; ask them instead.";
const LEVEL_CHANGED: &str = "This host's level changed; not run.";
/// Seconds before a plan on Autonomous hosts starts on its own.
pub const PLAN_COUNTDOWN_SECS: u64 = 10;
const BUSY: &str = "A plan is already running; wait for its report.";
const READ_ONLY_JOB: &str = "This is a read-only health check: plans and changes are refused \
                             here. Don't retry; report what you'd change instead.";
const PLAN_BROKE: &str =
    "Termon hit an internal error running the plan; the hosts' state is unknown.";
const SETTINGS_CHANGED: &str = "Settings changed while the plan waited; nothing ran. Submit it \
                                again if it still applies.";

/// A host as the fleet tools see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetHost {
    pub id: String,
    pub name: String,
    /// `user@hostname:port`.
    pub address: String,
    pub os: Option<String>,
    pub tags: Vec<String>,
    pub level: Level,
    /// Why the last connection failed ("needs sign-in: …"), if it did.
    pub problem: Option<String>,
}

/// Does the fleet's work. Errors are shown to Claude as they are.
pub trait FleetBackend: Send + Sync + 'static {
    /// The hosts `target` names, without `Off` hosts.
    fn resolve(&self, target: Target) -> BoxFuture<Result<Vec<FleetHost>, String>>;
    /// Runs `command` on the host with id `host`, without a terminal.
    fn run(&self, host: String, command: String) -> BoxFuture<Result<CommandResult, String>>;
    /// The file's text, at most `limit` bytes; `Ok(None)` if it doesn't exist.
    fn read_file(
        &self,
        host: String,
        path: String,
        limit: usize,
    ) -> BoxFuture<Result<Option<String>, String>>;
    fn list_dir(&self, host: String, path: String) -> BoxFuture<Result<Vec<DirEntry>, String>>;
    /// The user's own forbidden patterns.
    fn forbidden_patterns(&self) -> Vec<String>;
    /// The user's plan limits (batch size, canary wait).
    fn plan_limits(&self) -> termon_rollout::Limits;
    /// What a plan is reviewed against: the hosts `target` names (as
    /// [`resolve`](Self::resolve)), the plan limits and the forbidden
    /// patterns, all from one reading of Settings. The default reads them
    /// one by one; a backend whose Settings can change should override it.
    fn plan_view(&self, target: Target) -> BoxFuture<Result<PlanView, String>> {
        let (limits, forbidden) = (self.plan_limits(), self.forbidden_patterns());
        let hosts = self.resolve(target);
        Box::pin(async move {
            Ok(PlanView {
                hosts: hosts.await?,
                limits,
                forbidden,
            })
        })
    }
    /// Keeps `record` in the job's audit. Must not block: the store writes
    /// it later.
    fn record(&self, record: FleetRecord);
    /// A read-only job (the health check): every host counts as at most
    /// [`Level::ReadOnly`], so only read-only checks run, and plans are
    /// refused. The backend should cap the levels it resolves too.
    fn read_only(&self) -> bool {
        false
    }
}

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
    /// What a command printed, or how much a read or listing returned
    /// (`read 120 bytes`, `12 entries`: never the file's text or the
    /// names), or why it failed or was refused; the store keeps the first
    /// 4 KiB.
    pub output: Option<String>,
    pub outcome: RecordOutcome,
}

/// What a [`FleetRecord`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    /// A `fleet_run` command on one host.
    Run,
    /// A file read.
    Read,
    /// A directory listing.
    List,
    /// A whole `submit_plan` call.
    Plan,
    /// A plan's step.
    Step,
    /// A step's check.
    Check,
    /// A plan's verify.
    Verify,
    /// A step's rollback.
    Rollback,
}

impl From<termon_rollout::CommandKind> for RecordKind {
    fn from(kind: termon_rollout::CommandKind) -> Self {
        use termon_rollout::CommandKind;
        match kind {
            CommandKind::Step => RecordKind::Step,
            CommandKind::Check => RecordKind::Check,
            CommandKind::Verify => RecordKind::Verify,
            CommandKind::Rollback => RecordKind::Rollback,
        }
    }
}

/// How a [`FleetRecord`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordOutcome {
    /// It ran and exited 0, or the read or listing worked.
    Ok,
    /// It ran and exited non-zero, or couldn't run, or the read failed.
    Failed,
    /// The user declined, pressed Stop before it ran, or Settings changed.
    Denied,
    /// Termon refused it (forbidden, read-only, a rejected plan…).
    Refused,
    /// Stop (or the plan's end) cut it short: its state is unknown.
    Interrupted,
}

/// How a record came out, before it's a [`FleetRecord`].
enum Note<'a> {
    /// A command's result.
    Ran(&'a Result<CommandResult, String>),
    /// How much a read or listing returned, or why it failed.
    Got(Result<&'a str, &'a str>),
    Refused(&'a str),
    Denied(&'a str),
    Interrupted,
    /// A plan's end and its report.
    Ended(RecordOutcome, &'a str),
}

fn record_of(
    host: Option<(String, String)>,
    kind: RecordKind,
    command: &str,
    note: Note,
) -> FleetRecord {
    let (exit_status, output, outcome) = match note {
        Note::Ran(Ok(r)) => (
            r.status,
            Some(per_host(r)),
            if r.status == Some(0) {
                RecordOutcome::Ok
            } else {
                RecordOutcome::Failed
            },
        ),
        Note::Ran(Err(e)) => (None, Some(e.clone()), RecordOutcome::Failed),
        Note::Got(Ok(text)) => (None, Some(text.to_owned()), RecordOutcome::Ok),
        Note::Got(Err(e)) => (None, Some(e.to_owned()), RecordOutcome::Failed),
        Note::Refused(why) => (None, Some(why.to_owned()), RecordOutcome::Refused),
        Note::Denied(why) => (None, Some(why.to_owned()), RecordOutcome::Denied),
        Note::Interrupted => (
            None,
            Some(INTERRUPTED.to_owned()),
            RecordOutcome::Interrupted,
        ),
        Note::Ended(outcome, report) => (None, Some(report.to_owned()), outcome),
    };
    FleetRecord {
        host,
        kind,
        command: command.to_owned(),
        exit_status,
        output,
        outcome,
    }
}

/// Settings as a plan sees them, read at once ([`FleetBackend::plan_view`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanView {
    /// The hosts the plan's target names, without `Off` hosts.
    pub hosts: Vec<FleetHost>,
    pub limits: termon_rollout::Limits,
    /// The user's own forbidden patterns.
    pub forbidden: Vec<String>,
}

/// Stops every fleet command running now. Cheap to clone. One per page:
/// every fleet session started with it (each new thread) shares its
/// one-plan lock, so a plan can't outlive its thread unseen.
#[derive(Clone)]
pub struct FleetStop {
    sender: Arc<watch::Sender<u64>>,
    /// Held while a plan waits or runs: one plan at a time on the page.
    plan_running: Arc<tokio::sync::Mutex<()>>,
}

impl FleetStop {
    pub fn new() -> Self {
        Self {
            sender: Arc::new(watch::channel(0).0),
            plan_running: Arc::default(),
        }
    }

    pub fn stop(&self) {
        self.sender.send_modify(|n| *n += 1);
    }

    /// How many times it was pressed.
    pub fn times(&self) -> u64 {
        *self.sender.borrow()
    }

    /// A receiver that sees only stops from now on.
    fn subscribe(&self) -> watch::Receiver<u64> {
        let mut stop = self.sender.subscribe();
        stop.mark_unchanged();
        stop
    }

    /// The page's one-plan lock.
    pub(crate) fn plan_lock(&self) -> Arc<tokio::sync::Mutex<()>> {
        self.plan_running.clone()
    }
}

impl Default for FleetStop {
    fn default() -> Self {
        Self::new()
    }
}

/// Resolves when Stop is pressed. Never resolves if it can't be (the
/// sender is held by the tools, so that doesn't happen).
async fn stopped(stop: &mut watch::Receiver<u64>) {
    if stop.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct RunParams {
    /// Which hosts: `all`, `tag:NAME`, `group:NAME`, a host name, or several separated by commas.
    target: String,
    /// The shell command, as you would type it.
    command: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct TargetParams {
    /// Which hosts: `all`, `tag:NAME`, `group:NAME`, a host name, or several separated by commas.
    target: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub(crate) struct HostPathParams {
    /// One host: its name, `host:NAME`, or its id from fleet_hosts.
    host: String,
    /// An absolute path on that host.
    path: String,
}

/// The tool server for one fleet session.
#[derive(Clone)]
pub(crate) struct FleetTools {
    backend: Arc<dyn FleetBackend>,
    approver: Arc<dyn Approver>,
    stop: FleetStop,
    events: mpsc::UnboundedSender<AgentEvent>,
    /// `(host id, command)` the user allowed for the rest of the session.
    approved: Arc<Mutex<HashSet<(String, String)>>>,
    /// Host ids whose files the user allowed reading for the session.
    reads_approved: Arc<Mutex<HashSet<String>>>,
    #[allow(dead_code)] // Read by the `tool_handler` expansion.
    tool_router: ToolRouter<FleetTools>,
}

fn refusal(why: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(why.into())])
}

fn text(body: String) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(body)])
}

fn capped(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…", &text[..end])
}

/// How Claude sees one host's result: stdout and stderr capped apart.
fn per_host(result: &CommandResult) -> String {
    let cut = result.stdout.len() > PER_HOST_STDOUT || result.stderr.len() > PER_HOST_STDERR;
    describe(&CommandResult {
        status: result.status,
        stdout: capped(&result.stdout, PER_HOST_STDOUT),
        stderr: capped(&result.stderr, PER_HOST_STDERR),
        truncated: result.truncated || cut,
    })
}

/// `hosts`, which `target` named, if there are any.
fn some(target: &str, hosts: Vec<FleetHost>) -> Result<Vec<FleetHost>, String> {
    if hosts.is_empty() {
        return Err(format!(
            "No hosts match `{target}`, or the agent is off on them. Call fleet_hosts with \
             `all` to see them."
        ));
    }
    Ok(hosts)
}

/// `hosts`, which `target` named, if there are at most [`MAX_FLEET_HOSTS`].
fn at_most(target: &str, hosts: Vec<FleetHost>) -> Result<Vec<FleetHost>, String> {
    if hosts.len() > MAX_FLEET_HOSTS {
        return Err(format!(
            "`{target}` names {} hosts; at most {MAX_FLEET_HOSTS} at once.",
            hosts.len()
        ));
    }
    Ok(hosts)
}

/// Runs plan commands through the fleet backend, recording each.
struct Via {
    backend: Arc<dyn FleetBackend>,
    /// Host names by id, from the reviewed batches.
    names: HashMap<String, String>,
}

impl Via {
    fn new(backend: Arc<dyn FleetBackend>, reviewed: &termon_rollout::Reviewed) -> Self {
        let names = reviewed
            .batches
            .iter()
            .flatten()
            .map(|h| (h.id.clone(), h.name.clone()))
            .collect();
        Self { backend, names }
    }
}

/// A command, read or listing on its way: recorded once, with how it came
/// out, or as interrupted if it's dropped first (Stop, or the tool call
/// itself dropped: a cancelled turn, the agent gone). Recorded as failed
/// if it's dropped by a panic (a Termon bug).
struct Pending {
    backend: Arc<dyn FleetBackend>,
    host: (String, String),
    kind: RecordKind,
    command: String,
    armed: bool,
}

impl Pending {
    fn new(
        backend: Arc<dyn FleetBackend>,
        host: (String, String),
        kind: RecordKind,
        command: String,
    ) -> Self {
        Self {
            backend,
            host,
            kind,
            command,
            armed: true,
        }
    }

    fn on(backend: &Arc<dyn FleetBackend>, host: &FleetHost, kind: RecordKind, what: &str) -> Self {
        let host = (host.id.clone(), host.name.clone());
        Self::new(backend.clone(), host, kind, what.to_owned())
    }

    fn finish(mut self, note: Note) {
        self.armed = false;
        let host = std::mem::take(&mut self.host);
        self.backend
            .record(record_of(Some(host), self.kind, &self.command, note));
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if self.armed {
            let host = std::mem::take(&mut self.host);
            // Tokio drops a task's future while unwinding from its panic.
            let broke = Err(BROKE.to_owned());
            let note = if std::thread::panicking() {
                Note::Ran(&broke)
            } else {
                Note::Interrupted
            };
            self.backend
                .record(record_of(Some(host), self.kind, &self.command, note));
        }
    }
}

/// Why a host's command has no result: Termon itself failed.
const BROKE: &str = "failed: Termon hit an internal error running it (state unknown)";

impl termon_rollout::Runner for Via {
    fn run(
        &self,
        host: String,
        command: String,
        kind: termon_rollout::CommandKind,
    ) -> termon_rollout::BoxFuture<Result<termon_rollout::Ran, String>> {
        let name = self
            .names
            .get(&host)
            .cloned()
            .unwrap_or_else(|| host.clone());
        let run = self.backend.run(host.clone(), command.clone());
        let pending = Pending::new(self.backend.clone(), (host, name), kind.into(), command);
        Box::pin(async move {
            let result = run.await;
            pending.finish(Note::Ran(&result));
            result.map(|r| termon_rollout::Ran {
                status: r.status,
                stdout: r.stdout,
                stderr: r.stderr,
            })
        })
    }

    /// Each host, by id, as Settings has it now: in the thread's scope and
    /// `Ask` or `Autonomous` (either: the plan was approved).
    fn may_change(&self, hosts: Vec<String>) -> termon_rollout::BoxFuture<Result<(), String>> {
        let lookups: Vec<_> = hosts
            .into_iter()
            .map(|id| (self.backend.resolve(Target::Host(id.clone())), id))
            .collect();
        Box::pin(async move {
            for (lookup, id) in lookups {
                let level = lookup
                    .await?
                    .into_iter()
                    .find(|h| h.id == id)
                    .map(|h| h.level);
                if !matches!(level, Some(Level::Ask | Level::Autonomous)) {
                    return Err(format!("host {id} may no longer be changed"));
                }
            }
            Ok(())
        })
    }
}

fn plan_host(h: &FleetHost) -> termon_rollout::PlanHost {
    termon_rollout::PlanHost {
        id: h.id.clone(),
        name: h.name.clone(),
        level: h.level,
    }
}

/// Where one host's run ended up.
enum Slot {
    /// Still running (or waiting for its turn) when Stop was pressed.
    Unfinished,
    Done(Result<CommandResult, String>),
    /// The task failed (panicked).
    Broken,
}

impl FleetTools {
    pub(crate) fn new(
        backend: Arc<dyn FleetBackend>,
        approver: Arc<dyn Approver>,
        stop: FleetStop,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> Self {
        Self {
            backend,
            approver,
            stop,
            events,
            approved: Arc::default(),
            reads_approved: Arc::default(),
            tool_router: Self::tool_router(),
        }
    }

    fn audit(&self, action: String, tool: &'static str, outcome: Outcome, output: Option<&str>) {
        let _ = self.events.send(AgentEvent::Audit(AuditEntry {
            action,
            tool,
            outcome,
            output: output.map(|o| capped(o, OUTPUT_SHOWN)),
        }));
    }

    /// Keeps what a tool did (or refused) in the job's audit.
    fn note(&self, host: Option<&FleetHost>, kind: RecordKind, command: &str, note: Note) {
        let host = host.map(|h| (h.id.clone(), h.name.clone()));
        self.backend.record(record_of(host, kind, command, note));
    }

    /// The hosts `target` names; at least one.
    async fn hosts(&self, target: &str) -> Result<Vec<FleetHost>, String> {
        let parsed = Target::parse(target)?;
        some(target, self.backend.resolve(parsed).await?)
    }

    /// The hosts a command may run on: at most [`MAX_FLEET_HOSTS`].
    async fn run_hosts(&self, target: &str) -> Result<Vec<FleetHost>, String> {
        at_most(target, self.hosts(target).await?)
    }

    /// The one host `name` names: a name, `host:NAME`, or an id.
    async fn one(&self, name: &str) -> Result<FleetHost, String> {
        let name = name.trim();
        let target = Target::parse(name)?;
        if !matches!(target, Target::Host(_)) {
            return Err(format!("“{name}” isn’t one host: name a single host."));
        }
        let mut hosts = self.backend.resolve(target).await?;
        match hosts.len() {
            1 => Ok(hosts.remove(0)),
            0 => Err(format!(
                "No host named “{name}”, or the agent is off there."
            )),
            _ => Err(format!(
                "Several hosts are named “{name}”; use its id from fleet_hosts."
            )),
        }
    }

    /// The host's level now, after a question was answered: Settings may
    /// have changed meanwhile. `None` if it's Off or out of scope now.
    async fn level_now(&self, host: &FleetHost) -> Option<Level> {
        let hosts = self
            .backend
            .resolve(Target::Host(host.id.clone()))
            .await
            .ok()?;
        hosts.into_iter().find(|h| h.id == host.id).map(|h| h.level)
    }

    /// Asks before reading on `host`, once per host for the session, unless
    /// it's autonomous. `Err` is the refusal shown to Claude.
    async fn permit_read(
        &self,
        host: &FleetHost,
        action: Action,
        summary: &str,
        tool: &'static str,
        (kind, path): (RecordKind, &str),
    ) -> Result<(), &'static str> {
        if host.level == Level::Autonomous || self.reads_approved.lock().unwrap().contains(&host.id)
        {
            return Ok(());
        }
        match self.approver.approve(action).await {
            Decision::Deny => {
                self.audit(summary.to_owned(), tool, Outcome::Denied, None);
                self.note(Some(host), kind, path, Note::Denied(DECLINED));
                Err(DECLINED)
            }
            decision => {
                if self.level_now(host).await.is_none() {
                    self.audit(summary.to_owned(), tool, Outcome::Denied, None);
                    self.note(Some(host), kind, path, Note::Denied(LEVEL_CHANGED));
                    return Err(LEVEL_CHANGED);
                }
                if decision == Decision::AllowForSession {
                    self.reads_approved.lock().unwrap().insert(host.id.clone());
                }
                Ok(())
            }
        }
    }

    fn progress(&self, host: &FleetHost, run: HostRun) {
        let _ = self.events.send(AgentEvent::Fleet {
            host: host.id.clone(),
            name: host.name.clone(),
            run,
        });
    }

    /// Runs `command` on every host, at most [`FLEET_PARALLEL`] at once,
    /// until done or `stop` fires, and returns the per-host report, in host
    /// order, and whether all exited 0. Each host's task records its own
    /// run (as interrupted if it's aborted first), so every host is
    /// recorded once even if this call is dropped midway.
    async fn run_many(
        &self,
        hosts: Vec<FleetHost>,
        command: String,
        mut stop: watch::Receiver<u64>,
    ) -> (String, bool) {
        let limit = Arc::new(Semaphore::new(FLEET_PARALLEL));
        let mut set = tokio::task::JoinSet::new();
        let mut index_of = HashMap::new();
        for (index, host) in hosts.iter().enumerate() {
            let (limit, command) = (limit.clone(), command.clone());
            let tools = self.clone();
            let host = host.clone();
            // Made outside the task, so it's dropped (and records the host
            // as interrupted) even if the task never starts.
            let pending = Pending::on(&self.backend, &host, RecordKind::Run, &command);
            let task = set.spawn(async move {
                let _slot = limit.acquire_owned().await;
                tools.progress(&host, HostRun::Running);
                let result = tools.backend.run(host.id.clone(), command).await;
                pending.finish(Note::Ran(&result));
                tools.progress(
                    &host,
                    match &result {
                        Ok(r) => HostRun::Done {
                            ok: r.status == Some(0),
                        },
                        Err(e) => HostRun::Failed(e.clone()),
                    },
                );
                (index, result)
            });
            index_of.insert(task.id(), index);
        }
        let mut slots: Vec<Slot> = hosts.iter().map(|_| Slot::Unfinished).collect();
        let mut take = |next: Result<(tokio::task::Id, (usize, _)), tokio::task::JoinError>| {
            match next {
                Ok((_, (index, result))) => slots[index] = Slot::Done(result),
                Err(e) if e.is_panic() => {
                    if let Some(&index) = index_of.get(&e.id()) {
                        slots[index] = Slot::Broken;
                    }
                }
                // Aborted by Stop: stays unfinished.
                Err(_) => {}
            }
        };
        loop {
            tokio::select! {
                next = set.join_next_with_id() => match next {
                    Some(next) => take(next),
                    None => break,
                },
                _ = stopped(&mut stop) => {
                    set.abort_all();
                    // Runs that finished meanwhile still count; the rest
                    // end now, each recording itself as interrupted, so
                    // every record is in before the tool answers.
                    while let Some(next) = set.join_next_with_id().await {
                        take(next);
                    }
                    break;
                }
            }
        }
        let mut all_ok = true;
        let mut out = String::new();
        for (host, slot) in hosts.iter().zip(slots) {
            let body = match slot {
                Slot::Done(result) => match result {
                    Ok(r) => {
                        all_ok &= r.status == Some(0);
                        per_host(&r)
                    }
                    Err(e) => {
                        all_ok = false;
                        format!("didn’t run: {e}\n")
                    }
                },
                Slot::Broken => {
                    all_ok = false;
                    self.progress(host, HostRun::Failed("failed".into()));
                    format!("{BROKE}\n")
                }
                Slot::Unfinished => {
                    all_ok = false;
                    self.progress(host, HostRun::Failed(INTERRUPTED.into()));
                    format!("{INTERRUPTED}\n")
                }
            };
            out.push_str(&format!("## {} ({})\n{body}\n", host.name, host.address));
        }
        (out, all_ok)
    }

    /// The plan's hosts and its review, as of now. `Err` is the refusal.
    async fn review_plan(
        &self,
        plan: &termon_rollout::Plan,
    ) -> Result<termon_rollout::Reviewed, String> {
        let target = Target::parse(&plan.target)?;
        // Levels, limits and patterns as one snapshot of Settings.
        let view = self.backend.plan_view(target).await?;
        let hosts = at_most(&plan.target, some(&plan.target, view.hosts)?)?;
        termon_rollout::review(
            plan.clone(),
            hosts.iter().map(plan_host).collect(),
            &view.limits,
            &view.forbidden,
        )
        .map_err(|why| {
            format!(
                "Termon rejected the plan; nothing ran:\n- {}\nFix these and submit it again.",
                why.join("\n- ")
            )
        })
    }

    /// Forwards the engine's progress to the UI: as it is for the rollout
    /// view, and as host runs for the grid. Ends when the engine does; if
    /// the engine died without finishing (a Termon bug), says the hosts it
    /// left mid-way were interrupted and the plan failed, so nothing in the
    /// UI stays running.
    fn forward(
        &self,
        mut rx: mpsc::UnboundedReceiver<termon_rollout::Progress>,
    ) -> tokio::task::JoinHandle<()> {
        use termon_rollout::{Ending, HostOutcome, HostState, Progress};
        let events = self.events.clone();
        let send = move |p: Progress| {
            if let Progress::Host { id, name, state } = &p {
                let run = match state {
                    HostState::Ended(HostOutcome::NotStarted) => None,
                    HostState::Ended(HostOutcome::Done) => Some(HostRun::Done { ok: true }),
                    HostState::Ended(o) => Some(HostRun::Failed(o.label().to_owned())),
                    _ => Some(HostRun::Running),
                };
                if let Some(run) = run {
                    let _ = events.send(AgentEvent::Fleet {
                        host: id.clone(),
                        name: name.clone(),
                        run,
                    });
                }
            }
            let _ = events.send(AgentEvent::Rollout(p));
        };
        tokio::spawn(async move {
            // Hosts started and not yet ended, in the order they started.
            let mut midway: Vec<(String, String)> = Vec::new();
            let mut finished = false;
            while let Some(p) = rx.recv().await {
                match &p {
                    Progress::Host { id, name, state } => {
                        midway.retain(|(i, _)| i != id);
                        if !matches!(state, HostState::Ended(_)) {
                            midway.push((id.clone(), name.clone()));
                        }
                    }
                    Progress::Finished { .. } => finished = true,
                    _ => {}
                }
                send(p);
            }
            if finished {
                return;
            }
            for (id, name) in midway {
                send(Progress::Host {
                    id,
                    name,
                    state: HostState::Ended(HostOutcome::Interrupted),
                });
            }
            send(Progress::Finished {
                ok: false,
                ending: Ending::Failed,
            });
        })
    }
}

#[tool_router]
impl FleetTools {
    #[tool(
        description = "List the hosts a target names, with id, address, OS, tags, what you may do there (level) and any connection problem. Targets: `all`, `tag:NAME`, `group:NAME` (a host group), a host name, or several separated by commas."
    )]
    pub(crate) async fn fleet_hosts(
        &self,
        Parameters(p): Parameters<TargetParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let hosts = match self.hosts(&p.target).await {
            Ok(hosts) => hosts,
            Err(why) => return Ok(refusal(why)),
        };
        let mut out = String::new();
        for h in &hosts {
            out.push_str(&format!(
                "{}  id: {}  {}  os: {}  tags: {}  level: {:?}{}\n",
                h.name,
                h.id,
                h.address,
                h.os.as_deref().unwrap_or("unknown"),
                if h.tags.is_empty() {
                    "-".to_owned()
                } else {
                    h.tags.join(",")
                },
                h.level,
                h.problem
                    .as_ref()
                    .map(|p| format!("  problem: {p}"))
                    .unwrap_or_default(),
            ));
        }
        self.audit(
            format!("list hosts `{}`", p.target),
            "fleet_hosts",
            Outcome::Ran { ok: true },
            Some(&out),
        );
        Ok(text(out))
    }

    #[tool(
        description = "Run one shell command on the hosts a target names, in parallel, without a terminal; returns each host's exit status and output. On more than one host only read-only checks are allowed (status, logs, ps, df, ss, journalctl, systemctl status, docker ps…; no `;`, `&&`, redirections or sudo). Anything else must target exactly one host, and then follows that host's level: read-only hosts refuse, others may ask the user. Destructive commands are always refused. At most 50 hosts at once."
    )]
    pub(crate) async fn fleet_run(
        &self,
        Parameters(p): Parameters<RunParams>,
    ) -> Result<CallToolResult, ErrorData> {
        // Stop from here on ends this call, whatever it's waiting for.
        let mut stop = self.stop.subscribe();
        let command = p.command.trim().to_owned();
        let summary = format!("run `{command}` on `{}`", p.target);
        let run = RecordKind::Run;
        if let Some(why) = termon_fleet::forbidden(&command, &self.backend.forbidden_patterns()) {
            self.audit(summary, "fleet_run", Outcome::Forbidden, None);
            let why = format!("{why} Don't retry it; tell the user what you'd do instead.");
            self.note(None, run, &command, Note::Refused(&why));
            return Ok(refusal(why));
        }
        let resolved = tokio::select! {
            biased;
            _ = stopped(&mut stop) => None,
            hosts = self.run_hosts(&p.target) => Some(hosts),
        };
        let hosts = match resolved {
            None => {
                self.audit(summary, "fleet_run", Outcome::Denied, None);
                self.note(None, run, &command, Note::Denied(STOPPED));
                return Ok(refusal(STOPPED));
            }
            Some(Err(why)) => {
                self.note(None, run, &command, Note::Refused(&why));
                return Ok(refusal(why));
            }
            Some(Ok(hosts)) => hosts,
        };
        // On one host, audit as its card says, so the output lands in it.
        let summary = if hosts.len() == 1 {
            Action::RunOn {
                host: hosts[0].name.clone(),
                command: command.clone(),
            }
            .summary()
        } else {
            summary
        };
        let checked = termon_fleet::read_only(&command);
        if hosts.len() > 1 {
            if let Err(why) = checked {
                self.audit(summary, "fleet_run", Outcome::Forbidden, None);
                let why = format!(
                    "{why} On several hosts only read-only checks run. To change something, \
                     target exactly one host."
                );
                self.note(None, run, &command, Note::Refused(&why));
                return Ok(refusal(why));
            }
        } else if checked.is_err() {
            let host = &hosts[0];
            let level = if self.backend.read_only() {
                host.level.min(Level::ReadOnly)
            } else {
                host.level
            };
            match level {
                Level::Off | Level::ReadOnly => {
                    self.audit(summary, "fleet_run", Outcome::Forbidden, None);
                    let why = format!(
                        "{} is read-only for the agent: only read-only checks run there.",
                        host.name
                    );
                    self.note(Some(host), run, &command, Note::Refused(&why));
                    return Ok(refusal(why));
                }
                Level::Ask => {
                    let key = (host.id.clone(), command.clone());
                    if !self.approved.lock().unwrap().contains(&key) {
                        let action = Action::RunOn {
                            host: host.name.clone(),
                            command: command.clone(),
                        };
                        // A Stop while the question is open withdraws it.
                        let decision = tokio::select! {
                            biased;
                            _ = stopped(&mut stop) => None,
                            decision = self.approver.approve(action) => Some(decision),
                        };
                        match decision {
                            None => {
                                self.audit(summary, "fleet_run", Outcome::Denied, None);
                                self.note(Some(host), run, &command, Note::Denied(STOPPED));
                                return Ok(refusal(STOPPED));
                            }
                            Some(Decision::Deny) => {
                                self.audit(summary, "fleet_run", Outcome::Denied, None);
                                self.note(Some(host), run, &command, Note::Denied(DECLINED));
                                return Ok(refusal(DECLINED));
                            }
                            Some(decision) => {
                                // Settings may have changed while the card was open.
                                let now = self.level_now(host).await;
                                if !matches!(now, Some(Level::Ask | Level::Autonomous)) {
                                    self.audit(summary, "fleet_run", Outcome::Denied, None);
                                    self.note(
                                        Some(host),
                                        run,
                                        &command,
                                        Note::Denied(LEVEL_CHANGED),
                                    );
                                    return Ok(refusal(LEVEL_CHANGED));
                                }
                                if decision == Decision::AllowForSession {
                                    self.approved.lock().unwrap().insert(key);
                                }
                            }
                        }
                    }
                }
                Level::Autonomous => {}
            }
        }
        let (out, ok) = self.run_many(hosts, command, stop).await;
        self.audit(summary, "fleet_run", Outcome::Ran { ok }, Some(&out));
        Ok(text(out))
    }

    #[tool(
        description = "Read a text file on one host of the fleet (its name, `host:NAME`, or its id). The user may be asked once per host."
    )]
    pub(crate) async fn fleet_read_file(
        &self,
        Parameters(p): Parameters<HostPathParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let kind = RecordKind::Read;
        let host = match self.one(&p.host).await {
            Ok(host) => host,
            Err(why) => {
                self.note(None, kind, &p.path, Note::Refused(&why));
                return Ok(refusal(why));
            }
        };
        let summary = format!("read {} on {}", p.path, host.name);
        let action = Action::ReadFile {
            path: format!("{}:{}", host.name, p.path),
        };
        if let Err(why) = self
            .permit_read(&host, action, &summary, "fleet_read_file", (kind, &p.path))
            .await
        {
            return Ok(refusal(why));
        }
        let pending = Pending::on(&self.backend, &host, kind, &p.path);
        let read = self
            .backend
            .read_file(host.id.clone(), p.path.clone(), MAX_READ)
            .await;
        match read {
            Ok(Some(content)) => {
                self.audit(
                    summary,
                    "fleet_read_file",
                    Outcome::Ran { ok: true },
                    Some(&content),
                );
                // The job's audit says what was read, never what it says.
                let read = format!("read {} bytes", content.len());
                pending.finish(Note::Got(Ok(&read)));
                Ok(text(content))
            }
            Ok(None) => {
                const MISSING: &str = "No such file.";
                self.audit(summary, "fleet_read_file", Outcome::Failed, None);
                pending.finish(Note::Got(Err(MISSING)));
                Ok(refusal(MISSING))
            }
            Err(e) => {
                self.audit(summary, "fleet_read_file", Outcome::Failed, Some(&e));
                pending.finish(Note::Got(Err(&e)));
                Ok(refusal(e))
            }
        }
    }

    #[tool(
        description = "List a directory on one host of the fleet (its name, `host:NAME`, or its id). The user may be asked once per host."
    )]
    pub(crate) async fn fleet_list_dir(
        &self,
        Parameters(p): Parameters<HostPathParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let kind = RecordKind::List;
        let host = match self.one(&p.host).await {
            Ok(host) => host,
            Err(why) => {
                self.note(None, kind, &p.path, Note::Refused(&why));
                return Ok(refusal(why));
            }
        };
        let summary = format!("list {} on {}", p.path, host.name);
        let action = Action::ListDir {
            path: format!("{}:{}", host.name, p.path),
        };
        if let Err(why) = self
            .permit_read(&host, action, &summary, "fleet_list_dir", (kind, &p.path))
            .await
        {
            return Ok(refusal(why));
        }
        let pending = Pending::on(&self.backend, &host, kind, &p.path);
        let listed = self.backend.list_dir(host.id.clone(), p.path.clone()).await;
        match listed {
            Ok(entries) => {
                let mut out = String::new();
                for e in entries.iter().take(MAX_ENTRIES) {
                    match (e.is_dir, e.size) {
                        (true, _) => out.push_str(&format!("{}/\n", e.name)),
                        (false, Some(size)) => {
                            out.push_str(&format!("{}  ({size} bytes)\n", e.name))
                        }
                        (false, None) => out.push_str(&format!("{}\n", e.name)),
                    }
                }
                if entries.len() > MAX_ENTRIES {
                    out.push_str(&format!("… and {} more\n", entries.len() - MAX_ENTRIES));
                }
                self.audit(
                    summary,
                    "fleet_list_dir",
                    Outcome::Ran { ok: true },
                    Some(&out),
                );
                // Only how many: the names stay out of the job's audit.
                pending.finish(Note::Got(Ok(&format!("{} entries", entries.len()))));
                Ok(text(out))
            }
            Err(e) => {
                self.audit(summary, "fleet_list_dir", Outcome::Failed, Some(&e));
                pending.finish(Note::Got(Err(&e)));
                Ok(refusal(e))
            }
        }
    }

    #[tool(
        description = "Change hosts: submit a plan that Termon checks and runs for you, the only way to change more than one host. Termon runs it on one host first (the canary), waits, checks it again, then in batches; after every step it runs that step's check, and on any failure it runs the rollbacks of that host and its batch and stops. Every step needs a read-only check and a rollback (or no_change: true). Checks must be read-only commands. Ask hosts need the user's approval; on Autonomous hosts it starts after a short countdown the user can cancel. Returns what happened on each host."
    )]
    pub(crate) async fn submit_plan(
        &self,
        Parameters(plan): Parameters<termon_rollout::Plan>,
    ) -> Result<CallToolResult, ErrorData> {
        // Stop from here on ends this call, whatever it's waiting for.
        let mut stop = self.stop.subscribe();
        let summary = plan.summary();
        let noted = |note: Note| self.note(None, RecordKind::Plan, &summary, note);
        if self.backend.read_only() {
            noted(Note::Refused(READ_ONLY_JOB));
            self.audit(
                summary,
                "submit_plan",
                Outcome::Forbidden,
                Some(READ_ONLY_JOB),
            );
            return Ok(refusal(READ_ONLY_JOB));
        }
        let Ok(running) = self.stop.plan_lock().try_lock_owned() else {
            noted(Note::Denied(BUSY));
            self.audit(summary, "submit_plan", Outcome::Denied, Some(BUSY));
            return Ok(refusal(BUSY));
        };
        let reviewed = tokio::select! {
            biased;
            _ = stopped(&mut stop) => None,
            r = self.review_plan(&plan) => Some(r),
        };
        let reviewed = match reviewed {
            None => {
                noted(Note::Denied(STOPPED));
                self.audit(summary, "submit_plan", Outcome::Denied, None);
                return Ok(refusal(STOPPED));
            }
            Some(Err(why)) => {
                noted(Note::Refused(&why));
                self.audit(summary, "submit_plan", Outcome::Forbidden, Some(&why));
                return Ok(refusal(why));
            }
            Some(Ok(r)) => r,
        };
        let alone = reviewed.alone;
        let action = Action::RunPlan {
            review: Box::new(reviewed.clone()),
            starts_in: alone.then_some(PLAN_COUNTDOWN_SECS),
        };
        // On Autonomous hosts the card counts down; here is what keeps time.
        let countdown = async {
            if alone {
                tokio::time::sleep(std::time::Duration::from_secs(PLAN_COUNTDOWN_SECS)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        // Whichever wins, the question is dropped and its card withdrawn.
        let decision = tokio::select! {
            biased;
            _ = stopped(&mut stop) => None,
            d = self.approver.approve(action) => Some(d),
            _ = countdown => Some(Decision::Allow),
        };
        match decision {
            None => {
                noted(Note::Denied(STOPPED));
                self.audit(summary, "submit_plan", Outcome::Denied, None);
                return Ok(refusal(STOPPED));
            }
            Some(Decision::Deny) => {
                noted(Note::Denied(DECLINED));
                self.audit(summary, "submit_plan", Outcome::Denied, None);
                return Ok(refusal(DECLINED));
            }
            // No "always" for plans: both mean this plan, once.
            Some(Decision::Allow | Decision::AllowForSession) => {}
        }
        // Levels, scope or limits may have changed while it waited.
        let now = tokio::select! {
            biased;
            _ = stopped(&mut stop) => None,
            r = self.review_plan(&plan) => Some(r),
        };
        // A Stop that came in as the review ended counts too.
        let now = now.filter(|_| !matches!(stop.has_changed(), Ok(true)));
        match now {
            None => {
                noted(Note::Denied(STOPPED));
                self.audit(summary, "submit_plan", Outcome::Denied, None);
                return Ok(refusal(STOPPED));
            }
            Some(Ok(now)) if now == reviewed => {}
            Some(_) => {
                noted(Note::Denied(SETTINGS_CHANGED));
                self.audit(summary, "submit_plan", Outcome::Denied, None);
                return Ok(refusal(SETTINGS_CHANGED));
            }
        }
        // Dropping this (the call was dropped: the turn ended) lets the
        // current batch finish, then stops.
        let (_wind, wind) = watch::channel(false);
        // The plan runs, reports and is audited in a task of its own, holding
        // the one-plan lock until then, even if this call is dropped.
        let tools = self.clone();
        let plan_task = tokio::spawn(async move {
            let _running = running;
            let (progress, rx) = mpsc::unbounded_channel();
            let forwarded = tools.forward(rx);
            let runner: Arc<dyn termon_rollout::Runner> =
                Arc::new(Via::new(tools.backend.clone(), &reviewed));
            // Its own task, so a panic in it is caught here.
            let engine = tokio::spawn(termon_rollout::run(reviewed, runner, progress, stop, wind));
            let report = engine.await;
            // Every progress event reaches the UI before the audit.
            let _ = forwarded.await;
            let plan = RecordKind::Plan;
            match report {
                Ok(report) => {
                    let out = report.text();
                    let outcome = if report.ok() {
                        RecordOutcome::Ok
                    } else if report.ending == termon_rollout::Ending::Stopped {
                        RecordOutcome::Interrupted
                    } else {
                        RecordOutcome::Failed
                    };
                    tools.note(None, plan, &summary, Note::Ended(outcome, &out));
                    tools.audit(
                        summary,
                        "submit_plan",
                        Outcome::Ran { ok: report.ok() },
                        Some(&out),
                    );
                    out
                }
                Err(_) => {
                    let failed = Note::Ended(RecordOutcome::Failed, PLAN_BROKE);
                    tools.note(None, plan, &summary, failed);
                    tools.audit(summary, "submit_plan", Outcome::Failed, Some(PLAN_BROKE));
                    PLAN_BROKE.to_owned()
                }
            }
        });
        let out = plan_task.await.unwrap_or_else(|_| PLAN_BROKE.to_owned());
        Ok(text(out))
    }
}

#[tool_handler]
impl ServerHandler for FleetTools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("termon", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Tools for the user's servers in Termon. They run on those servers, not on \
                 this computer, within limits Termon enforces.",
            )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use super::*;

    /// What a test does to the fleet when the first command runs.
    type Hook = Box<dyn FnOnce(&FakeFleet) + Send>;

    /// Hosts at the given levels, tagged `web`; commands echo "HOST: CMD";
    /// db-01 can't be reached; `hang` never finishes; `slow` takes 5 s.
    #[derive(Default)]
    struct FakeFleet {
        ran: StdMutex<Vec<(String, String)>>,
        levels: StdMutex<Vec<(String, Level)>>,
        /// Display names by host id, where they differ from the id.
        renamed: StdMutex<HashMap<String, String>>,
        /// Forbidden patterns besides `helm uninstall`.
        extra_forbidden: StdMutex<Vec<String>>,
        /// Runs once, when the first command starts.
        first_run: StdMutex<Option<Hook>>,
        /// `resolve` panics (a Termon bug) once this is set.
        explode: std::sync::atomic::AtomicBool,
        /// Presses this Stop during the `.0`th resolve (from 1).
        stop_on_resolve: StdMutex<Option<(usize, FleetStop)>>,
        resolves: std::sync::atomic::AtomicUsize,
        /// What the tools recorded, in order.
        records: StdMutex<Vec<FleetRecord>>,
        /// Commands that exit 1.
        fails: StdMutex<Vec<String>>,
        /// Hosts where every command hangs.
        hung: StdMutex<Vec<String>>,
        /// A read-only job (a health check); levels are left as set, so
        /// the tools' own cap is what's tested.
        read_only: std::sync::atomic::AtomicBool,
    }

    impl FakeFleet {
        fn with(levels: &[(&str, Level)]) -> Arc<Self> {
            let fleet = Arc::new(Self::default());
            *fleet.levels.lock().unwrap() =
                levels.iter().map(|(n, l)| (n.to_string(), *l)).collect();
            fleet
        }

        fn set_level(&self, host: &str, level: Level) {
            for (name, l) in self.levels.lock().unwrap().iter_mut() {
                if name == host {
                    *l = level;
                }
            }
        }

        fn on_first_run(&self, hook: impl FnOnce(&FakeFleet) + Send + 'static) {
            *self.first_run.lock().unwrap() = Some(Box::new(hook));
        }
    }

    impl FleetBackend for Arc<FakeFleet> {
        fn resolve(&self, target: Target) -> BoxFuture<Result<Vec<FleetHost>, String>> {
            use std::sync::atomic::Ordering::SeqCst;
            assert!(!self.explode.load(SeqCst), "resolve exploded");
            let n = self.resolves.fetch_add(1, SeqCst) + 1;
            if let Some((at, stop)) = &*self.stop_on_resolve.lock().unwrap()
                && *at == n
            {
                stop.stop();
            }
            let renamed = self.renamed.lock().unwrap().clone();
            let infos: Vec<_> = self
                .levels
                .lock()
                .unwrap()
                .iter()
                .map(|(n, _)| termon_fleet::HostInfo {
                    id: n.clone(),
                    name: renamed.get(n).cloned().unwrap_or_else(|| n.clone()),
                    tags: vec!["web".into()],
                    group: None,
                })
                .collect();
            let mut levels = termon_fleet::Levels::default();
            for (n, l) in self.levels.lock().unwrap().iter() {
                levels.hosts.insert(n.clone(), *l);
            }
            let hosts = termon_fleet::resolve(&target, &infos, &levels)
                .into_iter()
                .map(|(h, level)| FleetHost {
                    id: h.id.clone(),
                    name: h.name.clone(),
                    address: format!("root@{}", h.name),
                    os: None,
                    tags: h.tags.clone(),
                    level,
                    problem: None,
                })
                .collect();
            Box::pin(async move { Ok(hosts) })
        }
        fn run(&self, host: String, command: String) -> BoxFuture<Result<CommandResult, String>> {
            self.ran
                .lock()
                .unwrap()
                .push((host.clone(), command.clone()));
            let hook = self.first_run.lock().unwrap().take();
            if let Some(hook) = hook {
                hook(self);
            }
            let fails = self.fails.lock().unwrap().contains(&command);
            let hung = self.hung.lock().unwrap().contains(&host);
            Box::pin(async move {
                if hung {
                    std::future::pending::<()>().await;
                }
                if fails {
                    return Ok(CommandResult {
                        status: Some(1),
                        stderr: format!("{command} failed\n"),
                        ..Default::default()
                    });
                }
                if host == "db-01" {
                    return Err("needs sign-in: unknown host key".into());
                }
                if command == "hang" {
                    std::future::pending::<()>().await;
                }
                if command == "slow" {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
                Ok(CommandResult {
                    status: Some(0),
                    stdout: format!("{host}: {command}\n"),
                    ..Default::default()
                })
            })
        }
        fn read_file(
            &self,
            host: String,
            path: String,
            _: usize,
        ) -> BoxFuture<Result<Option<String>, String>> {
            Box::pin(async move {
                if path == "/missing" {
                    return Ok(None);
                }
                if path == "/hang" {
                    std::future::pending::<()>().await;
                }
                Ok(Some(format!("{host}:{path}")))
            })
        }
        fn list_dir(&self, _: String, path: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
            Box::pin(async move {
                if path == "/hang" {
                    std::future::pending::<()>().await;
                }
                Ok(vec![
                    DirEntry {
                        name: "hosts".into(),
                        is_dir: false,
                        size: Some(12),
                    },
                    DirEntry {
                        name: "nginx".into(),
                        is_dir: true,
                        size: None,
                    },
                ])
            })
        }
        fn forbidden_patterns(&self) -> Vec<String> {
            let mut patterns = vec!["helm uninstall".to_owned()];
            patterns.extend(self.extra_forbidden.lock().unwrap().iter().cloned());
            patterns
        }
        fn plan_limits(&self) -> termon_rollout::Limits {
            termon_rollout::Limits::default()
        }
        fn record(&self, record: FleetRecord) {
            self.records.lock().unwrap().push(record);
        }
        fn read_only(&self) -> bool {
            self.read_only.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    /// Answers with `.0` and keeps what it was asked.
    struct Answer(Decision, StdMutex<Vec<Action>>);

    impl Approver for Arc<Answer> {
        fn approve(&self, action: Action) -> BoxFuture<Decision> {
            self.1.lock().unwrap().push(action);
            let d = self.0;
            Box::pin(async move { d })
        }
    }

    fn tools(
        fleet: &Arc<FakeFleet>,
        answer: Decision,
    ) -> (FleetTools, Arc<Answer>, mpsc::UnboundedReceiver<AgentEvent>) {
        let approver = Arc::new(Answer(answer, StdMutex::default()));
        let (tx, rx) = mpsc::unbounded_channel();
        let tools = FleetTools::new(
            Arc::new(fleet.clone()),
            Arc::new(approver.clone()),
            FleetStop::new(),
            tx,
        );
        (tools, approver, rx)
    }

    async fn run(tools: &FleetTools, target: &str, command: &str) -> (bool, String) {
        let result = tools
            .fleet_run(Parameters(RunParams {
                target: target.into(),
                command: command.into(),
            }))
            .await
            .unwrap();
        let text = result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect::<String>();
        (result.is_error != Some(true), text)
    }

    #[tokio::test]
    async fn read_only_checks_run_everywhere_in_parallel_without_asking() {
        use Level::*;
        let fleet =
            FakeFleet::with(&[("web-01", Ask), ("web-02", ReadOnly), ("db-01", Autonomous)]);
        let (tools, approver, mut events) = self::tools(&fleet, Decision::Deny);
        let (ok, text) = run(&tools, "all", "uptime").await;
        assert!(ok, "{text}");
        assert!(
            text.contains("## web-01") && text.contains("web-01: uptime"),
            "{text}"
        );
        assert!(
            text.contains("## db-01") && text.contains("needs sign-in"),
            "{text}"
        );
        assert_eq!(fleet.ran.lock().unwrap().len(), 3);
        assert!(approver.1.lock().unwrap().is_empty(), "nothing asked");
        let mut runs = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let AgentEvent::Fleet { name, run, .. } = event {
                runs.push((name, run));
            }
        }
        assert!(runs.contains(&("web-01".into(), HostRun::Done { ok: true })));
        assert!(
            runs.iter()
                .any(|(n, r)| n == "db-01" && matches!(r, HostRun::Failed(_)))
        );
    }

    /// Allows, after setting the asked-about host to `.1` meanwhile, as
    /// the user changing Settings while the card is open.
    struct ChangeThenAllow(Arc<FakeFleet>, Level);

    impl Approver for ChangeThenAllow {
        fn approve(&self, _: Action) -> BoxFuture<Decision> {
            for (_, level) in self.0.levels.lock().unwrap().iter_mut() {
                *level = self.1;
            }
            Box::pin(async { Decision::Allow })
        }
    }

    fn tools_with(fleet: &Arc<FakeFleet>, approver: impl Approver) -> FleetTools {
        let (tx, _rx) = mpsc::unbounded_channel();
        FleetTools::new(
            Arc::new(fleet.clone()),
            Arc::new(approver),
            FleetStop::new(),
            tx,
        )
    }

    #[tokio::test]
    async fn a_level_changed_while_asking_is_checked_again() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask)]);
        let tools = tools_with(&fleet, ChangeThenAllow(fleet.clone(), Level::ReadOnly));
        let (ok, text) = run(&tools, "web-01", "systemctl restart nginx").await;
        assert!(!ok && text.contains("level changed"), "{text}");
        assert!(fleet.ran.lock().unwrap().is_empty());

        // A read allowed on a host that's now Off isn't made either.
        let fleet = FakeFleet::with(&[("web-01", Level::Ask)]);
        let tools = tools_with(&fleet, ChangeThenAllow(fleet.clone(), Level::Off));
        let result = tools
            .fleet_read_file(Parameters(HostPathParams {
                host: "web-01".into(),
                path: "/etc/hostname".into(),
            }))
            .await
            .unwrap();
        let text: String = result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect();
        assert!(
            result.is_error == Some(true) && text.contains("level changed"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn changes_need_one_host_and_follow_its_level() {
        use Level::*;
        let fleet = FakeFleet::with(&[
            ("web-01", Ask),
            ("web-02", ReadOnly),
            ("web-03", Autonomous),
        ]);
        let (tools, approver, _events) = tools(&fleet, Decision::Allow);
        let (ok, text) = run(&tools, "tag:web", "systemctl restart nginx").await;
        assert!(!ok && text.contains("one host"), "{text}");
        let (ok, text) = run(&tools, "web-02", "systemctl restart nginx").await;
        assert!(!ok && text.contains("read-only"), "{text}");
        let (ok, _) = run(&tools, "web-01", "systemctl restart nginx").await;
        assert!(ok);
        assert_eq!(
            approver.1.lock().unwrap().as_slice(),
            [Action::RunOn {
                host: "web-01".into(),
                command: "systemctl restart nginx".into()
            }]
        );
        let (ok, _) = run(&tools, "web-03", "systemctl restart nginx").await;
        assert!(ok);
        assert_eq!(approver.1.lock().unwrap().len(), 1, "autonomous didn't ask");
        assert_eq!(fleet.ran.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn forbidden_commands_never_run_even_when_autonomous() {
        let fleet = FakeFleet::with(&[("web-01", Level::Autonomous)]);
        let (tools, _, _) = tools(&fleet, Decision::Allow);
        for bad in ["reboot", "helm uninstall shop"] {
            let (ok, text) = run(&tools, "web-01", bad).await;
            assert!(!ok, "{bad}: {text}");
        }
        assert!(fleet.ran.lock().unwrap().is_empty());
        let (ok, text) = run(&tools, "nope", "uptime").await;
        assert!(!ok && text.contains("No hosts"), "{text}");
    }

    /// Hosts `h00`… at `level`; each run sleeps longer the earlier its host,
    /// and the most runs at once is kept.
    struct Many {
        count: usize,
        level: Level,
        now: std::sync::atomic::AtomicUsize,
        most: std::sync::atomic::AtomicUsize,
        ran: std::sync::atomic::AtomicUsize,
    }

    impl Many {
        fn new(count: usize, level: Level) -> Arc<Self> {
            Arc::new(Self {
                count,
                level,
                now: Default::default(),
                most: Default::default(),
                ran: Default::default(),
            })
        }
    }

    impl FleetBackend for Arc<Many> {
        fn resolve(&self, _: Target) -> BoxFuture<Result<Vec<FleetHost>, String>> {
            let hosts = (0..self.count)
                .map(|i| FleetHost {
                    id: format!("id{i:02}"),
                    name: format!("h{i:02}"),
                    address: format!("root@h{i:02}"),
                    os: None,
                    tags: vec![],
                    level: self.level,
                    problem: None,
                })
                .collect();
            Box::pin(async move { Ok(hosts) })
        }
        fn run(&self, host: String, _: String) -> BoxFuture<Result<CommandResult, String>> {
            use std::sync::atomic::Ordering::SeqCst;
            let me = self.clone();
            Box::pin(async move {
                let now = me.now.fetch_add(1, SeqCst) + 1;
                me.most.fetch_max(now, SeqCst);
                let index: u64 = host[2..].parse().unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(30 - index)).await;
                me.now.fetch_sub(1, SeqCst);
                me.ran.fetch_add(1, SeqCst);
                Ok(CommandResult {
                    status: Some(0),
                    stdout: format!("out of {host}\n"),
                    ..Default::default()
                })
            })
        }
        fn read_file(
            &self,
            _: String,
            _: String,
            _: usize,
        ) -> BoxFuture<Result<Option<String>, String>> {
            Box::pin(async { Ok(None) })
        }
        fn list_dir(&self, _: String, _: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn forbidden_patterns(&self) -> Vec<String> {
            vec![]
        }
        fn plan_limits(&self) -> termon_rollout::Limits {
            termon_rollout::Limits::default()
        }
        fn record(&self, _: FleetRecord) {}
    }

    fn many_tools(many: &Arc<Many>) -> FleetTools {
        let (tx, _) = mpsc::unbounded_channel();
        let approver = Arc::new(Answer(Decision::Deny, StdMutex::default()));
        FleetTools::new(
            Arc::new(many.clone()),
            Arc::new(approver),
            FleetStop::new(),
            tx,
        )
    }

    fn body(result: &CallToolResult) -> String {
        result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect()
    }

    #[tokio::test]
    async fn runs_are_limited_and_reported_in_host_order() {
        use std::sync::atomic::Ordering::SeqCst;
        let many = Many::new(20, Level::Autonomous);
        let tools = many_tools(&many);
        let (ok, text) = run(&tools, "all", "uptime").await;
        assert!(ok, "{text}");
        assert_eq!(many.ran.load(SeqCst), 20);
        let most = many.most.load(SeqCst);
        assert!(most > 1 && most <= FLEET_PARALLEL, "{most} at once");
        let order: Vec<usize> = (0..20)
            .map(|i| text.find(&format!("## h{i:02} (")).expect("every host"))
            .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{text}");
    }

    #[tokio::test]
    async fn a_big_fleet_lists_but_runs_on_at_most_max_hosts() {
        use std::sync::atomic::Ordering::SeqCst;
        let many = Many::new(MAX_FLEET_HOSTS + 1, Level::Autonomous);
        let tools = many_tools(&many);
        let (ok, text) = run(&tools, "all", "uptime").await;
        assert!(!ok && text.contains("at most"), "{text}");
        assert_eq!(many.ran.load(SeqCst), 0);
        let listed = tools
            .fleet_hosts(Parameters(TargetParams {
                target: "all".into(),
            }))
            .await
            .unwrap();
        let listed = body(&listed);
        assert_eq!(listed.lines().count(), MAX_FLEET_HOSTS + 1, "{listed}");
        assert!(listed.contains("id: id50"), "{listed}");
    }

    #[tokio::test]
    async fn always_allow_remembers_a_command_and_deny_refuses() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask)]);
        let (tools, approver, _events) = tools(&fleet, Decision::AllowForSession);
        for _ in 0..2 {
            let (ok, text) = run(&tools, "web-01", "systemctl restart nginx").await;
            assert!(ok, "{text}");
        }
        assert_eq!(approver.1.lock().unwrap().len(), 1, "asked once");
        assert_eq!(fleet.ran.lock().unwrap().len(), 2);
        let (ok, _) = run(&tools, "web-01", "systemctl reload nginx").await;
        assert!(ok);
        assert_eq!(approver.1.lock().unwrap().len(), 2, "another command asks");

        let fleet = FakeFleet::with(&[("web-01", Level::Ask)]);
        let (tools, _, mut events) = self::tools(&fleet, Decision::Deny);
        let (ok, text) = run(&tools, "web-01", "systemctl restart nginx").await;
        assert!(!ok && text.contains("declined"), "{text}");
        assert!(fleet.ran.lock().unwrap().is_empty());
        let denied = std::iter::from_fn(|| events.try_recv().ok()).any(|e| {
            matches!(
                e,
                AgentEvent::Audit(AuditEntry {
                    outcome: Outcome::Denied,
                    ..
                })
            )
        });
        assert!(denied);
    }

    #[tokio::test]
    async fn an_approved_run_is_audited_as_its_card() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask)]);
        let (tools, approver, mut events) = tools(&fleet, Decision::Allow);
        let (ok, text) = run(&tools, "host:web-01", "systemctl restart nginx").await;
        assert!(ok, "{text}");
        let asked = approver.1.lock().unwrap().clone();
        assert_eq!(asked.len(), 1);
        let audits: Vec<String> = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|e| match e {
                AgentEvent::Audit(entry) => Some(entry.action),
                _ => None,
            })
            .collect();
        assert_eq!(audits, [asked[0].summary()]);
    }

    async fn read(tools: &FleetTools, host: &str, path: &str) -> (bool, String) {
        let result = tools
            .fleet_read_file(Parameters(HostPathParams {
                host: host.into(),
                path: path.into(),
            }))
            .await
            .unwrap();
        (result.is_error != Some(true), body(&result))
    }

    #[tokio::test]
    async fn reads_ask_once_per_host_unless_autonomous() {
        use Level::*;
        let fleet = FakeFleet::with(&[
            ("web-01", Ask),
            ("web-02", ReadOnly),
            ("web-03", Autonomous),
        ]);
        let (tools, approver, _events) = tools(&fleet, Decision::AllowForSession);
        let (ok, text) = read(&tools, "web-01", "/etc/hosts").await;
        assert!(ok && text == "web-01:/etc/hosts", "{text}");
        assert_eq!(
            approver.1.lock().unwrap().as_slice(),
            [Action::ReadFile {
                path: "web-01:/etc/hosts".into()
            }]
        );
        let (ok, _) = read(&tools, "host:web-01", "/etc/os-release").await;
        assert!(ok);
        let listed = tools
            .fleet_list_dir(Parameters(HostPathParams {
                host: "web-01".into(),
                path: "/etc".into(),
            }))
            .await
            .unwrap();
        assert_ne!(listed.is_error, Some(true));
        assert_eq!(approver.1.lock().unwrap().len(), 1, "once per host");
        let (ok, _) = read(&tools, "web-02", "/etc/hosts").await;
        assert!(ok);
        assert_eq!(
            approver.1.lock().unwrap().len(),
            2,
            "read-only hosts ask too"
        );
        let (ok, _) = read(&tools, "web-03", "/etc/hosts").await;
        assert!(ok);
        assert_eq!(approver.1.lock().unwrap().len(), 2, "autonomous didn't ask");
        let (ok, text) = read(&tools, "tag:web", "/etc/hosts").await;
        assert!(!ok, "{text}");

        let (tools, approver, _events) = self::tools(&fleet, Decision::Deny);
        let (ok, text) = read(&tools, "web-01", "/etc/hosts").await;
        assert!(!ok && text.contains("declined"), "{text}");
        let (ok, _) = read(&tools, "web-01", "/etc/hosts").await;
        assert!(!ok);
        assert_eq!(
            approver.1.lock().unwrap().len(),
            2,
            "a denial is remembered for nothing"
        );
    }

    #[test]
    fn stdout_and_stderr_are_capped_apart() {
        let shown = per_host(&CommandResult {
            status: Some(1),
            stdout: "o".repeat(PER_HOST_STDOUT * 2),
            stderr: "boom".into(),
            truncated: false,
        });
        assert!(shown.contains("stderr:\nboom\n"), "stderr kept");
        assert!(shown.contains("(output truncated)"));
        assert!(shown.len() < PER_HOST_STDOUT + PER_HOST_STDERR + 200);
    }

    /// Runs never end; says when one starts. Hosts: `a` (finishes at once,
    /// level `Ask`) and `b` (never finishes).
    struct Slow(Arc<tokio::sync::Notify>, StdMutex<usize>);

    impl FleetBackend for Arc<Slow> {
        fn resolve(&self, target: Target) -> BoxFuture<Result<Vec<FleetHost>, String>> {
            let host = |name: &str| FleetHost {
                id: name.into(),
                name: name.into(),
                address: name.into(),
                os: None,
                tags: vec![],
                level: Level::Ask,
                problem: None,
            };
            let hosts = match target {
                Target::Host(name) => vec![host(&name)],
                _ => vec![host("a"), host("b")],
            };
            Box::pin(async move { Ok(hosts) })
        }
        fn run(&self, host: String, _: String) -> BoxFuture<Result<CommandResult, String>> {
            *self.1.lock().unwrap() += 1;
            let started = self.0.clone();
            Box::pin(async move {
                if host == "a" {
                    return Ok(CommandResult {
                        status: Some(0),
                        stdout: "a is fine\n".into(),
                        ..Default::default()
                    });
                }
                started.notify_one();
                std::future::pending().await
            })
        }
        fn read_file(
            &self,
            _: String,
            _: String,
            _: usize,
        ) -> BoxFuture<Result<Option<String>, String>> {
            Box::pin(async { Ok(None) })
        }
        fn list_dir(&self, _: String, _: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn forbidden_patterns(&self) -> Vec<String> {
            vec![]
        }
        fn plan_limits(&self) -> termon_rollout::Limits {
            termon_rollout::Limits::default()
        }
        fn record(&self, _: FleetRecord) {}
    }

    #[tokio::test]
    async fn stop_ends_a_running_fleet_command() {
        let slow = Arc::new(Slow(Default::default(), StdMutex::default()));
        let stop = FleetStop::new();
        let (tx, mut events) = mpsc::unbounded_channel();
        let approver = Arc::new(Answer(Decision::Deny, StdMutex::default()));
        let tools = FleetTools::new(Arc::new(slow.clone()), Arc::new(approver), stop.clone(), tx);
        let running = tokio::spawn(async move { run(&tools, "all", "uptime").await });
        slow.0.notified().await;
        stop.stop();
        // The tool answers; the hosts' parts say what happened.
        let (_, text) = tokio::time::timeout(std::time::Duration::from_secs(2), running)
            .await
            .unwrap()
            .unwrap();
        assert!(text.contains("## a (a)\nexit status: 0"), "{text}");
        assert!(
            text.contains("## b (b)\ninterrupted by Stop (state unknown)"),
            "{text}"
        );
        let b = std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|e| match e {
                AgentEvent::Fleet { name, run, .. } if name == "b" => Some(run),
                _ => None,
            })
            .last();
        assert_eq!(
            b,
            Some(HostRun::Failed(
                "interrupted by Stop (state unknown)".into()
            ))
        );
    }

    /// Asks the user, says so, and answers only when told.
    struct Held(
        Arc<tokio::sync::Notify>,
        StdMutex<Option<tokio::sync::oneshot::Receiver<Decision>>>,
    );

    impl Approver for Arc<Held> {
        fn approve(&self, _: Action) -> BoxFuture<Decision> {
            let answer = self.1.lock().unwrap().take().unwrap();
            self.0.notify_one();
            Box::pin(async move { answer.await.unwrap_or(Decision::Deny) })
        }
    }

    #[tokio::test]
    async fn stop_while_asking_never_runs_the_command() {
        let slow = Arc::new(Slow(Default::default(), StdMutex::default()));
        let stop = FleetStop::new();
        let (tx, _events) = mpsc::unbounded_channel();
        let (answer, answered) = tokio::sync::oneshot::channel();
        let held = Arc::new(Held(Default::default(), StdMutex::new(Some(answered))));
        let tools = FleetTools::new(
            Arc::new(slow.clone()),
            Arc::new(held.clone()),
            stop.clone(),
            tx,
        );
        let running =
            tokio::spawn(async move { run(&tools, "a", "systemctl restart nginx").await });
        held.0.notified().await;
        stop.stop();
        let _ = answer.send(Decision::Allow);
        let (ok, text) = tokio::time::timeout(std::time::Duration::from_secs(2), running)
            .await
            .unwrap()
            .unwrap();
        assert!(!ok && text.contains("Stopped by the user."), "{text}");
        assert_eq!(*slow.1.lock().unwrap(), 0, "nothing ran");
    }

    fn plan(target: &str) -> termon_rollout::Plan {
        serde_json::from_value(serde_json::json!({
            "title": "Reload nginx", "why": "config changed", "target": target,
            "steps": [{"name": "reload", "command": "systemctl reload nginx",
                       "check": {"command": "systemctl is-active nginx"},
                       "rollback": "systemctl reload nginx"}],
            "verify": {"command": "systemctl is-active nginx"},
            "strategy": {"wait_after_canary_secs": 0}
        }))
        .unwrap()
    }

    async fn submit(tools: &FleetTools, plan: termon_rollout::Plan) -> (bool, String) {
        let result = tools.submit_plan(Parameters(plan)).await.unwrap();
        (result.is_error != Some(true), body(&result))
    }

    #[tokio::test]
    async fn a_read_only_job_changes_nothing_even_on_autonomous_hosts() {
        let fleet = FakeFleet::with(&[("web-01", Level::Autonomous)]);
        fleet
            .read_only
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let (tools, approver, _events) = tools(&fleet, Decision::Allow);

        // A change is refused as on a read-only host; a read-only check runs.
        let (ok, text) = run(&tools, "web-01", "systemctl restart nginx").await;
        assert!(!ok && text.contains("read-only"), "{text}");
        let (ok, text) = run(&tools, "web-01", "uptime").await;
        assert!(ok, "{text}");
        assert_eq!(
            fleet.ran.lock().unwrap().as_slice(),
            [("web-01".to_owned(), "uptime".to_owned())]
        );

        // A plan is refused before anything else, and audited as refused.
        let (ok, text) = submit(&tools, plan("web-01")).await;
        assert!(!ok && text.contains("read-only"), "{text}");
        assert!(approver.1.lock().unwrap().is_empty(), "nothing was asked");
        assert_eq!(fleet.ran.lock().unwrap().len(), 1);
        let records = records(&fleet);
        let last = records.last().unwrap();
        assert_eq!(last.kind, RecordKind::Plan);
        assert_eq!(last.outcome, RecordOutcome::Refused);
        assert_eq!(records[0].outcome, RecordOutcome::Refused);
    }

    fn drain(events: &mut mpsc::UnboundedReceiver<AgentEvent>) -> Vec<AgentEvent> {
        std::iter::from_fn(|| events.try_recv().ok()).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_plan_on_ask_hosts_waits_for_approval_then_runs_canary_first() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        let (tools, approver, mut events) = tools(&fleet, Decision::Allow);
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(ok, "{text}");
        assert!(
            text.starts_with("Plan “Reload nginx”: done on all 2 hosts."),
            "{text}"
        );
        let asked = approver.1.lock().unwrap().clone();
        let [Action::RunPlan { review, starts_in }] = asked.as_slice() else {
            panic!("{asked:?}")
        };
        assert_eq!(*starts_in, None, "Ask hosts wait for the user");
        let canary = review.batches[0][0].id.clone();
        let ran = fleet.ran.lock().unwrap().clone();
        let last_canary = ran.iter().rposition(|(h, _)| *h == canary).unwrap();
        let first_other = ran.iter().position(|(h, _)| *h != canary).unwrap();
        assert!(last_canary < first_other, "canary first: {ran:?}");

        let events = drain(&mut events);
        let audits: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Audit(a) => Some(a),
                _ => None,
            })
            .collect();
        assert_eq!(audits.len(), 1, "{audits:?}");
        assert_eq!(audits[0].tool, "submit_plan");
        assert_eq!(audits[0].action, plan("tag:web").summary());
        assert_eq!(audits[0].outcome, Outcome::Ran { ok: true });
        let rollout: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Rollout(p) => Some(p),
                _ => None,
            })
            .collect();
        assert!(matches!(
            rollout.first(),
            Some(termon_rollout::Progress::Started { .. })
        ));
        assert_eq!(
            rollout.last(),
            Some(&&termon_rollout::Progress::Finished {
                ok: true,
                ending: termon_rollout::Ending::Completed
            })
        );
        for host in ["web-01", "web-02"] {
            let runs: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    AgentEvent::Fleet { name, run, .. } if name == host => Some(run.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(runs.first(), Some(&HostRun::Running), "{host}: {runs:?}");
            assert_eq!(
                runs.last(),
                Some(&HostRun::Done { ok: true }),
                "{host}: {runs:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_rejected_plan_runs_nothing() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        let (tools, approver, _events) = tools(&fleet, Decision::Deny);
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(!ok && text.contains("declined"), "{text}");
        assert_eq!(approver.1.lock().unwrap().len(), 1);
        assert!(fleet.ran.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_plan_on_autonomous_hosts_starts_after_the_countdown() {
        let fleet =
            FakeFleet::with(&[("web-01", Level::Autonomous), ("web-02", Level::Autonomous)]);
        // The user never answers.
        let (approver, mut asks) = crate::approvals();
        let (tx, _events) = mpsc::unbounded_channel();
        let tools = FleetTools::new(Arc::new(fleet.clone()), approver, FleetStop::new(), tx);
        let started = tokio::time::Instant::now();
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(ok, "{text}");
        assert!(started.elapsed() >= std::time::Duration::from_secs(PLAN_COUNTDOWN_SECS));
        let request = asks.try_recv().expect("the user was shown the plan");
        assert!(
            matches!(
                request.action,
                Action::RunPlan {
                    starts_in: Some(PLAN_COUNTDOWN_SECS),
                    ..
                }
            ),
            "{:?}",
            request.action
        );
        assert!(request.is_withdrawn(), "the card closes when it starts");
        assert!(!fleet.ran.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_the_countdown_runs_nothing() {
        let fleet =
            FakeFleet::with(&[("web-01", Level::Autonomous), ("web-02", Level::Autonomous)]);
        let (tools, approver, _events) = tools(&fleet, Decision::Deny);
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(!ok && text.contains("declined"), "{text}");
        assert!(matches!(
            approver.1.lock().unwrap().as_slice(),
            [Action::RunPlan {
                starts_in: Some(10),
                ..
            }]
        ));
        assert!(fleet.ran.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn termon_rejects_bad_plans_with_every_reason() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::ReadOnly)]);
        let (tools, approver, mut events) = tools(&fleet, Decision::Allow);
        let mut bad = plan("tag:web");
        bad.steps[0].rollback = Some("reboot".into());
        let (ok, text) = submit(&tools, bad).await;
        assert!(!ok, "{text}");
        assert!(text.contains("Termon rejected the plan"), "{text}");
        assert!(text.contains("web-02 is read-only"), "{text}");
        assert!(text.contains("step 1's rollback"), "{text}");
        assert!(approver.1.lock().unwrap().is_empty(), "nothing asked");
        assert!(fleet.ran.lock().unwrap().is_empty());
        assert!(drain(&mut events).iter().any(|e| matches!(
            e,
            AgentEvent::Audit(AuditEntry {
                tool: "submit_plan",
                outcome: Outcome::Forbidden,
                ..
            })
        )));
    }

    #[tokio::test(start_paused = true)]
    async fn stop_while_the_plan_waits_withdraws_it() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        let (approver, mut asks) = crate::approvals();
        let (tx, _events) = mpsc::unbounded_channel();
        let stop = FleetStop::new();
        let tools = FleetTools::new(Arc::new(fleet.clone()), approver, stop.clone(), tx);
        let running = tokio::spawn(async move { submit(&tools, plan("tag:web")).await });
        let request = asks.recv().await.expect("the user was asked");
        assert!(!request.is_withdrawn());
        stop.stop();
        let (ok, text) = running.await.unwrap();
        assert!(!ok && text.contains("Stopped by the user."), "{text}");
        assert!(request.is_withdrawn(), "the card closes");
        request.answer(Decision::Allow);
        assert!(fleet.ran.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_level_changed_during_approval_cancels_the_plan() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        let tools = tools_with(&fleet, ChangeThenAllow(fleet.clone(), Level::ReadOnly));
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(!ok && text.contains("Settings changed"), "{text}");
        assert!(fleet.ran.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn only_one_plan_runs_at_a_time() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        let (tx, _events) = mpsc::unbounded_channel();
        let stop = FleetStop::new();
        let approver = Arc::new(Answer(Decision::Allow, StdMutex::default()));
        let tools = FleetTools::new(
            Arc::new(fleet.clone()),
            Arc::new(approver),
            stop.clone(),
            tx,
        );
        let mut hangs = plan("tag:web");
        hangs.steps[0].command = "hang".into();
        let first = tools.clone();
        let running = tokio::spawn(async move { submit(&first, hangs).await });
        while fleet.ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(!ok && text.contains("already running"), "{text}");
        assert_eq!(fleet.ran.lock().unwrap().len(), 1, "the second ran nothing");
        stop.stop();
        // The report is the tool's answer, whatever it says.
        let (_, text) = running.await.unwrap();
        assert!(text.contains("stopped by the user"), "{text}");
        // The lock is free again.
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(ok, "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_session_on_the_page_waits_for_the_running_plan() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        let stop = FleetStop::new();
        let session = |stop: &FleetStop| {
            let (tx, _events) = mpsc::unbounded_channel();
            let approver = Arc::new(Answer(Decision::Allow, StdMutex::default()));
            FleetTools::new(
                Arc::new(fleet.clone()),
                Arc::new(approver),
                stop.clone(),
                tx,
            )
        };
        let (first, second) = (session(&stop), session(&stop));
        let mut hangs = plan("tag:web");
        hangs.steps[0].command = "hang".into();
        let running = tokio::spawn(async move { submit(&first, hangs).await });
        while fleet.ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // New thread: a new session, the same page (and Stop).
        let (ok, text) = submit(&second, plan("tag:web")).await;
        assert!(!ok && text.contains("already running"), "{text}");
        assert_eq!(fleet.ran.lock().unwrap().len(), 1, "the second ran nothing");
        stop.stop();
        running.await.unwrap();
        let (ok, text) = submit(&second, plan("tag:web")).await;
        assert!(ok, "{text}");
    }

    fn audits(events: &[AgentEvent]) -> Vec<&AuditEntry> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Audit(a) => Some(a),
                _ => None,
            })
            .collect()
    }

    fn rollout(events: &[AgentEvent]) -> Vec<&termon_rollout::Progress> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Rollout(p) => Some(p),
                _ => None,
            })
            .collect()
    }

    /// The next `submit_plan` audit whose outcome isn't `Denied`.
    async fn plan_audit(
        events: &mut mpsc::UnboundedReceiver<AgentEvent>,
    ) -> (AuditEntry, Vec<AgentEvent>) {
        let mut seen = Vec::new();
        loop {
            let event = events.recv().await.expect("the events end with the audit");
            if let AgentEvent::Audit(a) = &event
                && a.tool == "submit_plan"
                && a.outcome != Outcome::Denied
            {
                return (a.clone(), seen);
            }
            seen.push(event);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_call_finishes_its_batch_then_audits_the_report() {
        use Level::*;
        let fleet = FakeFleet::with(&[
            ("web-01", Ask),
            ("web-02", Ask),
            ("web-03", Ask),
            ("web-04", Ask),
        ]);
        let (tools, _, mut events) = tools(&fleet, Decision::Allow);
        let mut slow = plan("tag:web");
        slow.steps[0].command = "slow".into();
        let first = tools.clone();
        let call = tokio::spawn(async move { submit(&first, slow).await });
        while fleet.ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        // The turn ends mid-canary: the call is dropped.
        call.abort();
        assert!(call.await.unwrap_err().is_cancelled());
        // A second plan waits for the first to end, and that's audited.
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(!ok && text.contains("already running"), "{text}");
        let busy = audits(&drain(&mut events))
            .into_iter()
            .find(|a| a.tool == "submit_plan")
            .cloned()
            .expect("the refusal is audited");
        assert_eq!(busy.outcome, Outcome::Denied);
        assert_eq!(busy.action, plan("tag:web").summary());
        assert_eq!(busy.output.as_deref(), Some(BUSY));

        let (audit, before) = plan_audit(&mut events).await;
        assert_eq!(audit.outcome, Outcome::Ran { ok: false });
        let report = audit.output.unwrap();
        assert!(
            report.contains("stopped after the current batch because the turn ended"),
            "{report}"
        );
        assert!(report.contains("- web-01: done"), "{report}");
        // The plan is recorded too, though its call was dropped.
        let plan_record = fleet
            .records
            .lock()
            .unwrap()
            .iter()
            .rfind(|r| r.kind == RecordKind::Plan)
            .cloned()
            .expect("the plan is recorded");
        assert_eq!(plan_record.outcome, RecordOutcome::Failed);
        assert_eq!(plan_record.output.as_deref(), Some(report.as_str()));
        assert_eq!(
            rollout(&before).last(),
            Some(&&termon_rollout::Progress::Finished {
                ok: false,
                ending: termon_rollout::Ending::WoundDown
            }),
            "every event reached the UI before the audit"
        );
        let ran: Vec<_> = fleet
            .ran
            .lock()
            .unwrap()
            .iter()
            .map(|(h, _)| h.clone())
            .collect();
        assert!(
            ran.iter().all(|h| h == "web-01"),
            "later batches never ran: {ran:?}"
        );
        // It ended: the lock is free.
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(ok, "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_level_changed_while_the_plan_runs_stops_it_before_the_next_batch() {
        use Level::*;
        let fleet = FakeFleet::with(&[("web-01", Ask), ("web-02", Ask), ("web-03", Ask)]);
        fleet.on_first_run(|f| f.set_level("web-03", ReadOnly));
        let (tools, _, mut events) = tools(&fleet, Decision::Allow);
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(ok, "the report is the answer: {text}");
        assert!(
            text.starts_with(
                "Plan “Reload nginx”: stopped before batch 1 because a host's level changed in \
                 Settings; earlier batches stay changed."
            ),
            "{text}"
        );
        assert!(text.contains("- web-02: not started"), "{text}");
        let ran = fleet.ran.lock().unwrap().clone();
        assert!(ran.iter().all(|(h, _)| h == "web-01"), "{ran:?}");
        let events = drain(&mut events);
        assert_eq!(
            rollout(&events).last(),
            Some(&&termon_rollout::Progress::Finished {
                ok: false,
                ending: termon_rollout::Ending::SettingsChanged { batch: 1 }
            })
        );

        // Ask and Autonomous are both fine.
        let fleet = FakeFleet::with(&[("web-01", Ask), ("web-02", Ask), ("web-03", Ask)]);
        fleet.on_first_run(|f| f.set_level("web-03", Autonomous));
        let (tools, _, _events) = self::tools(&fleet, Decision::Allow);
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(ok && text.contains("done on all 3 hosts"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_plan_whose_engine_panics_still_ends_in_the_ui_and_the_audit() {
        use Level::*;
        let fleet = FakeFleet::with(&[("web-01", Ask), ("web-02", Ask), ("web-03", Ask)]);
        // Checking the next batch's hosts hits a Termon bug.
        fleet.on_first_run(|f| f.explode.store(true, std::sync::atomic::Ordering::SeqCst));
        let (tools, _, mut events) = tools(&fleet, Decision::Allow);
        let (_, text) = submit(&tools, plan("tag:web")).await;
        assert!(text.contains("internal error"), "{text}");
        let events = drain(&mut events);
        assert!(matches!(
            rollout(&events).last(),
            Some(termon_rollout::Progress::Finished { ok: false, .. })
        ));
        let audits = audits(&events);
        assert_eq!(audits.len(), 1, "{audits:?}");
        assert_eq!(audits[0].outcome, Outcome::Failed);
        // The lock is free again.
        fleet
            .explode
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(ok, "{text}");
    }

    /// Presses Stop, then allows: Stop lands while the question is answered.
    struct StopThenAllow(FleetStop);

    impl Approver for StopThenAllow {
        fn approve(&self, _: Action) -> BoxFuture<Decision> {
            let stop = self.0.clone();
            Box::pin(async move {
                stop.stop();
                Decision::Allow
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stop_after_approval_runs_nothing() {
        use Level::*;
        // While the plan is reviewed again after the user's answer.
        let fleet = FakeFleet::with(&[("web-01", Ask), ("web-02", Ask)]);
        let stop = FleetStop::new();
        *fleet.stop_on_resolve.lock().unwrap() = Some((2, stop.clone()));
        let (tx, mut events) = mpsc::unbounded_channel();
        let approver = Arc::new(Answer(Decision::Allow, StdMutex::default()));
        let tools = FleetTools::new(Arc::new(fleet.clone()), Arc::new(approver), stop, tx);
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(!ok && text.contains("Stopped by the user."), "{text}");
        assert!(fleet.ran.lock().unwrap().is_empty());
        let events = drain(&mut events);
        assert!(rollout(&events).is_empty(), "no rollout started");
        assert_eq!(audits(&events)[0].outcome, Outcome::Denied);

        // As the answer comes in.
        let fleet = FakeFleet::with(&[("web-01", Ask), ("web-02", Ask)]);
        let stop = FleetStop::new();
        let (tx, _events) = mpsc::unbounded_channel();
        let tools = FleetTools::new(
            Arc::new(fleet.clone()),
            Arc::new(StopThenAllow(stop.clone())),
            stop,
            tx,
        );
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(!ok && text.contains("Stopped by the user."), "{text}");
        assert!(fleet.ran.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn ask_and_autonomous_hosts_together_wait_for_the_user() {
        use Level::*;
        let fleet = FakeFleet::with(&[("web-01", Autonomous), ("web-02", Ask)]);
        let (tools, approver, _events) = tools(&fleet, Decision::Allow);
        let (ok, text) = submit(&tools, plan("tag:web")).await;
        assert!(ok, "{text}");
        assert!(matches!(
            approver.1.lock().unwrap().as_slice(),
            [Action::RunPlan {
                starts_in: None,
                ..
            }]
        ));
    }

    /// Allows, after changing the fleet with `.1`, as the user changing
    /// Settings while the card is open.
    struct EditThenAllow(Arc<FakeFleet>, fn(&FakeFleet));

    impl Approver for EditThenAllow {
        fn approve(&self, _: Action) -> BoxFuture<Decision> {
            (self.1)(&self.0);
            Box::pin(async { Decision::Allow })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_rename_or_a_new_forbidden_pattern_during_approval_cancels_the_plan() {
        use Level::*;
        let edits: [fn(&FakeFleet); 2] = [
            |f| {
                f.renamed
                    .lock()
                    .unwrap()
                    .insert("web-02".into(), "shop-02".into());
            },
            |f| {
                f.extra_forbidden
                    .lock()
                    .unwrap()
                    .push("systemctl reload".into())
            },
        ];
        for edit in edits {
            let fleet = FakeFleet::with(&[("web-01", Ask), ("web-02", Ask)]);
            let tools = tools_with(&fleet, EditThenAllow(fleet.clone(), edit));
            let (ok, text) = submit(&tools, plan("tag:web")).await;
            assert!(!ok && text.contains("Settings changed"), "{text}");
            assert!(fleet.ran.lock().unwrap().is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_set_to_ask_during_the_countdown_cancels_the_plan() {
        use Level::*;
        let fleet = FakeFleet::with(&[("web-01", Autonomous), ("web-02", Autonomous)]);
        let (approver, mut asks) = crate::approvals();
        let (tx, _events) = mpsc::unbounded_channel();
        let tools = FleetTools::new(Arc::new(fleet.clone()), approver, FleetStop::new(), tx);
        let running = tokio::spawn(async move { submit(&tools, plan("tag:web")).await });
        let request = asks.recv().await.expect("the countdown card");
        fleet.set_level("web-02", Ask);
        let (ok, text) = running.await.unwrap();
        assert!(!ok && text.contains("Settings changed"), "{text}");
        assert!(request.is_withdrawn());
        assert!(fleet.ran.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn stop_during_the_countdown_runs_nothing() {
        let fleet =
            FakeFleet::with(&[("web-01", Level::Autonomous), ("web-02", Level::Autonomous)]);
        let (approver, mut asks) = crate::approvals();
        let (tx, _events) = mpsc::unbounded_channel();
        let stop = FleetStop::new();
        let tools = FleetTools::new(Arc::new(fleet.clone()), approver, stop.clone(), tx);
        let running = tokio::spawn(async move { submit(&tools, plan("tag:web")).await });
        let request = asks.recv().await.expect("the countdown card");
        tokio::time::sleep(std::time::Duration::from_secs(PLAN_COUNTDOWN_SECS - 1)).await;
        stop.stop();
        let (ok, text) = running.await.unwrap();
        assert!(!ok && text.contains("Stopped by the user."), "{text}");
        assert!(request.is_withdrawn());
        // Well past the countdown, still nothing.
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        assert!(fleet.ran.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn the_plan_summary_is_audited_plain() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask)]);
        let (tools, _, mut events) = tools(&fleet, Decision::Allow);
        let mut bad = plan("web-01");
        bad.title = "Reload\u{202e}nginx".into();
        let (ok, _) = submit(&tools, bad.clone()).await;
        assert!(!ok);
        let events = drain(&mut events);
        let audits = audits(&events);
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].action, "run plan “Reloadnginx” on `web-01`");
        assert_eq!(audits[0].action, bad.summary());
    }

    fn records(fleet: &FakeFleet) -> Vec<FleetRecord> {
        fleet.records.lock().unwrap().clone()
    }

    fn on(id: &str) -> Option<(String, String)> {
        Some((id.to_owned(), id.to_owned()))
    }

    #[tokio::test]
    async fn fleet_run_records_each_host() {
        use Level::*;
        let fleet = FakeFleet::with(&[("web-01", Ask), ("web-02", Ask), ("db-01", Ask)]);
        let (tools, _, _events) = tools(&fleet, Decision::Deny);
        let (ok, text) = run(&tools, "all", "uptime").await;
        assert!(ok, "{text}");
        let records = records(&fleet);
        assert_eq!(records.len(), 3, "{records:?}");
        for host in ["web-01", "web-02"] {
            let r = records.iter().find(|r| r.host == on(host)).unwrap();
            assert_eq!(r.kind, RecordKind::Run);
            assert_eq!(r.command, "uptime");
            assert_eq!(r.outcome, RecordOutcome::Ok);
            assert_eq!(r.exit_status, Some(0));
            assert!(
                r.output
                    .as_deref()
                    .unwrap()
                    .contains(&format!("{host}: uptime")),
                "{r:?}"
            );
        }
        let db = records.iter().find(|r| r.host == on("db-01")).unwrap();
        assert_eq!(db.outcome, RecordOutcome::Failed);
        assert_eq!(db.exit_status, None);
        assert_eq!(
            db.output.as_deref(),
            Some("needs sign-in: unknown host key")
        );
    }

    #[tokio::test]
    async fn refusals_and_denials_are_recorded() {
        let fleet = FakeFleet::with(&[("web-01", Level::Ask)]);
        let (tools, _, _events) = tools(&fleet, Decision::Deny);
        let (ok, _) = run(&tools, "web-01", "helm uninstall shop").await;
        assert!(!ok);
        let (ok, _) = run(&tools, "web-01", "systemctl restart nginx").await;
        assert!(!ok);
        let records = records(&fleet);
        assert_eq!(records.len(), 2, "{records:?}");
        assert_eq!(records[0].host, None);
        assert_eq!(records[0].kind, RecordKind::Run);
        assert_eq!(records[0].command, "helm uninstall shop");
        assert_eq!(records[0].outcome, RecordOutcome::Refused);
        assert!(records[0].output.as_deref().is_some_and(|o| !o.is_empty()));
        assert_eq!(records[1].host, on("web-01"));
        assert_eq!(records[1].command, "systemctl restart nginx");
        assert_eq!(records[1].outcome, RecordOutcome::Denied);
    }

    #[tokio::test]
    async fn reads_and_listings_are_recorded() {
        let fleet = FakeFleet::with(&[("web-01", Level::Autonomous)]);
        let (tools, _, _events) = tools(&fleet, Decision::Deny);
        let (ok, _) = read(&tools, "web-01", "/etc/hosts").await;
        assert!(ok);
        let (ok, _) = read(&tools, "web-01", "/missing").await;
        assert!(!ok);
        let listed = tools
            .fleet_list_dir(Parameters(HostPathParams {
                host: "web-01".into(),
                path: "/etc".into(),
            }))
            .await
            .unwrap();
        assert_ne!(listed.is_error, Some(true));
        let records = records(&fleet);
        assert_eq!(records.len(), 3, "{records:?}");
        assert_eq!(
            records[0],
            FleetRecord {
                host: on("web-01"),
                kind: RecordKind::Read,
                command: "/etc/hosts".into(),
                exit_status: None,
                // What was read is never kept: only how much.
                output: Some("read 17 bytes".into()),
                outcome: RecordOutcome::Ok,
            }
        );
        assert_eq!(records[1].kind, RecordKind::Read);
        assert_eq!(records[1].command, "/missing");
        assert_eq!(records[1].output.as_deref(), Some("No such file."));
        assert_eq!(records[1].outcome, RecordOutcome::Failed);
        assert_eq!(records[2].kind, RecordKind::List);
        assert_eq!(records[2].command, "/etc");
        assert_eq!(records[2].output.as_deref(), Some("2 entries"));
        assert_eq!(records[2].outcome, RecordOutcome::Ok);
    }

    /// Waits (up to 2 s) until `fleet` has `n` records, then a little
    /// longer, and returns them.
    async fn settled(fleet: &FakeFleet, n: usize) -> Vec<FleetRecord> {
        let wait = async {
            while records(fleet).len() < n {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), wait).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        records(fleet)
    }

    #[tokio::test]
    async fn a_dropped_fleet_run_still_records_every_host_once() {
        use RecordOutcome::{Interrupted, Ok as Fine};
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        fleet.hung.lock().unwrap().push("web-02".into());
        let (tools, _, _events) = tools(&fleet, Decision::Deny);
        let running = tokio::spawn(async move { run(&tools, "all", "uptime").await });
        // web-01 finishes; web-02 never does. Then the call is dropped (the
        // turn was cancelled), as if Claude Code went away.
        let wait = async {
            while fleet.ran.lock().unwrap().len() < 2 || records(&fleet).is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), wait).await;
        running.abort();
        let records = settled(&fleet, 2).await;
        assert_eq!(records.len(), 2, "{records:?}");
        assert_eq!(on_host(&records, "web-01"), [(RecordKind::Run, Fine)]);
        assert_eq!(
            on_host(&records, "web-02"),
            [(RecordKind::Run, Interrupted)]
        );
    }

    #[tokio::test]
    async fn stop_records_each_unfinished_host_once() {
        use RecordOutcome::{Interrupted, Ok as Fine};
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        fleet.hung.lock().unwrap().push("web-02".into());
        let stop = FleetStop::new();
        let (tx, _events) = mpsc::unbounded_channel();
        let approver = Arc::new(Answer(Decision::Deny, StdMutex::default()));
        let tools = FleetTools::new(
            Arc::new(fleet.clone()),
            Arc::new(approver),
            stop.clone(),
            tx,
        );
        let running = tokio::spawn(async move { run(&tools, "all", "uptime").await });
        let wait = async {
            while fleet.ran.lock().unwrap().len() < 2 || records(&fleet).is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), wait)
            .await
            .expect("web-01 is recorded as soon as it's done");
        stop.stop();
        let (_, text) = running.await.unwrap();
        assert!(
            text.contains("## web-02 (root@web-02)\ninterrupted"),
            "{text}"
        );
        // Written by the time the tool answers.
        let now = records(&fleet);
        assert_eq!(now.len(), 2, "{now:?}");
        let records = settled(&fleet, 3).await;
        assert_eq!(on_host(&records, "web-01"), [(RecordKind::Run, Fine)]);
        assert_eq!(
            on_host(&records, "web-02"),
            [(RecordKind::Run, Interrupted)]
        );
    }

    #[tokio::test]
    async fn a_dropped_read_or_listing_is_recorded_as_interrupted() {
        let fleet = FakeFleet::with(&[("web-01", Level::Autonomous)]);
        let (tools, _, _events) = tools(&fleet, Decision::Deny);
        let short = std::time::Duration::from_millis(50);
        let read = read(&tools, "web-01", "/hang");
        assert!(tokio::time::timeout(short, read).await.is_err());
        let list = tools.fleet_list_dir(Parameters(HostPathParams {
            host: "web-01".into(),
            path: "/hang".into(),
        }));
        assert!(tokio::time::timeout(short, list).await.is_err());
        let records = records(&fleet);
        let got: Vec<_> = records
            .iter()
            .map(|r| (r.kind, r.command.as_str(), r.outcome))
            .collect();
        assert_eq!(
            got,
            [
                (RecordKind::Read, "/hang", RecordOutcome::Interrupted),
                (RecordKind::List, "/hang", RecordOutcome::Interrupted),
            ]
        );
        assert!(records.iter().all(|r| r.host == on("web-01")));
    }

    /// `(kind, outcome)` of each record on `host`, in order.
    fn on_host(records: &[FleetRecord], host: &str) -> Vec<(RecordKind, RecordOutcome)> {
        records
            .iter()
            .filter(|r| r.host == on(host))
            .map(|r| (r.kind, r.outcome))
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_plan_records_every_command_and_itself() {
        use RecordKind::*;
        use RecordOutcome::{Failed, Interrupted, Ok as Fine, Refused};
        let waits = || {
            let mut p = plan("tag:web");
            p.strategy.wait_after_canary_secs = Some(1);
            p
        };
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        let (tools, approver, _events) = tools(&fleet, Decision::Allow);
        let (ok, report) = submit(&tools, waits()).await;
        assert!(ok, "{report}");
        let asked = approver.1.lock().unwrap().clone();
        let [Action::RunPlan { review, .. }] = asked.as_slice() else {
            panic!("asked once")
        };
        let canary = review.batches[0][0].name.clone();
        let other = review.batches[1][0].name.clone();
        let records = records(&fleet);
        assert_eq!(
            on_host(&records, &canary),
            [(Step, Fine), (Check, Fine), (Verify, Fine), (Verify, Fine)]
        );
        assert_eq!(
            on_host(&records, &other),
            [(Step, Fine), (Check, Fine), (Verify, Fine)]
        );
        let step = records.iter().find(|r| r.kind == Step).unwrap();
        assert_eq!(step.command, "systemctl reload nginx");
        assert_eq!(step.exit_status, Some(0));
        assert_eq!(
            records.last(),
            Some(&FleetRecord {
                host: None,
                kind: Plan,
                command: waits().summary(),
                exit_status: None,
                output: Some(report),
                outcome: Fine,
            })
        );

        // A failing check rolls back, and the plan failed.
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        fleet
            .fails
            .lock()
            .unwrap()
            .push("systemctl is-active broken".into());
        let (tools, _, _events) = self::tools(&fleet, Decision::Allow);
        let mut broken = plan("tag:web");
        broken.steps[0].check.command = "systemctl is-active broken".into();
        submit(&tools, broken).await;
        let records = self::records(&fleet);
        let first = records[0].host.clone().unwrap().1;
        assert_eq!(
            on_host(&records, &first),
            [(Step, Fine), (Check, Failed), (Rollback, Fine)]
        );
        assert_eq!(
            records.last().map(|r| (r.kind, r.outcome)),
            Some((Plan, Failed))
        );

        // A rejected plan: one record, with the reasons.
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::ReadOnly)]);
        let (tools, _, _events) = self::tools(&fleet, Decision::Allow);
        submit(&tools, plan("tag:web")).await;
        let records = self::records(&fleet);
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!((records[0].kind, records[0].outcome), (Plan, Refused));
        assert_eq!(records[0].host, None);
        assert!(
            records[0]
                .output
                .as_deref()
                .unwrap()
                .contains("web-02 is read-only"),
            "{records:?}"
        );

        // Stop mid-step: that step is interrupted, and so is the plan.
        let fleet = FakeFleet::with(&[("web-01", Level::Ask), ("web-02", Level::Ask)]);
        let (tx, _events) = mpsc::unbounded_channel();
        let stop = FleetStop::new();
        let approver = Arc::new(Answer(Decision::Allow, StdMutex::default()));
        let tools = FleetTools::new(
            Arc::new(fleet.clone()),
            Arc::new(approver),
            stop.clone(),
            tx,
        );
        let mut hangs = plan("tag:web");
        hangs.steps[0].command = "hang".into();
        let running = tokio::spawn(async move { submit(&tools, hangs).await });
        while fleet.ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        stop.stop();
        running.await.unwrap();
        let records = self::records(&fleet);
        assert_eq!(records.len(), 2, "{records:?}");
        assert_eq!(records[0].kind, Step);
        assert_eq!(records[0].command, "hang");
        assert_eq!(records[0].outcome, Interrupted);
        assert!(records[0].host.is_some());
        assert_eq!((records[1].kind, records[1].outcome), (Plan, Interrupted));
    }
}
