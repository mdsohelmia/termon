//! The AI agent's reach into a server: [`ServerTools`] runs the agent's
//! `termon` tools on a tab's connection. What may run is decided before
//! this, by `termon_agent`'s gate and the user.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use termon_agent::{
    AgentClient, AgentConfig, AgentError, AgentEvent, AgentSession, Approver, Backend, BoxFuture,
    CommandResult, DirEntry, Policy, ServerFacts, SessionSetup, SessionTools,
};
use termon_hosts::HostId;
use termon_secrets::{Secret, SecretSlot};
use termon_settings::{AgentProvider, AgentSettings};

use crate::{
    AppCore, CommandError, CoreError, EntryKind, RemoteFiles, RemotePath, SessionInput, SftpError,
};

/// The running adapters, one per launch config (so per agent), shared by
/// every session of the app.
#[derive(Default)]
pub(crate) struct Shared {
    clients: Mutex<std::collections::HashMap<AgentConfig, AgentClient>>,
    /// A test's agent, used for every config.
    connected: Mutex<Option<AgentClient>>,
}

/// Claude Code sessions about a tab's server ([docs/AI_AGENT.md]).
///
/// The adapter starts with the first session and is shared after that; if
/// it stops, the next session starts it again.
pub struct AgentService {
    core: AppCore,
    shared: Arc<Shared>,
}

impl AgentService {
    pub(crate) fn new(core: AppCore, shared: Arc<Shared>) -> Self {
        Self { core, shared }
    }

    /// Uses `connect`'s client instead of starting the adapter: for tests,
    /// with `termon_agent::testing::scripted_agent`. `connect` runs on the
    /// core's runtime.
    pub fn connect_with(&self, connect: impl FnOnce() -> AgentClient) {
        let _runtime = self.core.runtime().enter();
        *self.shared.connected.lock().unwrap() = Some(connect());
    }

    /// How to start `provider`'s agent for `settings`: an installed adapter
    /// or `npx` (Custom: the user's command), with the user's own `claude`
    /// for Claude if set. Termon passes no API key to any agent: each uses
    /// its own login. `TERMON_AGENT_ADAPTER` overrides Claude's adapter,
    /// for development.
    ///
    /// The adapter gets the login shell's `PATH` (see
    /// [`termon_platform::tool_path`]), and `npx` is looked up on it; without
    /// it this fails with [`CoreError::NodeMissing`].
    pub fn adapter_config(
        &self,
        provider: AgentProvider,
        settings: &AgentSettings,
    ) -> impl Future<Output = Result<AgentConfig, CoreError>> + use<> {
        let settings = settings.clone();
        self.core.run(async move {
            let config = match provider {
                AgentProvider::Custom => {
                    let custom = settings.custom.clone();
                    if custom.command.trim().is_empty() {
                        return Err(AgentError::Start(
                            "Set the custom agent's command in Settings → AI agent.".into(),
                        )
                        .into());
                    }
                    AgentConfig::custom(custom.command.trim().to_owned(), custom.args, custom.env)
                }
                known => {
                    let profile = provider_of(known);
                    let path = (known == AgentProvider::Claude)
                        .then(|| std::env::var(ADAPTER_ENV).ok())
                        .flatten()
                        .or_else(|| settings.adapter_paths.get(known.key()).cloned())
                        .filter(|p| !p.trim().is_empty());
                    match path {
                        Some(path) => AgentConfig::installed(profile, path),
                        None => AgentConfig::npx(profile).ok_or_else(|| {
                            AgentError::Start("This agent has no adapter to run.".into())
                        })?,
                    }
                }
            };
            // An app opened from Finder has launchd's bare `PATH`; asking the
            // login shell runs a process, so it's done on a blocking thread.
            let tool_path = tokio::task::spawn_blocking(termon_platform::tool_path)
                .await
                .map_err(|_| CoreError::ShutDown)?;
            let mut config = with_tool_path(config, tool_path)?;
            if provider == AgentProvider::Claude
                && let Some(claude) = settings.claude_path.filter(|p| !p.trim().is_empty())
            {
                config.env.push(("CLAUDE_CODE_EXECUTABLE".into(), claude));
            }
            Ok(config)
        })
    }

    /// Whether an API key from before providers is still in the keyring.
    /// Termon no longer uses it.
    pub fn has_saved_api_key(&self) -> impl Future<Output = Result<bool, CoreError>> + use<> {
        let core = self.core.clone();
        self.core.run(async move {
            let key = core
                .with_secrets(|store| store.get(SecretSlot::AgentApiKey))
                .await?;
            Ok(key.is_some_and(|k| !k.is_empty()))
        })
    }

