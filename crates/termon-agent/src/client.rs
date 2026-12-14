//! The connection to the adapter process, and its sessions.

use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::mcp_server::McpServer;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::util::MatchDispatch;
use agent_client_protocol::v1::SessionMessage;
use agent_client_protocol::v1::schema::NewSessionResponse;
use agent_client_protocol::v1::schema::{
    AuthenticateRequest, CancelNotification, ContentBlock, Implementation, InitializeRequest,
    NewSessionRequest, PlanEntryStatus, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigOptionValue, SessionConfigSelectOptions, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, ToolCallStatus,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client, ConnectTo};
use agent_client_protocol_rmcp::rmcp_3::McpServerExt;
use tokio::sync::{mpsc, oneshot};

use crate::fleet::FleetTools;
use crate::policy::{Gate, Mode, Policy};
use crate::tools::{Approver, Backend, TermonTools};
use crate::{AgentError, AgentEvent, Choice, OptionKind, PlanStep, SessionOption, StopReason};

/// How to start the adapter.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AgentConfig {
    /// Which agent this starts.
    pub provider: crate::Provider,
    pub program: String,
    pub args: Vec<String>,
    /// Extra environment, e.g. `ANTHROPIC_API_KEY` read from the keyring.
    pub env: Vec<(String, String)>,
}

impl AgentConfig {
    /// `npx` fetching `provider`'s tested adapter version; `None` for an
    /// agent without one (Custom).
    pub fn npx(provider: crate::Provider) -> Option<Self> {
        let (package, version, extra) = crate::profile(provider).launch?;
        let mut args = vec!["-y".to_owned(), format!("{package}@{version}")];
        args.extend(extra.iter().map(|a| (*a).to_owned()));
        Some(Self {
            provider,
            program: "npx".into(),
            args,
            env: Vec::new(),
        })
    }

    /// `provider`'s adapter installed at `path`.
    pub fn installed(provider: crate::Provider, path: impl Into<String>) -> Self {
        let extra = crate::profile(provider)
            .launch
            .map(|(_, _, extra)| extra)
            .unwrap_or_default();
        Self {
            provider,
            program: path.into(),
            args: extra.iter().map(|a| (*a).to_owned()).collect(),
            env: Vec::new(),
        }
    }

    /// The user's own ACP agent.
    pub fn custom(command: String, args: Vec<String>, env: Vec<(String, String)>) -> Self {
        Self {
            provider: crate::Provider::Custom,
            program: command,
            args,
            env,
        }
    }

    fn agent(&self) -> AcpAgent {
        let config = self
            .args
            .iter()
            .fold(AcpAgentConfig::new(&self.program), |c, arg| c.arg(arg));
        let config = self
            .env
            .iter()
            .fold(config, |c, (key, value)| c.env(key, value));
        AcpAgent::new(config)
    }
}

/// What the agent answered when a session started.
type StartedSession = agent_client_protocol::v1::SessionSetup<'static, Agent, NewSessionResponse>;

/// What a new session needs.
pub struct SessionSetup {
    /// A folder of Termon's own on this computer. Claude's file tools are
    /// off, so nothing in it is read or written by the agent.
    pub cwd: PathBuf,
    pub tools: SessionTools,
    pub approver: Arc<dyn Approver>,
    /// Added to Claude Code's system prompt: how to work, and about what
    /// (see [`crate::server_instructions`]).
    pub instructions: Option<String>,
}

/// Which `termon` tools a session gets.
pub enum SessionTools {
    /// One server, through the tab's connection.
    Server {
        backend: Arc<dyn Backend>,
        policy: Policy,
    },
    /// Many servers (see [`crate::FleetBackend`]).
    Fleet {
        backend: Arc<dyn crate::FleetBackend>,
        stop: crate::FleetStop,
    },
}

enum ClientCommand {
    NewSession {
        setup: SessionSetup,
        reply: oneshot::Sender<Result<AgentSession, AgentError>>,
    },
}

/// The running adapter. Cheap to clone; the process stops when the last
/// clone and every session are dropped.
#[derive(Clone)]
pub struct AgentClient {
    commands: mpsc::UnboundedSender<ClientCommand>,
}

