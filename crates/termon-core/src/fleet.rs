//! The fleet agent's backend: Termon's saved hosts, reached over
//! connections of their own that never ask the user anything.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use termon_agent::{
    BoxFuture, CommandResult, DirEntry, FleetBackend, FleetHost, Level, Levels, PlanView, Target,
};
use termon_fleet::{HostGroupInfo, HostInfo};
use termon_hosts::{HostId, HostOs};
use termon_settings::{AgentSettings, HostAccess};
use termon_ssh::{Connection, SshError};

use crate::fleet_jobs::JobRecorder;
use crate::{AppCore, EntryKind, JobId, RemoteFiles, RemotePath, SessionService, SftpError};

/// How long one fleet command may run.
pub const FLEET_COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
/// The most output of one fleet command per host.
pub const FLEET_OUTPUT_LIMIT: usize = 64 * 1024;
const FILES_TIMEOUT: Duration = Duration::from_secs(15);

/// The fleet levels Settings → AI agent describes.
pub fn fleet_levels(settings: &AgentSettings) -> Levels {
    let level = |access: &HostAccess| match access {
        HostAccess::Off => Level::Off,
        HostAccess::ReadOnly => Level::ReadOnly,
        HostAccess::Full => Level::Ask,
        HostAccess::Autonomous => Level::Autonomous,
    };
    Levels {
        hosts: settings
            .hosts
            .iter()
            .map(|(id, access)| (id.clone(), level(access)))
            .collect(),
        tags: settings
            .tags
            .iter()
            .map(|(tag, access)| (tag.to_lowercase(), level(access)))
            .collect(),
    }
}

/// What the fleet may touch and how plans run, from Settings → AI agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FleetRules {
    pub levels: Levels,
    /// The user's own forbidden patterns.
    pub forbidden: Vec<String>,
    pub limits: termon_rollout::Limits,
}

/// The fleet rules Settings → AI agent describes.
pub fn fleet_rules(settings: &AgentSettings) -> FleetRules {
    FleetRules {
        levels: fleet_levels(settings),
        forbidden: settings.fleet_forbidden.clone(),
        limits: termon_rollout::Limits {
            max_batch: settings.fleet_max_batch.clamp(1, termon_rollout::MAX_BATCH),
            canary_wait_secs: settings
                .fleet_canary_wait_secs
                .min(termon_rollout::MAX_WAIT_SECS),
        },
    }
}

/// One host's connection, opened on first use, one attempt at a time.
#[derive(Default)]
struct Slot {
    connection: Option<Arc<Connection>>,
    files: Option<RemoteFiles>,
}

/// [`FleetBackend`] over Termon's saved hosts. Each one is a fleet job:
/// what its tools do is kept in the job's audit. Connections close, and the
/// job ends, when the last clone is dropped (the thread ended).
#[derive(Clone)]
pub struct FleetServers {
    core: AppCore,
    sessions: SessionService,
    /// Levels, forbidden patterns and plan limits; Settings may change
    /// them while a thread runs.
    rules: Arc<RwLock<FleetRules>>,
    /// The thread's scope: every target is read within it.
    scope: Target,
    slots: Arc<Mutex<HashMap<HostId, Arc<tokio::sync::Mutex<Slot>>>>>,
    /// Why a host couldn't be reached last time, by host id.
    problems: Arc<Mutex<HashMap<String, String>>>,
    recorder: JobRecorder,
    /// A health check: every host is at most [`Level::ReadOnly`], whatever
    /// the rules say (now or after [`set_rules`](Self::set_rules)), and
    /// plans are refused.
    read_only: bool,
    /// Bypass permissions, for this thread: hosts at [`Level::Ask`] act as
    /// [`Level::Autonomous`]. Off and Read-only stay as they are, and a
    /// health check stays read-only.
    bypass: Arc<std::sync::atomic::AtomicBool>,
}