    /// Deletes that key from the keyring.
    pub fn forget_api_key(&self) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let core = self.core.clone();
        self.core.run(async move {
            core.with_secrets(|store| store.delete(SecretSlot::AgentApiKey))
                .await?;
            Ok(())
        })
    }

    /// Puts a key in the keyring as an older Termon did, for tests.
    #[doc(hidden)]
    pub fn save_api_key_for_test(
        &self,
        key: &str,
    ) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let (core, key) = (self.core.clone(), key.to_owned());
        self.core.run(async move {
            core.with_secrets(move |store| store.set(SecretSlot::AgentApiKey, &Secret::new(key)))
                .await?;
            Ok(())
        })
    }

    /// The next thread starts the adapter afresh (its settings changed).
    /// Open threads keep the one they have.
    pub fn restart_adapter(&self) {
        self.shared.clients.lock().unwrap().clear();
    }

    /// Opens a session working on the server behind `input`, over its
    /// connection. `approver` answers for the user.
    pub fn open_session(
        &self,
        config: AgentConfig,
        host: HostId,
        input: SessionInput,
        facts: ServerFacts,
        policy: Policy,
        approver: Arc<dyn Approver>,
    ) -> impl Future<Output = Result<AgentSession, CoreError>> + use<> {
        let facts = ServerFacts {
            read_only: policy.read_only,
            ..facts
        };
        self.open(
            config,
            host.to_string(),
            SessionTools::Server {
                backend: Arc::new(ServerTools::new(input)),
                policy,
            },
            approver,
            Some(termon_agent::server_instructions(&facts)),
        )
    }

    /// The fleet backend for a thread over `scope`, with the rules in
    /// force now. No tool reaches past `scope`. It starts a `kind` job
    /// (titled "Fleet thread" until renamed) that ends when the last clone
    /// of the backend is dropped.
    pub fn fleet_servers(
        &self,
        rules: crate::FleetRules,
        scope: termon_agent::Target,
        kind: crate::JobKind,
    ) -> crate::FleetServers {
        crate::FleetServers::new(self.core.clone(), rules, scope, kind)
    }

    /// Opens a fleet thread over `scope` (as the user typed it).
    pub fn open_fleet_session(
        &self,
        config: AgentConfig,
        backend: Arc<dyn termon_agent::FleetBackend>,
        stop: termon_agent::FleetStop,
        scope: String,
        approver: Arc<dyn Approver>,
    ) -> impl Future<Output = Result<AgentSession, CoreError>> + use<> {
        // Termon can't switch off the user's own agent's tools, so it never
        // gets Fleet (and with it Bypass and plans). Nothing is started.
        let opening = (config.provider != termon_agent::Provider::Custom).then(|| {
            self.open(
                config,
                "fleet".into(),
                SessionTools::Fleet { backend, stop },
                approver,
                Some(termon_agent::fleet_instructions(&scope)),
            )
        });
        async move {
            match opening {
                Some(opening) => opening.await,
                None => Err(CoreError::Agent(AgentError::Start(
                    "The Fleet agent runs only agents Termon can fence in, not your own.".into(),
                ))),
            }
        }
    }

    /// Asks Claude to draft a snippet from `request`, words describing what
    /// it should do. The session has no server: every tool is refused, so
    /// nothing is read or run anywhere. The draft only fills the form.
    pub fn draft_snippet(
        &self,
        config: AgentConfig,
        request: String,
    ) -> impl Future<Output = Result<SnippetIdea, CoreError>> + use<> {
        let name = termon_agent::profile(config.provider).name;
        let opening = self.open(
            config,
            "snippets".into(),
            SessionTools::Server {
                backend: Arc::new(NoServer),
                policy: Policy {
                    mode: termon_agent::Mode::AskAll,
                    read_only: true,
                },
            },
            Arc::new(Refuse),
            Some(
                "You draft shell command snippets for Termon, an SSH client. No server is \
                 attached: answer from knowledge, without tools. Write commands like a careful \
                 senior DevOps engineer: correct for common Linux distributions, safe by \
                 default, no needless sudo."
                    .into(),
            ),
        );
        self.core.run(async move {
            let AgentSession {
                mut events,
                control,
            } = opening.await?;
            if !control.prompt(draft_prompt(&request)) {
                return Err(AgentError::Gone.into());
            }
            let mut reply = String::new();
            let turn = async {
                while let Some(event) = events.recv().await {
                    match event {
                        AgentEvent::Text(text) => reply.push_str(&text),
                        AgentEvent::TurnEnded(Ok(_)) => return Ok(()),
                        AgentEvent::TurnEnded(Err(error)) => return Err(error),
                        _ => {}
                    }
                }
                Err("the agent stopped".to_owned())
            };
            match tokio::time::timeout(DRAFT_TIMEOUT, turn).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return Err(CoreError::Draft(format!("{name} stopped: {error}"))),
                Err(_) => {
                    control.cancel();
                    return Err(CoreError::Draft(format!(
                        "{name} took too long. Try again."
                    )));
                }
            }
            parse_snippet_idea(&reply).ok_or_else(|| {
                CoreError::Draft(format!(
                    "{name}’s answer wasn’t a snippet. Try describing it another way."
                ))
            })
        })
    }

    /// A session in a scratch folder of Termon's own named `folder`.
    fn open(
        &self,
        config: AgentConfig,
        folder: String,
        tools: SessionTools,
        approver: Arc<dyn Approver>,
        instructions: Option<String>,
    ) -> impl Future<Output = Result<AgentSession, CoreError>> + use<> {
        let (core, shared) = (self.core.clone(), self.shared.clone());
        self.core.run(async move {
            let began = std::time::Instant::now();
            // A scratch folder of Termon's own: Claude's file tools are off,
            // so nothing in it is used, but the adapter needs one.
            let cwd = core.paths().data_dir().join("agent").join(folder);
            std::fs::create_dir_all(&cwd)
                .map_err(|e| AgentError::Start(format!("couldn’t make its folder ({e})")))?;
            let setup = SessionSetup {
                cwd,
                tools,
                approver,
                instructions,
            };
            let mut launched = false;
            let connected = shared.connected.lock().unwrap().clone();
            let client = match connected {
                Some(test) => test,
                None => {
                    let mut clients = shared.clients.lock().unwrap();
                    match clients.get(&config) {
                        Some(running) => running.clone(),
                        None => {
                            launched = true;
                            let started = AgentClient::start(&config)?;
                            clients.insert(config.clone(), started.clone());
                            started
                        }
                    }
                }
            };
            match client.new_session(setup).await {
                Ok(session) => {
                    tracing::info!(
                        ms = began.elapsed().as_millis() as u64,
                        launched,
                        "agent session open"
                    );
                    Ok(session)
                }
                Err(error) => {
                    // Start it afresh next time.
                    if matches!(error, AgentError::Gone | AgentError::Start(_)) {
                        shared.clients.lock().unwrap().remove(&config);
                    }
                    Err(error.into())
                }
            }
        })
    }
}