/// One conversation. Dropping it ends the session.
pub struct AgentSession {
    pub events: mpsc::UnboundedReceiver<AgentEvent>,
    pub control: SessionControl,
}

/// Sends prompts and stops turns.
#[derive(Clone)]
pub struct SessionControl {
    commands: mpsc::UnboundedSender<SessionCommand>,
    gate: Arc<std::sync::Mutex<Gate>>,
}

enum SessionCommand {
    Prompt(String),
    Cancel,
    SetOption { id: String, value: String },
}

impl SessionControl {
    /// Sends `text` as the next prompt; replies arrive as events. Returns
    /// `false` once the session is gone.
    pub fn prompt(&self, text: impl Into<String>) -> bool {
        self.commands
            .send(SessionCommand::Prompt(text.into()))
            .is_ok()
    }

    /// Stops the current turn.
    pub fn cancel(&self) -> bool {
        self.commands.send(SessionCommand::Cancel).is_ok()
    }

    /// Changes how much Termon asks before Claude's tools run, from the
    /// next tool call on.
    pub fn set_mode(&self, mode: Mode) {
        if let Ok(mut gate) = self.gate.lock() {
            gate.set_mode(mode);
        }
    }

    /// Changes a setting from [`AgentEvent::Options`]; the new settings
    /// arrive as another `Options` event.
    pub fn set_option(&self, id: impl Into<String>, value: impl Into<String>) -> bool {
        self.commands
            .send(SessionCommand::SetOption {
                id: id.into(),
                value: value.into(),
            })
            .is_ok()
    }
}

/// Options for the adapter that keep a session to Termon's tools: none of
/// Claude's built-in tools, and none of the user's Claude settings, MCP
/// servers or skills.
fn isolation_meta(
    provider: crate::Provider,
    instructions: Option<&str>,
) -> serde_json::Map<String, serde_json::Value> {
    // Other agents have no such options: their tools are refused (every
    // permission request is) and the instructions go in the first prompt.
    if provider != crate::Provider::Claude {
        return serde_json::Map::new();
    }
    let mut meta = serde_json::json!({
        "claudeCode": {
            "options": {
                "tools": [],
                "settingSources": [],
                "strictMcpConfig": true,
                "skills": [],
            }
        }
    });
    // Appended to Claude Code's own prompt, which stays as it is.
    if let Some(text) = instructions.filter(|t| !t.trim().is_empty()) {
        meta["systemPrompt"] = serde_json::json!({ "append": text });
    }
    match meta {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    }
}

impl AgentClient {
    /// Starts the adapter as configured.
    pub fn start(config: &AgentConfig) -> Result<Self, AgentError> {
        Ok(Self::launch(
            config.provider,
            config.agent(),
            Some(config.program.clone()),
        ))
    }

    /// Talks ACP over `transport`: the adapter process, or a test agent.
    /// Must be called on a Tokio runtime. Sessions asked for before the
    /// agent is up fail with [`AgentError::Start`] if it never comes up.
    pub fn connect(transport: impl ConnectTo<Client> + 'static) -> Self {
        Self::launch(crate::Provider::Claude, transport, None)
    }

    /// Like [`Self::connect`], for an agent of `provider`.
    pub fn connect_as(
        provider: crate::Provider,
        transport: impl ConnectTo<Client> + 'static,
    ) -> Self {
        Self::launch(provider, transport, None)
    }