impl FleetServers {
    pub(crate) fn new(
        core: AppCore,
        rules: FleetRules,
        scope: Target,
        kind: crate::JobKind,
    ) -> Self {
        let recorder = JobRecorder::start(
            &core,
            termon_storage::NewJob {
                title: "Fleet thread".into(),
                scope: scope_text(&scope),
                kind,
            },
        );
        Self {
            recorder,
            read_only: kind == crate::JobKind::Health,
            sessions: core.sessions(),
            core,
            rules: Arc::new(RwLock::new(rules)),
            scope,
            slots: Arc::default(),
            problems: Arc::default(),
            bypass: Arc::default(),
        }
    }

    /// Turns Bypass permissions on or off for this thread, from the next
    /// resolve, check and plan review on; commands already running finish.
    pub fn set_bypass(&self, on: bool) {
        let was = self.bypass.swap(on, std::sync::atomic::Ordering::SeqCst);
        // The job remembers it was on, even if it's turned off again.
        if on && !was {
            self.recorder.mark_bypass();
        }
    }

    /// Whether Bypass permissions is on.
    pub fn bypass(&self) -> bool {
        self.bypass.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The thread's job, once it's stored; `None` if it couldn't be (its
    /// audit isn't kept then).
    pub async fn job_id(&self) -> Option<JobId> {
        self.recorder.job_id().await
    }

    /// Saves (or replaces) the thread's report through its job's writer:
    /// queued now, it's written before the job ends, even if the thread
    /// ends right after (an empty job would otherwise be deleted first).
    pub fn save_report(
        &self,
        report_md: &str,
    ) -> impl Future<Output = Result<(), crate::CoreError>> + use<> {
        self.recorder.save_report(report_md)
    }

    /// New rules, from now on: the next resolve, check and plan review
    /// use them; commands already running finish. A health check stays
    /// read-only.
    pub fn set_rules(&self, rules: FleetRules) {
        *self.rules.write().unwrap() = rules;
    }

    /// Runs `future` on the core's runtime, where the database and the
    /// connections live, whoever awaits it. Dropping the returned future
    /// (the user stopped, or a timeout) aborts it, and with it any command
    /// it was running.
    fn on_core<T: Send + 'static>(
        &self,
        future: impl Future<Output = Result<T, String>> + Send + 'static,
    ) -> BoxFuture<Result<T, String>> {
        let task = AbortOnDrop(self.core.runtime().spawn(future));
        Box::pin(async move {
            let mut task = task;
            (&mut task.0)
                .await
                .unwrap_or_else(|_| Err("Termon is shutting down.".to_owned()))
        })
    }

    fn slot(&self, id: HostId) -> Arc<tokio::sync::Mutex<Slot>> {
        self.slots.lock().unwrap().entry(id).or_default().clone()
    }

    /// The host's connection, opening it if there's none or it closed.
    async fn connection(&self, host: &str) -> Result<Arc<Connection>, String> {
        let id = host_id(host)?;
        let slot = self.slot(id);
        let mut slot = slot.lock().await;
        self.connect(id, &mut slot).await
    }

    /// `slot`'s connection, reconnecting if there's none or it closed (its
    /// SFTP goes with it). Records why when it can't.
    async fn connect(&self, id: HostId, slot: &mut Slot) -> Result<Arc<Connection>, String> {
        if let Some(connection) = slot.connection.as_ref().filter(|c| !c.is_closed()) {
            return Ok(connection.clone());
        }
        slot.connection = None;
        slot.files = None;
        match self.sessions.connect_quietly(id).await {
            Ok(connection) => {
                let connection = Arc::new(connection);
                self.problems.lock().unwrap().remove(&id.to_string());
                slot.connection = Some(connection.clone());
                Ok(connection)
            }
            Err(why) => {
                self.problems
                    .lock()
                    .unwrap()
                    .insert(id.to_string(), why.clone());
                Err(why)
            }
        }
    }