/// The agent profile for a settings provider.
pub fn provider_of(provider: AgentProvider) -> termon_agent::Provider {
    match provider {
        AgentProvider::Claude => termon_agent::Provider::Claude,
        AgentProvider::Codex => termon_agent::Provider::Codex,
        AgentProvider::Gemini => termon_agent::Provider::Gemini,
        AgentProvider::Custom => termon_agent::Provider::Custom,
    }
}

/// How long a snippet draft may take.
const DRAFT_TIMEOUT: Duration = Duration::from_secs(120);

/// A snippet Claude drafted, for the user to review in the form.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct SnippetIdea {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// What Claude is asked, with the user's words last.
fn draft_prompt(request: &str) -> String {
    format!(
        "Write one reusable shell command snippet for Termon, an SSH client, from the \
         description below. Don't use any tools and don't run anything: answer only.\n\n\
         Rules:\n\
         - Mark each part the user should fill in when running it as {{{{name}}}} or \
         {{{{name:default}}}} (letters, digits, _ or -; a default is plain text). Use as few \
         as make sense.\n\
         - Prefer one line. Several lines run one after another.\n\
         - Write Go templates as they are ({{{{.Names}}}}); write any other literal {{{{ as \\{{{{.\n\
         - Prefer safe, read-only forms when the description allows; never add sudo, \
         deletion or a restart that wasn't asked for.\n\
         - The name is short, like \"Docker: follow logs\".\n\n\
         Reply with one JSON object and nothing else: \
         {{\"name\": \"…\", \"command\": \"…\", \"tags\": [\"…\"]}}\n\n\
         Description: {request}"
    )
}

/// The snippet in Claude's reply: a JSON object, alone or in a code fence.
pub fn parse_snippet_idea(reply: &str) -> Option<SnippetIdea> {
    let start = reply.find('{')?;
    let end = reply.rfind('}')?;
    let mut idea: SnippetIdea = serde_json::from_str(reply.get(start..=end)?).ok()?;
    idea.name = idea.name.trim().to_owned();
    idea.command = idea.command.trim().to_owned();
    idea.tags.retain(|tag| !tag.trim().is_empty());
    idea.tags.truncate(8);
    (!idea.name.is_empty() && !idea.command.is_empty()).then_some(idea)
}

