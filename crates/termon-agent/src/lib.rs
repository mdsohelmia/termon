//! Termon's AI agent. Termon is an [ACP](https://agentclientprotocol.com)
//! client of Claude Code's adapter, `@agentclientprotocol/claude-agent-acp`,
//! running on this computer. Claude's own tools are turned off and the
//! user's Claude settings, MCP servers and skills aren't loaded: the agent
//! can only use the `termon` tools ([`Backend`]), which run on the tab's
//! server through Termon and ask the user first ([`Policy`]).
//!
//! See `docs/AI_AGENT.md`.

mod client;
mod fleet;
pub mod http_tools;
mod playbook;
mod policy;
mod provider;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tools;

pub use client::{
    AgentClient, AgentConfig, AgentSession, SessionControl, SessionSetup, SessionTools,
};
pub use fleet::{
    FLEET_PARALLEL, FleetBackend, FleetHost, FleetRecord, FleetStop, PLAN_COUNTDOWN_SECS, PlanView,
    RecordKind, RecordOutcome,
};
pub use playbook::{
    HEALTH_CHECK_PROMPT, REPORT_PROMPT, ServerFacts, fleet_instructions, server_instructions,
};
pub use policy::{Action, Decision, Mode, Policy, tool_of};
pub use provider::{Profile, Provider, profile};
pub use termon_fleet::{Level, Levels, Target};
pub use termon_rollout::{Ending, HostOutcome, HostState, Limits, Plan, Progress, Reviewed};
pub use tools::{
    ApprovalRequest, Approver, Backend, BoxFuture, CommandResult, DirEntry, approvals,
};

/// The adapter package and the version Termon is tested with.
pub const ADAPTER_PACKAGE: &str = "@agentclientprotocol/claude-agent-acp";
pub const ADAPTER_VERSION: &str = "0.117.1";

/// What a session tells the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    /// More of Claude's reply.
    Text(String),
    /// More of Claude's visible reasoning, when it shares it.
    Thought(String),
    /// Claude started a tool call.
    ToolStarted { id: String, title: String },
    /// A tool call finished (`ok: false`: failed or refused).
    ToolFinished { id: String, ok: bool },
    /// Claude's current plan, replacing the last one.
    Plan(Vec<PlanStep>),
    /// The session got a title.
    Title(String),
    /// Context used of the model's window, in tokens.
    Usage { used: u64, size: u64 },
    /// What a `termon` tool did, for the audit log.
    Audit(AuditEntry),
    /// The turn ended. `Err` holds a reason to show.
    TurnEnded(Result<StopReason, String>),
    /// The settings the user can change, with their current values.
    Options(Vec<SessionOption>),
    /// A message for the user that isn't Claude's: a setting that couldn't
    /// be changed, for example.
    Notice(String),
    /// Claude suggests a command for the user's own terminal. Nothing is
    /// typed or run unless the user chooses to.
    Suggested { command: String },
    /// A host's part in a fleet command.
    Fleet {
        host: String,
        name: String,
        run: HostRun,
    },
    /// How a plan's rollout is going.
    Rollout(termon_rollout::Progress),
}

/// Where one host is in a fleet command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostRun {
    Running,
    /// Finished; `ok` is exit status 0.
    Done {
        ok: bool,
    },
    /// Didn't run or didn't finish: the reason.
    Failed(String),
}

/// A setting of the session: which model, or how hard Claude thinks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOption {
    pub id: String,
    pub name: String,
    pub kind: OptionKind,
    /// The chosen value, one of `choices`.
    pub current: String,
    pub choices: Vec<Choice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKind {
    Model,
    /// Reasoning effort.
    Effort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStep {
    pub text: String,
    pub done: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Claude finished.
    Done,
    /// The user stopped it.
    Cancelled,
    /// It hit a limit (tokens, turns) or refused.
    Limited,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub action: String,
    /// The `termon` tool: `run_command`, `read_file`, `list_dir`, `write_file`,
    /// `suggest_command`, or a fleet tool (`fleet_hosts`, `fleet_run`,
    /// `fleet_read_file`, `fleet_list_dir`, `submit_plan`).
    pub tool: &'static str,
    pub outcome: Outcome,
    /// What the tool returned, for the user to see: a command's status and
    /// output, a file's text, a listing, or the error. Capped at
    /// [`OUTPUT_SHOWN`] bytes.
    pub output: Option<String>,
}

/// How much of a tool's output the UI is given.
pub const OUTPUT_SHOWN: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It ran; `ok` is a zero exit status or a successful read or write.
    Ran {
        ok: bool,
    },
    Failed,
    Denied,
    Forbidden,
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("couldn’t start the agent: {0}")]
    Start(String),
    #[error("the agent stopped")]
    Gone,
    #[error("the agent refused: {0}")]
    Protocol(String),
}