    /// The host's SFTP on its current connection, opened on first use.
    /// The host's lock is held throughout, so the SFTP always belongs to
    /// the connection it's stored with; commands on that host wait for it
    /// (at most [`FILES_TIMEOUT`] longer).
    async fn files(&self, host: &str) -> Result<RemoteFiles, String> {
        let id = host_id(host)?;
        let slot = self.slot(id);
        let mut slot = slot.lock().await;
        let connection = self.connect(id, &mut slot).await?;
        if let Some(files) = &slot.files {
            return Ok(files.clone());
        }
        let core = self.core.clone();
        let open = async move {
            match connection.open_sftp().await {
                Ok(stream) => termon_sftp::RemoteFs::start(stream)
                    .await
                    .map(|fs| RemoteFiles::new(fs, core)),
                Err(SshError::ChannelRefused) => Err(SftpError::Unavailable),
                Err(_) => Err(SftpError::Closed),
            }
        };
        let files = tokio::time::timeout(FILES_TIMEOUT, open)
            .await
            .unwrap_or(Err(SftpError::Timeout))
            .map_err(|e| e.to_string())?;
        slot.files = Some(files.clone());
        Ok(files)
    }
}

/// Aborts the task when dropped.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What Claude is told when a command ran out of time. The server was
/// asked to end it, which not every server does.
pub(crate) fn timed_out(limit: Duration) -> String {
    format!(
        "The command didn’t finish within {} seconds; Termon asked the server to stop it \
         and closed the channel.",
        limit.as_secs()
    )
}

/// `scope` as the user would type it: `all`, `tag:web`, `group:Prod`,
/// `host:db-01`, or
/// several of these separated by commas.
fn scope_text(scope: &Target) -> String {
    match scope {
        Target::All => "all".into(),
        Target::Tag(tag) => format!("tag:{tag}"),
        Target::Host(host) => format!("host:{host}"),
        Target::Group(group) => format!("group:{group}"),
        Target::Any(targets) => targets
            .iter()
            .map(scope_text)
            .collect::<Vec<_>>()
            .join(", "),
    }
}

fn host_id(host: &str) -> Result<HostId, String> {
    uuid::Uuid::parse_str(host)
        .map(HostId::from_uuid)
        .map_err(|_| format!("“{host}” isn’t a host id."))
}

fn lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn absolute(path: &str) -> Result<RemotePath, String> {
    RemotePath::parse(path).ok_or_else(|| format!("“{path}” isn’t an absolute path."))
}

impl FleetServers {
    /// The hosts `target` names within the thread's scope, at `levels`
    /// (at most read-only in a health check).
    async fn hosts_at(&self, target: &Target, levels: &Levels) -> Result<Vec<FleetHost>, String> {
        let catalog = self
            .core
            .hosts()
            .catalog()
            .await
            .map_err(|e| e.to_string())?;
        let hosts = catalog.hosts;
        let infos: Vec<HostInfo> = hosts
            .iter()
            .map(|h| HostInfo {
                id: h.id.to_string(),
                name: h.name.clone(),
                tags: h.tags.clone(),
                group: h
                    .group_id
                    .and_then(|id| catalog.groups.iter().find(|g| g.id == id))
                    .map(|g| HostGroupInfo {
                        id: g.id.to_string(),
                        name: g.name.clone(),
                    }),
            })
            .collect();
        let problems = self.problems.lock().unwrap().clone();
        // Hosts outside the thread's scope are as if they were Off.
        let in_scope: std::collections::HashSet<&str> =
            termon_fleet::resolve(&self.scope, &infos, levels)
                .into_iter()
                .map(|(info, _)| info.id.as_str())
                .collect();
        Ok(termon_fleet::resolve(target, &infos, levels)
            .into_iter()
            .filter(|(info, _)| in_scope.contains(info.id.as_str()))
            .filter_map(|(info, level)| {
                let host = hosts.iter().find(|h| h.id.to_string() == info.id)?;
                Some(FleetHost {
                    id: info.id.clone(),
                    name: info.name.clone(),
                    address: host.address(),
                    os: (host.os != HostOs::Unknown).then(|| format!("{:?}", host.os)),
                    tags: info.tags.clone(),
                    level: if self.read_only {
                        level.min(Level::ReadOnly)
                    } else if level == Level::Ask && self.bypass() {
                        Level::Autonomous
                    } else {
                        level
                    },
                    problem: problems.get(&info.id).cloned(),
                })
            })
            .collect())
    }
}