    /// `program` names the adapter in startup errors.
    fn launch(
        provider: crate::Provider,
        transport: impl ConnectTo<Client> + 'static,
        program: Option<String>,
    ) -> Self {
        let (commands, inbox) = mpsc::unbounded_channel();
        // Taken by the connection once the agent has answered `initialize`.
        let waiting = Arc::new(std::sync::Mutex::new(Some(inbox)));
        let unstarted = waiting.clone();
        tokio::spawn(async move {
            let run = Client
                .v1()
                .name("termon")
                .connect_with(transport, async move |cx| {
                    let initialized = cx
                        .send_request(
                            InitializeRequest::new(ProtocolVersion::V1).client_info(
                                Implementation::new("termon", env!("CARGO_PKG_VERSION"))
                                    .title("Termon"),
                            ),
                        )
                        .block_task()
                        .await?;
                    let mcp = &initialized.agent_capabilities.mcp_capabilities;
                    let via = if mcp.acp {
                        Some(ToolsVia::Acp)
                    } else if mcp.http {
                        Some(ToolsVia::Http)
                    } else {
                        None
                    };
                    // Picks a login the agent already has; no credentials pass.
                    if let Some(method) = crate::profile(provider).auth_method
                        && initialized
                            .auth_methods
                            .iter()
                            .any(|m| m.id().to_string() == method)
                    {
                        cx.send_request(AuthenticateRequest::new(method.to_owned()))
                            .block_task()
                            .await?;
                    }
                    let Some(mut inbox) = waiting.lock().unwrap().take() else {
                        return Ok(());
                    };
                    while let Some(command) = inbox.recv().await {
                        match command {
                            ClientCommand::NewSession { setup, reply } => {
                                // Beside the others: one slow open mustn't hold up the next.
                                let connection = cx.clone();
                                cx.spawn(async move {
                                    let opened = match via {
                                        Some(via) => {
                                            open_session(&connection, provider, via, setup).await
                                        }
                                        None => Err(AgentError::Start(
                                            "This agent can't use Termon's tools.".into(),
                                        )),
                                    };
                                    let _ = reply.send(opened);
                                    Ok(())
                                })?;
                            }
                        }
                    }
                    Ok(())
                })
                .await;
            if let Err(error) = run {
                tracing::warn!(%error, "the agent connection ended");
                // It never started: say why to everyone waiting.
                if let Some(mut inbox) = unstarted.lock().unwrap().take() {
                    inbox.close();
                    let why = startup_failure(&error, program.as_deref());
                    while let Ok(ClientCommand::NewSession { reply, .. }) = inbox.try_recv() {
                        let _ = reply.send(Err(AgentError::Start(why.clone())));
                    }
                }
            }
        });
        Self { commands }
    }

    /// Opens a session working on one server.
    pub async fn new_session(&self, setup: SessionSetup) -> Result<AgentSession, AgentError> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(ClientCommand::NewSession { setup, reply })
            .map_err(|_| AgentError::Gone)?;
        answer.await.map_err(|_| AgentError::Gone)?
    }
}

/// Why the agent didn't start, e.g. "`npx`: No such file or directory".
fn startup_failure(error: &agent_client_protocol::Error, program: Option<&str>) -> String {
    let detail = match &error.data {
        Some(serde_json::Value::String(detail)) => detail.clone(),
        _ => error.to_string(),
    };
    match program {
        Some(program) => format!("`{program}`: {detail}"),
        None => detail,
    }
}

/// How a session gets Termon's tools.
#[derive(Debug, Clone, Copy)]
enum ToolsVia {
    /// Over ACP itself.
    Acp,
    /// Over MCP HTTP on 127.0.0.1 (see [`crate::http_tools`]).
    Http,
}