/// No server: a snippet draft has nothing to work on.
struct NoServer;

impl Backend for NoServer {
    fn run_command(&self, _: String) -> BoxFuture<Result<CommandResult, String>> {
        Box::pin(async { Err(NO_SERVER.to_owned()) })
    }
    fn read_file(&self, _: String, _: usize) -> BoxFuture<Result<Option<String>, String>> {
        Box::pin(async { Err(NO_SERVER.to_owned()) })
    }
    fn list_dir(&self, _: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
        Box::pin(async { Err(NO_SERVER.to_owned()) })
    }
    fn write_file(&self, _: String, _: String, _: Option<String>) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Err(NO_SERVER.to_owned()) })
    }
}

const NO_SERVER: &str = "No server here: answer without tools.";

/// Says no to everything: nothing is asked of the user while drafting.
struct Refuse;

impl Approver for Refuse {
    fn approve(&self, _: termon_agent::Action) -> BoxFuture<termon_agent::Decision> {
        Box::pin(async { termon_agent::Decision::Deny })
    }
}

/// Overrides the adapter path, for development and tests.
pub const ADAPTER_ENV: &str = "TERMON_AGENT_ADAPTER";

/// The most output of one agent command Claude gets.
pub const AGENT_OUTPUT_LIMIT: usize = 64 * 1024;
/// How long one agent command may run.
pub const AGENT_COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

/// A [`Backend`] over one tab's connection: commands on exec channels of
/// their own (never the user's shell), files over the tab's SFTP. SFTP opens
/// on first use and again after a reconnection.
pub struct ServerTools {
    input: SessionInput,
    files: Files,
}

impl ServerTools {
    pub fn new(input: SessionInput) -> Self {
        Self {
            files: Files {
                input: input.clone(),
                open: Arc::default(),
            },
            input,
        }
    }
}

#[derive(Clone)]
struct Files {
    input: SessionInput,
    open: Arc<Mutex<Option<RemoteFiles>>>,
}

impl Files {
    async fn get(&self, fresh: bool) -> Result<RemoteFiles, SftpError> {
        if !fresh && let Some(files) = self.open.lock().unwrap().clone() {
            return Ok(files);
        }
        let files = self.input.open_files().await?;
        *self.open.lock().unwrap() = Some(files.clone());
        Ok(files)
    }

    /// Runs `op`, once more on a new SFTP channel if the old one closed.
    async fn with<T, F, Fut>(&self, op: F) -> Result<T, SftpError>
    where
        F: Fn(RemoteFiles) -> Fut,
        Fut: Future<Output = Result<T, SftpError>>,
    {
        match op(self.get(false).await?).await {
            Err(SftpError::Closed) => op(self.get(true).await?).await,
            done => done,
        }
    }
}

fn absolute(path: &str) -> Result<RemotePath, String> {
    RemotePath::parse(path).ok_or_else(|| format!("“{path}” isn’t an absolute path."))
}

fn lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

impl Backend for ServerTools {
    fn run_command(&self, command: String) -> BoxFuture<Result<CommandResult, String>> {
        let run = self
            .input
            .run_command(command, AGENT_OUTPUT_LIMIT, AGENT_COMMAND_TIMEOUT);
        Box::pin(async move {
            match run.await {
                Ok(out) => Ok(CommandResult {
                    status: out.status,
                    stdout: lossy(out.stdout),
                    stderr: lossy(out.stderr),
                    truncated: out.truncated,
                }),
                Err(CommandError::Timeout(_)) => {
                    Err(crate::fleet::timed_out(AGENT_COMMAND_TIMEOUT))
                }
                Err(error) => Err(format!("The command didn’t run: {error}.")),
            }
        })
    }

    fn read_file(&self, path: String, limit: usize) -> BoxFuture<Result<Option<String>, String>> {
        let files = self.files.clone();
        Box::pin(async move {
            let file = absolute(&path)?;
            let read = files
                .with(|f| f.read_text_within(file.clone(), limit as u64))
                .await;
            match read {
                Ok(file) => Ok(Some(file.text)),
                Err(SftpError::NotFound) => Ok(None),
                Err(error) => Err(error.to_string()),
            }
        })
    }

    fn list_dir(&self, path: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
        let files = self.files.clone();
        Box::pin(async move {
            let dir = absolute(&path)?;
            let entries = files
                .with(|f| f.list(dir.clone()))
                .await
                .map_err(|e| e.to_string())?;
            Ok(entries
                .into_iter()
                .map(|entry| {
                    let is_dir = entry.kind == EntryKind::Folder;
                    DirEntry {
                        size: (entry.kind == EntryKind::File).then_some(entry.size),
                        name: entry.name,
                        is_dir,
                    }
                })
                .collect())
        })
    }