impl FleetBackend for FleetServers {
    fn resolve(&self, target: Target) -> BoxFuture<Result<Vec<FleetHost>, String>> {
        let this = self.clone();
        self.on_core(async move {
            let levels = this.rules.read().unwrap().levels.clone();
            this.hosts_at(&target, &levels).await
        })
    }

    /// Levels, limits and patterns from one reading of the rules, so a
    /// plan is never reviewed against half old, half new Settings.
    fn plan_view(&self, target: Target) -> BoxFuture<Result<PlanView, String>> {
        let rules = self.rules.read().unwrap().clone();
        let this = self.clone();
        self.on_core(async move {
            Ok(PlanView {
                hosts: this.hosts_at(&target, &rules.levels).await?,
                limits: rules.limits,
                forbidden: rules.forbidden,
            })
        })
    }

    fn run(&self, host: String, command: String) -> BoxFuture<Result<CommandResult, String>> {
        let this = self.clone();
        self.on_core(async move {
            let connection = this.connection(&host).await?;
            let run = connection.run_command(&command, FLEET_OUTPUT_LIMIT);
            match tokio::time::timeout(FLEET_COMMAND_TIMEOUT, run).await {
                Ok(Ok(out)) => Ok(CommandResult {
                    status: out.status,
                    stdout: lossy(out.stdout),
                    stderr: lossy(out.stderr),
                    truncated: out.truncated,
                }),
                Ok(Err(error)) => Err(format!("The command didn’t run: {error}.")),
                Err(_) => Err(timed_out(FLEET_COMMAND_TIMEOUT)),
            }
        })
    }

    fn read_file(
        &self,
        host: String,
        path: String,
        limit: usize,
    ) -> BoxFuture<Result<Option<String>, String>> {
        let this = self.clone();
        self.on_core(async move {
            let file = absolute(&path)?;
            let files = this.files(&host).await?;
            match files.read_text_within(file, limit as u64).await {
                Ok(file) => Ok(Some(file.text)),
                Err(SftpError::NotFound) => Ok(None),
                Err(error) => Err(error.to_string()),
            }
        })
    }

    fn list_dir(&self, host: String, path: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
        let this = self.clone();
        self.on_core(async move {
            let dir = absolute(&path)?;
            let entries = this
                .files(&host)
                .await?
                .list(dir)
                .await
                .map_err(|e| e.to_string())?;
            Ok(entries
                .into_iter()
                .map(|entry| DirEntry {
                    is_dir: entry.kind == EntryKind::Folder,
                    size: (entry.kind == EntryKind::File).then_some(entry.size),
                    name: entry.name,
                })
                .collect())
        })
    }

    fn forbidden_patterns(&self) -> Vec<String> {
        self.rules.read().unwrap().forbidden.clone()
    }

    fn plan_limits(&self) -> termon_rollout::Limits {
        self.rules.read().unwrap().limits
    }

    fn record(&self, record: termon_agent::FleetRecord) {
        self.recorder.record(record);
    }

    fn read_only(&self) -> bool {
        self.read_only
    }
}

#[cfg(test)]
mod tests {
    use termon_fleet::Target;

    #[test]
    fn scope_text_names_groups() {
        let scope = Target::parse("group:Prod, tag:web, host:db").unwrap();
        assert_eq!(super::scope_text(&scope), "group:Prod, tag:web, host:db");
    }

    #[test]
    fn a_timeout_says_the_server_was_asked_not_that_it_stopped() {
        let text = super::timed_out(std::time::Duration::from_secs(120));
        assert_eq!(
            text,
            "The command didn’t finish within 120 seconds; Termon asked the server to stop it \
             and closed the channel."
        );
    }
}