async fn open_session(
    cx: &agent_client_protocol::v1::ConnectionTo<Agent>,
    provider: crate::Provider,
    via: ToolsVia,
    setup: SessionSetup,
) -> Result<AgentSession, AgentError> {
    let (events, events_rx) = mpsc::unbounded_channel();
    let request = NewSessionRequest::new(setup.cwd)
        .meta(isolation_meta(provider, setup.instructions.as_deref()));
    // Without a system prompt hook, the instructions open the first prompt.
    let mut preamble = setup
        .instructions
        .filter(|t| !t.trim().is_empty() && !crate::profile(provider).system_prompt_hook);
    let (started, gate) = match setup.tools {
        SessionTools::Server { backend, policy } => {
            let tools =
                TermonTools::new(backend, setup.approver, Gate::new(policy), events.clone());
            let gate = tools.gate();
            (start(cx, request, via, tools).await?, gate)
        }
        SessionTools::Fleet { backend, stop } => {
            let tools = FleetTools::new(backend, setup.approver, stop, events.clone());
            // Modes don't apply to the fleet; levels do.
            let gate = Arc::new(std::sync::Mutex::new(Gate::new(Policy::default())));
            (start(cx, request, via, tools).await?, gate)
        }
    };
    let (started, http_tools) = started;
    let mut session = started.session;
    let connection = session.connection().clone();
    let id = session.session_id().clone();
    let (control, mut commands) = mpsc::unbounded_channel();
    // Codex: its read-only preset, so its own tools ask (and are refused).
    if provider == crate::Provider::Codex
        && started.response.config_options.iter().flatten().any(|o| {
            o.id.to_string() == "mode"
                && matches!(&o.kind, SessionConfigKind::Select(select)
                    if matches!(&select.options, SessionConfigSelectOptions::Ungrouped(c)
                        if c.iter().any(|c| c.value.to_string() == "read-only")))
        })
    {
        let _ = control.send(SessionCommand::SetOption {
            id: "mode".into(),
            value: "read-only".into(),
        });
    }
    if let Some(options) = started.response.config_options {
        let _ = events.send(AgentEvent::Options(session_options(options)));
    }

    tokio::spawn(async move {
        // Served as long as the session lasts.
        let _http_tools = http_tools;
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(SessionCommand::Prompt(text)) => {
                        let text = match preamble.take() {
                            Some(instructions) => format!("{instructions}\n\n---\n\n{text}"),
                            None => text,
                        };
                        // The reply comes back on the update stream, after
                        // the turn's last update.
                        if session.send_prompt(text).is_err() {
                            let _ = events.send(AgentEvent::TurnEnded(Err("the agent stopped".into())));
                            break;
                        }
                    }
                    Some(SessionCommand::Cancel) => {
                        let _ = connection.send_notification(CancelNotification::new(id.clone()));
                    }
                    Some(SessionCommand::SetOption { id: option, value }) => {
                        let request = SetSessionConfigOptionRequest::new(
                            id.clone(),
                            option,
                            SessionConfigOptionValue::ValueId { value: value.into() },
                        );
                        let sent = connection.send_request(request);
                        let events = events.clone();
                        // Off this loop: the answer comes through it.
                        tokio::spawn(async move {
                            let event = match sent.block_task().await {
                                Ok(set) => AgentEvent::Options(session_options(set.config_options)),
                                Err(error) => AgentEvent::Notice(format!("Couldn’t change that: {error}")),
                            };
                            let _ = events.send(event);
                        });
                    }
                    // The UI dropped the session.
                    None => break,
                },
                update = session.read_update() => match update {
                    Ok(SessionMessage::Message(dispatch)) => {
                        if handle(dispatch, &events).await.is_err() {
                            break;
                        }
                    }
                    Ok(SessionMessage::PromptResponse(response)) => {
                        let ended = response
                            .map(|r| stop_reason(r.stop_reason))
                            .map_err(|e| e.to_string());
                        let _ = events.send(AgentEvent::TurnEnded(ended));
                    }
                    Ok(_) => {}
                    Err(_) => {
                        let _ = events.send(AgentEvent::TurnEnded(Err("the agent stopped".into())));
                        break;
                    }
                },
            }
        }
    });
    Ok(AgentSession {
        events: events_rx,
        control: SessionControl {
            commands: control,
            gate,
        },
    })
}

/// Asks the agent for a session with `tools` as its `termon` server.
async fn start<T>(
    cx: &agent_client_protocol::v1::ConnectionTo<Agent>,
    request: NewSessionRequest,
    via: ToolsVia,
    tools: T,
) -> Result<(StartedSession, Option<crate::http_tools::HttpTools>), AgentError>
where
    T: rmcp::ServerHandler + Clone + Send + Sync + 'static,
{
    let protocol = |e: agent_client_protocol::Error| AgentError::Protocol(e.to_string());
    match via {
        ToolsVia::Acp => {
            let started = cx
                .build_session_from(request)
                .with_mcp_server(McpServer::from_rmcp("termon", move || tools.clone()))
                .map_err(protocol)?
                .block_task()
                .start_session()
                .await
                .map_err(protocol)?;
            Ok((started, None))
        }
        ToolsVia::Http => {
            use agent_client_protocol::v1::schema::{
                HttpHeader, McpServer as Server, McpServerHttp,
            };
            let served = crate::http_tools::serve(tools).await?;
            let server =
                McpServerHttp::new("termon", served.url.clone()).headers(vec![HttpHeader::new(
                    "Authorization",
                    format!("Bearer {}", served.token),
                )]);
            let started = cx
                .build_session_from(request.mcp_servers(vec![Server::Http(server)]))
                .block_task()
                .start_session()
                .await
                .map_err(protocol)?;
            Ok((started, Some(served)))
        }
    }
}