    /// Writes through the editor's safe save. The file is read again and
    /// must still hold `expected`, the text the user saw in the diff; the
    /// save itself then refuses if it changes after that read.
    fn write_file(
        &self,
        path: String,
        content: String,
        expected: Option<String>,
    ) -> BoxFuture<Result<(), String>> {
        let files = self.files.clone();
        Box::pin(async move {
            let file = absolute(&path)?;
            let changed = || "The file changed on the server since you approved this.".to_owned();
            let limit = termon_agent::tools::MAX_WRITE as u64;
            let now = files
                .with(|f| f.read_text_within(file.clone(), limit))
                .await;
            let saved = match (now, expected) {
                (Ok(now), Some(expected)) if now.text == expected => files
                    .with(|f| f.save_text(file.clone(), content.clone(), now.stamp, false))
                    .await
                    .map(|_| ()),
                // A new file: created only if still absent.
                (Err(SftpError::NotFound), None) => files
                    .with(|f| f.create_text(file.clone(), content.clone()))
                    .await
                    .map(|_| ()),
                (Ok(_), _) | (Err(SftpError::NotFound), Some(_)) => return Err(changed()),
                (Err(error), _) => return Err(error.to_string()),
            };
            match saved {
                Ok(_) => Ok(()),
                Err(SftpError::Changed | SftpError::Exists(_)) => Err(changed()),
                Err(error) => Err(error.to_string()),
            }
        })
    }
}

/// Gives the adapter `tool_path` as its `PATH` (`npx` and the adapter start
/// with `#!/usr/bin/env node`) and finds a bare program name on it.
fn with_tool_path(mut config: AgentConfig, tool_path: String) -> Result<AgentConfig, CoreError> {
    if !config.program.contains('/') {
        match termon_platform::find_program(&config.program, &tool_path) {
            Some(program) => config.program = program.display().to_string(),
            None if config.program == "npx" => return Err(CoreError::NodeMissing),
            // Left for the spawn to report, naming the program.
            None => {}
        }
    }
    // A PATH the user set for their own agent wins.
    if !config.env.iter().any(|(key, _)| key == "PATH") {
        config.env.push(("PATH".into(), tool_path));
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("termon-core-agent-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn path_env(config: &AgentConfig) -> Option<&str> {
        config
            .env
            .iter()
            .find(|(key, _)| key == "PATH")
            .map(|(_, value)| value.as_str())
    }

    #[cfg(unix)]
    #[test]
    fn npx_is_found_on_the_tool_path() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp_dir("npx");
        let npx = dir.join("npx");
        fs::write(&npx, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&npx, fs::Permissions::from_mode(0o755)).unwrap();
        let tool_path = format!("/nowhere:{}", dir.display());

        let config = with_tool_path(
            AgentConfig::npx(termon_agent::Provider::Claude).unwrap(),
            tool_path.clone(),
        )
        .unwrap();
        assert_eq!(config.program, npx.display().to_string());
        assert_eq!(
            config.args,
            AgentConfig::npx(termon_agent::Provider::Claude)
                .unwrap()
                .args
        );
        assert_eq!(path_env(&config), Some(tool_path.as_str()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_node_is_explained() {
        let error = with_tool_path(
            AgentConfig::npx(termon_agent::Provider::Claude).unwrap(),
            "/nowhere".into(),
        )
        .unwrap_err();
        assert!(matches!(error, CoreError::NodeMissing));
        assert_eq!(
            error.to_string(),
            "Node.js wasn’t found (npx is missing). Install Node.js 22 or later, or set the \
             adapter path in Settings → AI agent."
        );
    }

    #[test]
    fn an_adapter_path_is_kept_and_still_gets_the_tool_path() {
        let config = with_tool_path(
            AgentConfig::installed(termon_agent::Provider::Claude, "/opt/claude-agent-acp"),
            "/a:/b".into(),
        )
        .unwrap();
        assert_eq!(config.program, "/opt/claude-agent-acp");
        assert_eq!(path_env(&config), Some("/a:/b"));
        // A bare name that isn't found is left for the spawn to report.
        let config = with_tool_path(
            AgentConfig::installed(termon_agent::Provider::Claude, "claude-agent-acp"),
            "/nowhere".into(),
        )
        .unwrap();
        assert_eq!(config.program, "claude-agent-acp");
    }
}