/// The model and effort settings, as the panel shows them. Claude's own
/// permission modes are left out: its tools are off, and Termon's tools
/// have their own approvals.
fn session_options(options: Vec<SessionConfigOption>) -> Vec<SessionOption> {
    options
        .into_iter()
        .filter_map(|option| {
            let kind = match option.category {
                Some(SessionConfigOptionCategory::Model) => OptionKind::Model,
                Some(SessionConfigOptionCategory::ThoughtLevel) => OptionKind::Effort,
                _ => return None,
            };
            let SessionConfigKind::Select(select) = option.kind else {
                return None;
            };
            let choices = match select.options {
                SessionConfigSelectOptions::Ungrouped(choices) => choices,
                SessionConfigSelectOptions::Grouped(groups) => {
                    groups.into_iter().flat_map(|g| g.options).collect()
                }
                _ => Vec::new(),
            };
            Some(SessionOption {
                id: option.id.to_string(),
                name: option.name,
                kind,
                current: select.current_value.to_string(),
                choices: choices
                    .into_iter()
                    .map(|c| Choice {
                        value: c.value.to_string(),
                        name: c.name,
                        description: c.description,
                    })
                    .collect(),
            })
        })
        .collect()
}

fn stop_reason(reason: agent_client_protocol::v1::schema::StopReason) -> StopReason {
    use agent_client_protocol::v1::schema::StopReason as Acp;
    match reason {
        Acp::EndTurn => StopReason::Done,
        Acp::Cancelled => StopReason::Cancelled,
        _ => StopReason::Limited,
    }
}

/// Turns one message from the agent into events. Permission requests are
/// refused: Claude's own tools are off, and Termon's tools ask the user
/// themselves.
async fn handle(
    dispatch: agent_client_protocol::v1::Dispatch,
    events: &mpsc::UnboundedSender<AgentEvent>,
) -> Result<(), agent_client_protocol::Error> {
    MatchDispatch::new(dispatch.into_raw())
        .if_notification(async |n: SessionNotification| {
            if let Some(event) = event(n.update) {
                let _ = events.send(event);
            }
            Ok(())
        })
        .await
        .if_request(async |_: RequestPermissionRequest, responder| {
            responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ))
        })
        .await
        .otherwise_ignore()
}

fn event(update: SessionUpdate) -> Option<AgentEvent> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
            ContentBlock::Text(text) => Some(AgentEvent::Text(text.text)),
            _ => None,
        },
        SessionUpdate::AgentThoughtChunk(chunk) => match chunk.content {
            ContentBlock::Text(text) => Some(AgentEvent::Thought(text.text)),
            _ => None,
        },
        SessionUpdate::ToolCall(call) => Some(AgentEvent::ToolStarted {
            id: call.tool_call_id.to_string(),
            title: call.title,
        }),
        SessionUpdate::ToolCallUpdate(update) => match update.fields.status {
            Some(ToolCallStatus::Completed) => Some(AgentEvent::ToolFinished {
                id: update.tool_call_id.to_string(),
                ok: true,
            }),
            Some(ToolCallStatus::Failed) => Some(AgentEvent::ToolFinished {
                id: update.tool_call_id.to_string(),
                ok: false,
            }),
            _ => None,
        },
        SessionUpdate::ConfigOptionUpdate(update) => {
            Some(AgentEvent::Options(session_options(update.config_options)))
        }
        SessionUpdate::SessionInfoUpdate(info) => match info.title {
            agent_client_protocol::schema::MaybeUndefined::Value(title) => {
                Some(AgentEvent::Title(title))
            }
            _ => None,
        },
        SessionUpdate::UsageUpdate(usage) => Some(AgentEvent::Usage {
            used: usage.used,
            size: usage.size,
        }),
        SessionUpdate::Plan(plan) => Some(AgentEvent::Plan(
            plan.entries
                .into_iter()
                .map(|entry| PlanStep {
                    done: entry.status == PlanEntryStatus::Completed,
                    active: entry.status == PlanEntryStatus::InProgress,
                    text: entry.content,
                })
                .collect(),
        )),
        _ => None,
    }
}
