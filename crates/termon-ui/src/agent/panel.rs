//! The agent panel, laid out like Zed's agent panel: a thread header, the
//! conversation, and a message box with the thread's settings under it.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement as _,
    spinner::Spinner,
    text::TextView,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FollowMode, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, ListAlignment, ListState,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, WeakEntity, Window, div, list, prelude::FluentBuilder as _, px,
};
use termon_agent::{
    Action, AgentEvent, AgentSession, ApprovalRequest, Decision, FleetStop, HostRun, Mode,
    OptionKind, Policy, SessionControl, SessionOption, StopReason, approvals,
};
use termon_core::SessionInput;
use termon_hosts::HostId;
use termon_settings::{AgentMode, AgentProvider, AgentSettings, HostAccess};

use super::diff::Kind;
use super::options::{Preferred, button_label, from_saved, next_change, shown, to_saved};
use super::providers::{
    about_sign_in, agent_name, custom_trusted, offered, privacy, starting_provider,
};
use super::thread::{Item, Rollout, Thread, ToolState, stage_line, state_text, tool_name};
use crate::settings::SettingsModel;
use crate::theme::colors::colors;
use crate::theme::tokens::{RADIUS_SM, RADIUS_XS};

/// Most events applied in one UI update.
const EVENT_BATCH: usize = 256;

/// The panel's width beside the terminal.
const WIDTH: f32 = 420.;

/// What the terminal asks the agent about its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Question {
    Explain,
    Fix,
}

/// The most terminal text sent with a question; longer text keeps its end.
const QUESTION_TEXT: usize = 12 * 1024;

/// The message for `question` about `text`, from the terminal.
pub(crate) fn question_message(question: Question, text: &str) -> String {
    let text = text.trim_matches('\n');
    let mut start = text.len().saturating_sub(QUESTION_TEXT);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let cut = if start > 0 { "…\n" } else { "" };
    // A fence longer than any run of backticks in the text.
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let ask = match question {
        Question::Explain => "Explain this, from my terminal on this server:",
        Question::Fix => {
            "This came up in my terminal on this server. What went wrong, and how do I \
             fix it? Look around before suggesting a fix, and don't change anything \
             without asking."
        }
    };
    format!("{ask}\n\n{fence}\n{cut}{}\n{fence}", &text[start..])
}

/// Why the panel can't start a thread, from Settings → AI agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    /// The agent is off everywhere.
    Disabled,
    /// The agent is off for this host.
    HostOff,
}

/// The thread mode a new thread starts in.
fn start_mode(mode: AgentMode) -> Mode {
    match mode {
        AgentMode::AutoRead => Mode::AutoRead,
        AgentMode::AskAll => Mode::AskAll,
    }
}

fn agent_settings(cx: &App) -> AgentSettings {
    SettingsModel::global(cx).read(cx).settings().agent.clone()
}

/// What Termon knows about `host`, for Claude's first turn.
fn server_facts(host: HostId, cx: &App) -> termon_agent::ServerFacts {
    let store = crate::hosts::HostStore::global(cx);
    let Some(saved) = store.read(cx).host(host) else {
        return termon_agent::ServerFacts::default();
    };
    let user = if saved.username.is_empty() {
        String::new()
    } else {
        format!("{}@", saved.username)
    };
    termon_agent::ServerFacts {
        name: saved.name.clone(),
        address: format!("{user}{}:{}", saved.hostname, saved.port),
        os: (saved.os != termon_hosts::HostOs::Unknown).then(|| saved.os.label().to_owned()),
        tags: saved.tags.clone(),
        read_only: false,
    }
}

/// Changes what the agent may do on `host`.
fn set_access(host: HostId, access: HostAccess, window: &mut Window, cx: &mut App) {
    let host = host.to_string();
    crate::settings::change(move |s| s.agent.set_access(&host, access), window, cx);
}

fn access_label(access: HostAccess) -> &'static str {
    match access {
        HostAccess::Full => "Full access",
        HostAccess::ReadOnly => "Read-only",
        HostAccess::Off => "Off",
        HostAccess::Autonomous => "Autonomous",
    }
}

pub(crate) enum AgentPanelEvent {
    /// The user closed the panel.
    Close,
    /// The panel wants the whole tab (`true`) or its place beside the
    /// terminal back.
    Wide(bool),
    /// Type this at the tab's prompt, without running it.
    TypeCommand(String),
    /// The fleet thread's job changed: renamed, its report saved, or a
    /// turn ended.
    JobChanged,
}

/// Where the panel's session is. Whether a turn is running, the queued
/// first message and the session's control only exist in the states that
/// have them.
enum Phase {
    /// No session: the next message starts one.
    Off,
    /// The session is opening. `queued` is the first message, sent once
    /// it's ready; while there is one, the panel is busy.
    Starting { queued: Option<String> },
    /// The session is open; `busy` while a turn runs.
    Ready { control: SessionControl, busy: bool },
}

impl Phase {
    fn busy(&self) -> bool {
        match self {
            Phase::Off => false,
            Phase::Starting { queued } => queued.is_some(),
            Phase::Ready { busy, .. } => *busy,
        }
    }

    fn control(&self) -> Option<&SessionControl> {
        match self {
            Phase::Ready { control, .. } => Some(control),
            _ => None,
        }
    }
}

/// A row of the thread: an item, with the tool call its card stands for.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Row {
    item: usize,
    tool: Option<usize>,
    /// Changes when the row's height might.
    key: u64,
}

/// What a panel's thread works on.
#[derive(Clone)]
pub(crate) enum Target {
    /// The tab's server.
    Host(HostId),
    /// The fleet; `scope` is read when a thread starts.
    Fleet {
        scope: Entity<InputState>,
        stop: FleetStop,
    },
}

/// One tab's thread with Claude, or the fleet's.
pub(crate) struct AgentPanel {
    target: Target,
    /// The tab's connection; it outlives reconnections.
    input: Option<SessionInput>,
    online: bool,
    phase: Phase,
    thread: Thread,
    plan_open: bool,
    /// Thinking blocks the user opened.
    open_thoughts: HashSet<usize>,
    /// Outputs shown the other way from their default.
    flipped_outputs: HashSet<usize>,
    /// Each host's part in the fleet thread's commands: id, name, state.
    runs: Vec<(String, String, HostRun)>,
    /// The open fleet session's scope, fixed when it opened.
    session_scope: Option<String>,
    /// The open fleet session's backend, to give it new levels.
    fleet_servers: Option<termon_core::FleetServers>,
    /// Fleet Bypass permissions: Ask hosts run without asking, for this
    /// thread only.
    fleet_bypass: bool,
    /// Which agent the next session runs; picked in the toolbar.
    provider: AgentProvider,
    /// Which agent the open session runs.
    session_provider: Option<AgentProvider>,
    /// The kinds of Claude's options already matched to the user's choice
    /// in this session (or picked in it).
    options_done: Vec<OptionKind>,
    /// What the next fleet session's job is.
    job_kind: termon_core::JobKind,
    /// The open fleet session's job, once it's stored.
    job: Option<termon_core::JobId>,
    /// The running turn's reply is the job's report.
    report_turn: bool,
    /// A report whose turn ended before its job was stored.
    pending_report: Option<String>,
    /// Waits for the open fleet session's job to be stored; dropped with
    /// the session, so a dead session's job is never taken.
    _job_lookup: Option<Task<()>>,
    /// Opens a session for the new scope once the user stops typing.
    _rewarm: Option<Task<()>>,
    policy: Policy,
    /// The panel fills the tab.
    wide: bool,
    composer: Entity<TextareaState>,
    /// When each open countdown card's plan starts on its own, by item.
    countdowns: HashMap<usize, Instant>,
    /// A one-second ticker runs while a countdown card is open.
    ticking: bool,
    /// The thread's list, built only where it's in view. It follows the
    /// bottom as it grows: off once the user scrolls up, on again at the
    /// bottom or when they send.
    list: ListState,
    /// What each of the thread's rows shows.
    rows: Vec<Row>,
    /// Times rendered, for tests.
    #[cfg(test)]
    renders: usize,
    /// The questions `ask_for_test` asked, kept so they stay open.
    #[cfg(test)]
    asked: Vec<termon_agent::BoxFuture<Decision>>,
    /// When the last message was sent, until Claude's first answer: for the
    /// timing log.
    sent_at: Option<std::time::Instant>,
    /// The open session's event and approval loops; dropping them ends it.
    _session: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AgentPanelEvent> for AgentPanel {}

impl Focusable for AgentPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }
}

/// The name and icon of a `termon` tool, from the adapter's title for it.
fn tool_label(title: &str) -> (IconName, SharedString) {
    match tool_name(title) {
        "run_command" => (IconName::SquareTerminal, "Run command".into()),
        "read_file" => (IconName::FileText, "Read file".into()),
        "list_dir" => (IconName::Folder, "List folder".into()),
        "write_file" => (IconName::Pencil, "Edit file".into()),
        "fleet_run" => (IconName::SquareTerminal, "Run on hosts".into()),
        "fleet_hosts" => (IconName::Server, "List hosts".into()),
        "fleet_read_file" => (IconName::FileText, "Read file".into()),
        "fleet_list_dir" => (IconName::Folder, "List folder".into()),
        "submit_plan" => (IconName::ListChecks, "Plan".into()),
        _ => (IconName::Sparkles, title.to_owned().into()),
    }
}

/// A tool call's progress: a spinner, a check or a cross.
fn tool_status(state: ToolState, c: &crate::theme::colors::DesignColors) -> AnyElement {
    match state {
        ToolState::Running => Spinner::new().xsmall().into_any_element(),
        ToolState::Done => Icon::new(IconName::Check)
            .xsmall()
            .text_color(c.success)
            .into_any_element(),
        ToolState::Failed => Icon::new(IconName::CircleX)
            .xsmall()
            .text_color(c.danger)
            .into_any_element(),
    }
}

/// A choice's name without its note: "Default (recommended)" → "Default".
use crate::actions::with_keys as keys;

fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::AutoRead => "Auto-read",
        Mode::AskAll => "Ask always",
        Mode::Bypass => "Bypass permissions",
    }
}

/// Tokens as "12k" / "1M".
fn tokens(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{}M", n / 1_000_000),
        n if n >= 1_000 => format!("{}k", n / 1_000),
        n => n.to_string(),
    }
}

impl AgentPanel {
    pub(crate) fn new(
        host: HostId,
        input: Option<SessionInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_target(Target::Host(host), input, window, cx)
    }

    /// A panel whose threads work on the fleet in `scope`.
    pub(crate) fn fleet(
        scope: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let stop = FleetStop::new();
        Self::with_target(Target::Fleet { scope, stop }, None, window, cx)
    }

    fn with_target(
        target: Target,
        input: Option<SessionInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 12)
                .submit_on_enter(true)
                .placeholder("Ask anything — ⇧Enter for a new line")
        });
        let settings = agent_settings(cx);
        let access = match &target {
            Target::Host(host) => settings.access(&host.to_string()),
            Target::Fleet { .. } => HostAccess::Full,
        };
        let follow = cx.observe(&SettingsModel::global(cx), |this, _, cx| {
            this.follow_settings(cx)
        });
        let subscription = cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.send(window, cx);
                }
            },
        );
        let fleet = matches!(target, Target::Fleet { .. });
        let mut subscriptions = vec![subscription, follow];
        if let Target::Fleet { scope, .. } = &target {
            // Any change to the box, typed or set; unchanged text is a no-op.
            subscriptions.push(cx.observe(scope, |this, _, cx| this.scope_changed(cx)));
        }
        Self {
            target,
            // The fleet has no tab connection; its hosts connect per command.
            online: input.is_some() || fleet,
            input,
            phase: Phase::Off,
            thread: Thread::default(),
            plan_open: false,
            open_thoughts: HashSet::new(),
            flipped_outputs: HashSet::new(),
            runs: Vec::new(),
            session_scope: None,
            fleet_servers: None,
            fleet_bypass: false,
            provider: starting_provider(&settings, fleet),
            session_provider: None,
            options_done: Vec::new(),
            job_kind: termon_core::JobKind::Chat,
            job: None,
            report_turn: false,
            pending_report: None,
            _job_lookup: None,
            _rewarm: None,
            policy: Policy {
                mode: start_mode(settings.mode),
                read_only: access == HostAccess::ReadOnly,
            },
            // The fleet's panel fills its page.
            wide: fleet,
            composer,
            countdowns: HashMap::new(),
            ticking: false,
            list: following(),
            rows: Vec::new(),
            #[cfg(test)]
            renders: 0,
            #[cfg(test)]
            asked: Vec::new(),
            sent_at: None,
            _session: Vec::new(),
            _subscriptions: subscriptions,
        }
    }

    /// The tab has a shell (again).
    pub(crate) fn connected(&mut self, input: SessionInput, cx: &mut Context<Self>) {
        self.input = Some(input);
        self.online = true;
        cx.notify();
    }

    pub(crate) fn disconnected(&mut self, cx: &mut Context<Self>) {
        self.online = false;
        cx.notify();
    }

    pub(crate) fn set_wide(&mut self, wide: bool, cx: &mut Context<Self>) {
        self.wide = wide;
        cx.notify();
    }

    /// The tab's server; `None` for the fleet.
    fn host(&self) -> Option<HostId> {
        match &self.target {
            Target::Host(host) => Some(*host),
            Target::Fleet { .. } => None,
        }
    }

    /// What may happen on this host, per Settings → AI agent. The fleet
    /// is `Full`: its levels apply per host, in the session.
    fn access(&self, cx: &App) -> HostAccess {
        match self.host() {
            Some(host) => agent_settings(cx).access(&host.to_string()),
            None => HostAccess::Full,
        }
    }

    fn gate(&self, cx: &App) -> Option<Gate> {
        let settings = agent_settings(cx);
        if !settings.enabled {
            Some(Gate::Disabled)
        } else if self.host().is_some() && self.access(cx) == HostAccess::Off {
            Some(Gate::HostOff)
        } else {
            None
        }
    }

    /// Whether a turn is running (or a first message waits for one).
    pub(crate) fn is_busy(&self) -> bool {
        self.phase.busy()
    }

    /// Each host's part in the fleet thread's commands: id, name, state.
    pub(crate) fn host_runs(&self) -> &[(String, String, HostRun)] {
        &self.runs
    }

    /// The title of the plan rolling out now, if one is.
    pub(crate) fn rollout_title(&self) -> Option<SharedString> {
        self.thread.running_rollout().cloned()
    }

    /// Whether a plan this panel started is still rolling out: its
    /// thread stays (no new thread) until it reports, even after the turn.
    pub(crate) fn plan_running(&self) -> bool {
        self.thread.running_rollout().is_some()
    }

    /// Before the session ends under a running plan: its cards close and
    /// the plan is hard-stopped, since its report can't reach this thread
    /// any more.
    fn halt_fleet(&mut self) {
        let Target::Fleet { stop, .. } = &self.target else {
            return;
        };
        self.thread.close_withdrawn();
        self.thread.expire_questions();
        stop.stop();
        self.thread.abandon_rollout();
    }

    /// Stops every running fleet command and the turn.
    pub(crate) fn stop_all(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
    }

    /// The scope the fleet's open session works on, if one is open.
    pub(crate) fn session_scope(&self) -> Option<&str> {
        self.session_scope.as_deref()
    }

    /// The scope box's text, as a session would take it. Empty is no
    /// hosts, never all of them.
    fn scope_text(&self, cx: &App) -> Option<String> {
        match &self.target {
            Target::Fleet { scope, .. } => Some(scope.read(cx).value().trim().to_owned()),
            Target::Host(_) => None,
        }
    }

    /// A fleet panel whose hosts aren't chosen yet: nothing may start.
    fn needs_scope(&self, cx: &App) -> bool {
        self.scope_text(cx).is_some_and(|scope| scope.is_empty())
    }

    /// Ends the session, if any: the next message starts a new one.
    fn end_session(&mut self) {
        self._session.clear();
        self.phase = Phase::Off;
        self.forget_session();
    }

    /// What belonged to the session that ended: its scope, backend and job.
    fn forget_session(&mut self) {
        // Fleet Bypass ends with the session: the next one starts asking.
        if self.fleet_bypass {
            self.fleet_bypass = false;
            if let Some(servers) = &self.fleet_servers {
                servers.set_bypass(false);
            }
            if !self.thread.is_empty() {
                self.thread
                    .notice("Bypass permissions is off: the session ended.");
            }
        }
        self.options_done.clear();
        self.thread.clear_options();
        self.session_provider = None;
        self.session_scope = None;
        self.fleet_servers = None;
        self.job = None;
        self.report_turn = false;
        self.pending_report = None;
        self._job_lookup = None;
    }

    /// The open fleet thread's job, once it's stored.
    pub(crate) fn job(&self) -> Option<termon_core::JobId> {
        self.job
    }

    /// The scope box changed. A session's scope is fixed when it opens, so
    /// an idle session for another scope ends; an empty thread warms up
    /// again with the new scope once the typing stops.
    fn scope_changed(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.scope_text(cx) else {
            return;
        };
        let Some(open) = self.session_scope.as_deref() else {
            return;
        };
        if open == scope || self.phase.busy() || self.plan_running() {
            return;
        }
        self.end_session();
        if scope.is_empty() {
            if !self.thread.is_empty() {
                self.thread
                    .notice("No hosts are chosen: choose hosts before your next message.");
            }
        } else if self.thread.is_empty() {
            self._rewarm = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let _ = this.update(cx, |this, cx| this.warm(cx));
            }));
        } else {
            self.thread.notice(format!(
                "Scope changed to {scope}: your next message starts a new thread with it."
            ));
        }
        self.changed(cx);
    }

    /// Settings changed: a thread that may no longer run, or runs with
    /// other rights than the host now has, ends. The next message starts
    /// one under the new settings.
    fn follow_settings(&mut self, cx: &mut Context<Self>) {
        self.follow_agent(cx);
        // The fleet's levels apply from the next command on.
        if let Some(servers) = &self.fleet_servers {
            let settings = agent_settings(cx);
            servers.set_rules(termon_core::fleet_rules(&settings));
        }
        let read_only = self.access(cx) == HostAccess::ReadOnly;
        let gated = self.gate(cx).is_some();
        if read_only != self.policy.read_only || gated {
            let open = !matches!(self.phase, Phase::Off);
            self.policy.read_only = read_only;
            if open || (gated && self.plan_running()) {
                // Turned off: a running plan is stopped, not left unseen.
                if gated {
                    self.halt_fleet();
                }
                self.end_session();
                if !self.thread.is_empty() {
                    self.thread.notice(if gated {
                        "The agent was turned off; this thread ended."
                    } else if read_only {
                        "This host is read-only for the agent now: the next message starts a \
                         thread that can only read."
                    } else {
                        "This host allows commands and edits again: the next message starts a \
                         new thread."
                    });
                }
            }
        }
        self.changed(cx);
    }

    /// The thread changed: its rows follow, then it's drawn again. Every
    /// change to the thread ends here, so drawing it does no bookkeeping.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.sync_rows();
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_owned();
        if text.is_empty() || self.phase.busy() || self.gate(cx).is_some() || self.needs_scope(cx) {
            return;
        }
        if self.submit(text.clone(), text, cx) {
            self.composer
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    /// Sends `prompt`, shown in the thread as `shown`; opens a session
    /// first if none is. Whether it went out (or waits for the session).
    fn submit(&mut self, shown: String, prompt: String, cx: &mut Context<Self>) -> bool {
        match &mut self.phase {
            Phase::Ready { control, busy } => {
                if !control.prompt(prompt) {
                    self.session_lost(cx);
                    return false;
                }
                *busy = true;
                self.thread.said(shown);
            }
            Phase::Off => {
                if matches!(self.target, Target::Host(_)) && self.input.is_none() {
                    self.thread.notice("Connect to the server first.");
                    self.changed(cx);
                    return false;
                }
                self.thread.said(shown);
                self.start(Some(prompt), cx);
            }
            // Warming up: it goes out as soon as the session is ready.
            Phase::Starting { queued } => {
                *queued = Some(prompt);
                self.thread.said(shown);
            }
        }
        self.list.set_follow_mode(FollowMode::Tail);
        self.sent_at = Some(std::time::Instant::now());
        self.changed(cx);
        true
    }

    /// Whether Write report can ask now: the thread's job is stored and
    /// no turn is running.
    pub(crate) fn can_write_report(&self) -> bool {
        self.job.is_some() && matches!(self.phase, Phase::Ready { busy: false, .. })
    }

    /// Asks Claude for the job's report; its reply is saved as the report
    /// when the turn ends.
    pub(crate) fn write_report(&mut self, cx: &mut Context<Self>) {
        if !self.can_write_report() {
            return;
        }
        self.report_turn = self.submit(
            "Write the report".into(),
            termon_agent::REPORT_PROMPT.into(),
            cx,
        );
    }

    /// Whether Check all servers can start: the agent is on and no plan
    /// holds the thread.
    pub(crate) fn can_check_all(&self, cx: &App) -> bool {
        matches!(self.target, Target::Fleet { .. })
            && !self.plan_running()
            && self.gate(cx).is_none()
            && !self.needs_scope(cx)
    }

    /// Ends the thread and starts a health check of every host in scope,
    /// read-only; its first reply is saved as the job's report.
    pub(crate) fn check_all_servers(&mut self, cx: &mut Context<Self>) {
        if !self.can_check_all(cx) {
            return;
        }
        self.reset_thread(cx);
        self.job_kind = termon_core::JobKind::Health;
        let sent = self.submit(
            "Check all servers".into(),
            termon_agent::HEALTH_CHECK_PROMPT.into(),
            cx,
        );
        self.job_kind = termon_core::JobKind::Chat;
        // A scope that doesn't parse opens nothing.
        self.report_turn = sent && !matches!(self.phase, Phase::Off);
    }

    /// Puts `message` in the message box and sends it, if the agent may
    /// run here. Otherwise it waits in the box for the user.
    pub(crate) fn ask_about(
        &mut self,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer
            .update(cx, |input, cx| input.set_value(message, window, cx));
        if self.gate(cx).is_none() && !self.phase.busy() {
            self.send(window, cx);
        }
        cx.notify();
    }

    /// Opens a session; `queued` goes out once it's ready.
    fn start(&mut self, queued: Option<String>, cx: &mut Context<Self>) {
        if self.gate(cx).is_some() || self.needs_scope(cx) {
            return;
        }
        let (approver, mut asks) = approvals();
        let agent = crate::core(cx).agent();
        let settings = agent_settings(cx);
        let config = agent.adapter_config(self.provider(), &settings);
        type Opening =
            std::pin::Pin<Box<dyn Future<Output = Result<AgentSession, termon_core::CoreError>>>>;
        let mut job_lookup = None;
        let opening: Opening = match &self.target {
            Target::Host(host) => {
                let Some(input) = self.input.clone() else {
                    return;
                };
                let (host, policy) = (*host, self.policy);
                let facts = server_facts(host, cx);
                Box::pin(async move {
                    agent
                        .open_session(config.await?, host, input, facts, policy, approver)
                        .await
                })
            }
            Target::Fleet { stop, .. } => {
                let scope = self.scope_text(cx).unwrap_or_default();
                // Termon holds every tool to the scope, so it has to parse.
                let target = match termon_agent::Target::parse(&scope) {
                    Ok(target) => target,
                    Err(why) => {
                        if queued.is_some() {
                            self.thread.notice(format!("Check the scope: {why}"));
                        }
                        return;
                    }
                };
                let kind = self.job_kind;
                let servers =
                    agent.fleet_servers(termon_core::fleet_rules(&settings), target, kind);
                let stored = servers.clone();
                job_lookup = Some(cx.spawn(async move |this, cx| {
                    let id = stored.job_id().await;
                    drop(stored);
                    let _ = this.update(cx, |this, cx| this.job_stored(id, kind, cx));
                }));
                // A session opened while Bypass is on gets it at once.
                servers.set_bypass(self.fleet_bypass);
                self.session_scope = Some(scope.clone());
                self.fleet_servers = Some(servers.clone());
                let backend = std::sync::Arc::new(servers);
                let stop = stop.clone();
                Box::pin(async move {
                    agent
                        .open_fleet_session(config.await?, backend, stop, scope, approver)
                        .await
                })
            }
        };
        self.session_provider = Some(self.provider());
        self.phase = Phase::Starting { queued };
        let events = cx.spawn(async move |this, cx| {
            let AgentSession {
                mut events,
                control,
            } = match opening.await {
                Ok(session) => session,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| this.failed(error.to_string(), cx));
                    return;
                }
            };
            if this.update(cx, |this, cx| this.ready(control, cx)).is_err() {
                return;
            }
            loop {
                // Everything that has arrived goes in one update: a fast
                // stream is drawn once per batch, not once per chunk.
                let Some(first) = events.recv().await else {
                    let _ = this.update(cx, |this, cx| this.session_lost(cx));
                    return;
                };
                let mut batch = vec![first];
                while batch.len() < EVENT_BATCH {
                    match events.try_recv() {
                        Ok(event) => batch.push(event),
                        Err(_) => break,
                    }
                }
                let alive = this.update(cx, |this, cx| {
                    let mut changed = false;
                    for event in batch {
                        changed |= this.apply(event, cx);
                    }
                    if changed {
                        this.changed(cx);
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        });
        let questions = cx.spawn(async move |this, cx| {
            while let Some(request) = asks.recv().await {
                if this.update(cx, |this, cx| this.ask(request, cx)).is_err() {
                    return;
                }
            }
        });
        self._session = vec![events, questions];
        self._job_lookup = job_lookup;
    }

    /// The fleet session's job is stored (`id`), or couldn't be (`None`).
    fn job_stored(
        &mut self,
        id: Option<termon_core::JobId>,
        kind: termon_core::JobKind,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = id else {
            tracing::warn!("this fleet thread isn't kept as a job");
            return;
        };
        self.job = Some(id);
        let title = match self.thread.title() {
            Some(title) => Some(title.to_string()),
            None => (kind == termon_core::JobKind::Health).then(|| "Health check".to_owned()),
        };
        if let Some(title) = title {
            self.title_job(&title, cx);
        }
        if let Some(report) = self.pending_report.take() {
            self.save_report(report, cx);
        }
        cx.notify();
    }

    /// The job's title follows the thread's.
    fn title_job(&self, title: &str, cx: &mut Context<Self>) {
        let Some(job) = self.job else {
            // Set once the job is stored.
            return;
        };
        let set = crate::core(cx).fleet_jobs().set_title(job, title);
        cx.spawn(async move |this, cx| match set.await {
            Ok(()) => {
                let _ = this.update(cx, |_, cx| cx.emit(AgentPanelEvent::JobChanged));
            }
            Err(error) => tracing::warn!(%error, "couldn't rename the fleet job"),
        })
        .detach();
    }

    /// A turn ended (`done`: it finished). A report turn's reply is saved.
    fn turn_ended(&mut self, done: bool, cx: &mut Context<Self>) {
        if !matches!(self.target, Target::Fleet { .. }) {
            return;
        }
        if std::mem::take(&mut self.report_turn) {
            let reply = self.thread.last_reply();
            if !done {
                self.thread
                    .notice("No report saved: the turn didn't finish.");
            } else if reply.trim().is_empty() {
                self.thread.notice("No report saved: the reply was empty.");
            } else if self.job.is_some() {
                self.save_report(reply, cx);
            } else {
                self.pending_report = Some(reply);
            }
        }
        cx.emit(AgentPanelEvent::JobChanged);
    }

    /// Saves the open thread's report through its job's writer, so it's
    /// written before the job ends even if the thread ends right away.
    fn save_report(&self, report: String, cx: &mut Context<Self>) {
        let (Some(_), Some(servers)) = (self.job, &self.fleet_servers) else {
            return;
        };
        let save = servers.save_report(&report);
        cx.spawn(async move |this, cx| {
            let saved = save.await;
            let _ = this.update(cx, |this, cx| match saved {
                Ok(()) => cx.emit(AgentPanelEvent::JobChanged),
                Err(error) => {
                    this.thread
                        .notice(format!("Couldn’t save the report: {error}"));
                    this.changed(cx);
                }
            });
        })
        .detach();
    }

    fn ready(&mut self, control: SessionControl, cx: &mut Context<Self>) {
        let queued = match &mut self.phase {
            Phase::Starting { queued } => queued.take(),
            _ => None,
        };
        let busy = queued.is_some();
        if let Some(text) = queued
            && !control.prompt(text)
        {
            self.session_lost(cx);
            return;
        }
        self.phase = Phase::Ready { control, busy };
        self.follow_preferences(cx);
        self.changed(cx);
    }

    fn failed(&mut self, error: String, cx: &mut Context<Self>) {
        let provider = self.session_provider.unwrap_or(self.provider);
        let queued = match std::mem::replace(&mut self.phase, Phase::Off) {
            Phase::Starting { queued } => queued,
            _ => None,
        };
        self.forget_session();
        // A warm start nobody waited for fails quietly; the first message
        // tries again and says what went wrong.
        if queued.is_none() && self.thread.is_empty() {
            tracing::warn!(%error, "the agent didn't warm up");
        } else {
            let name = agent_name(provider, &agent_settings(cx));
            let mut notice = format!("Couldn’t start {name}: {error}");
            if about_sign_in(&error) {
                let hint = termon_agent::profile(termon_core::provider_of(provider)).sign_in;
                notice = format!("{notice}\n{hint}");
            }
            self.thread.notice(notice);
        }
        self.changed(cx);
    }

    /// Opens the thread ahead of the first message, so that message
    /// doesn't wait for the adapter. Opening a session runs no model.
    pub(crate) fn warm(&mut self, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Off) {
            self.start(None, cx);
        }
    }

    /// The adapter went away: the next message starts a new thread.
    fn session_lost(&mut self, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Off) {
            return;
        }
        self.forget_session();
        self.phase = Phase::Off;
        self.thread.expire_questions();
        if !self.thread.is_empty() {
            self.thread
                .notice("The agent stopped. Your next message starts a new thread.");
        }
        self.changed(cx);
    }

    /// Takes in one event from the session. Whether anything shown changed.
    fn apply(&mut self, event: AgentEvent, cx: &mut Context<Self>) -> bool {
        if let Some(sent) = self.sent_at
            && matches!(
                event,
                AgentEvent::Text(_) | AgentEvent::Thought(_) | AgentEvent::ToolStarted { .. }
            )
        {
            tracing::info!(ms = sent.elapsed().as_millis() as u64, "agent first answer");
            self.sent_at = None;
        }
        if let (AgentEvent::TurnEnded(_), Phase::Ready { busy, .. }) = (&event, &mut self.phase) {
            *busy = false;
        }
        if let AgentEvent::Fleet { host, name, run } = event {
            match self.runs.iter_mut().find(|(id, ..)| *id == host) {
                Some(entry) => *entry = (host, name, run),
                None => self.runs.push((host, name, run)),
            }
            return true;
        }
        if let AgentEvent::Title(title) = &event {
            self.title_job(title, cx);
        }
        let ended = match &event {
            AgentEvent::TurnEnded(ended) => Some(matches!(ended, Ok(StopReason::Done))),
            _ => None,
        };
        let options = matches!(event, AgentEvent::Options(_));
        let sign_in = match &event {
            AgentEvent::TurnEnded(Err(error)) if about_sign_in(error) => {
                let provider = self.session_provider.unwrap_or(self.provider);
                Some(termon_agent::profile(termon_core::provider_of(provider)).sign_in)
            }
            _ => None,
        };
        let changed = self.thread.apply(event);
        if let Some(hint) = sign_in {
            self.thread.notice(hint);
        }
        if options {
            let kept = to_saved(self.thread.options());
            let provider = self.provider();
            if kept != agent_settings(cx).choices_for(provider).last_options {
                SettingsModel::global(cx).update(cx, |model, cx| {
                    model.update_in_background(
                        move |s| s.agent.choices_mut(provider).last_options = kept,
                        cx,
                    )
                });
            }
            self.follow_preferences(cx);
        }
        match ended {
            Some(done) => {
                self.turn_ended(done, cx);
                true
            }
            None => changed,
        }
    }

    fn ask(&mut self, request: ApprovalRequest, cx: &mut Context<Self>) {
        if let Action::RunPlan {
            starts_in: Some(secs),
            ..
        } = &request.action
        {
            let index = self.thread.items().len();
            self.countdowns
                .insert(index, Instant::now() + Duration::from_secs(*secs));
            self.tick(cx);
        }
        self.thread.ask(request);
        // Like a reply, it scrolls into view only while following.
        self.changed(cx);
    }

    /// Redraws every second while a plan counts down, and closes its card
    /// once the tool stops asking. The tool keeps the time; this only
    /// shows it.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            let mut wait = this
                .update(cx, |this, _| this.next_tick())
                .unwrap_or(Duration::from_secs(1));
            loop {
                cx.background_executor().timer(wait).await;
                let more = this.update(cx, |this, cx| {
                    if this.thread.close_withdrawn() {
                        this.changed(cx);
                    } else {
                        cx.notify();
                    }
                    let more = this.thread.counting_down();
                    if !more {
                        this.countdowns.clear();
                        this.ticking = false;
                    }
                    more.then(|| this.next_tick())
                });
                match more {
                    Ok(Some(next)) => wait = next,
                    _ => return,
                }
            }
        })
        .detach();
    }

    /// Whole seconds until the countdown card at `index` starts its plan.
    fn starts_in(&self, index: usize) -> Option<u64> {
        let deadline = self.countdowns.get(&index)?;
        Some(whole_secs(
            deadline.saturating_duration_since(Instant::now()),
        ))
    }

    /// How long until a countdown shows its next number: its next
    /// whole-second boundary, so no number is skipped.
    fn next_tick(&self) -> Duration {
        let now = Instant::now();
        self.countdowns
            .values()
            .map(|deadline| to_next_second(deadline.saturating_duration_since(now)))
            .min()
            .unwrap_or(Duration::from_secs(1))
    }

    /// Brings the thread's rows up to date with the items. A row whose
    /// key changed is measured again; the rest keep their heights.
    fn sync_rows(&mut self) {
        let pairs = self.thread.pairs();
        let paired: HashSet<usize> = pairs.iter().flatten().copied().collect();
        let rows: Vec<Row> = (0..pairs.len())
            .filter(|index| !paired.contains(index))
            .map(|item| Row {
                item,
                tool: pairs[item],
                key: self.row_key(item, pairs[item]),
            })
            .collect();
        let (old, new) = (&self.rows, &rows);
        let common = old.len().min(new.len());
        let first = (0..common).find(|&i| old[i] != new[i]).unwrap_or(common);
        if old.len() != new.len() {
            // Everything from the first change on: usually just the end.
            self.list.splice(first..old.len(), new.len() - first);
        } else if first < common {
            let last = (first..common)
                .rev()
                .find(|&i| old[i] != new[i])
                .unwrap_or(first);
            self.list.splice(first..last + 1, last + 1 - first);
        }
        self.rows = rows;
    }

    /// Whether the last thought is still coming in.
    fn thinking(&self, index: usize) -> bool {
        self.phase.busy() && index + 1 == self.thread.items().len()
    }

    /// Changes when the row's height might: its text grew, its state
    /// changed, or something in it was opened or closed.
    fn row_key(&self, index: usize, tool: Option<usize>) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let items = self.thread.items();
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        let tool_state = tool.and_then(|tool| match &items[tool] {
            Item::Tool { state, .. } => Some(*state as u8),
            _ => None,
        });
        tool_state.hash(&mut hash);
        self.open_thoughts.contains(&index).hash(&mut hash);
        self.flipped_outputs.contains(&index).hash(&mut hash);
        match &items[index] {
            Item::User(text) | Item::Notice(text) | Item::Suggestion(text) => {
                text.len().hash(&mut hash)
            }
            Item::Reply(text) => text.len().hash(&mut hash),
            Item::Thought(text) => {
                text.len().hash(&mut hash);
                self.thinking(index).hash(&mut hash);
            }
            Item::Tool {
                state,
                detail,
                output,
                ..
            } => {
                (*state as u8).hash(&mut hash);
                detail.as_ref().map(|text| text.len()).hash(&mut hash);
                output.as_ref().map(|text| text.len()).hash(&mut hash);
            }
            Item::Approval {
                request,
                answer,
                output,
                ..
            } => {
                request.is_some().hash(&mut hash);
                answer.map(|a| a as u8).hash(&mut hash);
                output.as_ref().map(|text| text.len()).hash(&mut hash);
                (self.policy.mode == Mode::AutoRead).hash(&mut hash);
            }
            Item::Rollout(r) => {
                r.states.len().hash(&mut hash);
                for (_, _, state) in r.hosts() {
                    state_text(state).hash(&mut hash);
                }
                r.batch.hash(&mut hash);
                r.waiting.hash(&mut hash);
                r.finished.hash(&mut hash);
            }
        }
        hash.finish()
    }

    /// One row of the thread, spaced like the rest.
    fn render_row(&self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(&Row {
            item: index, tool, ..
        }) = self.rows.get(row)
        else {
            return div().into_any_element();
        };
        let items = self.thread.items();
        let tool = tool.and_then(|tool| match &items[tool] {
            Item::Tool { state, .. } => Some(*state),
            _ => None,
        });
        div()
            .w_full()
            .px_3()
            .pb_3()
            .when(row == 0, |this| this.pt_3())
            .child(self.render_item(index, &items[index], tool, cx))
            .into_any_element()
    }

    fn toggle_output(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.flipped_outputs.remove(&index) {
            self.flipped_outputs.insert(index);
        }
        self.changed(cx);
    }

    fn answer(&mut self, index: usize, decision: Decision, cx: &mut Context<Self>) {
        if self.thread.answer(index, decision) {
            self.changed(cx);
        }
    }

    /// Whether the card's buttons are on screen.
    fn card_in_view(&self, index: usize) -> bool {
        let viewport = self.list.viewport_bounds();
        self.rows
            .iter()
            .position(|row| row.item == index)
            .and_then(|row| self.list.bounds_for_item(row))
            .is_some_and(|card| {
                card.bottom() > viewport.top() && card.bottom() <= viewport.bottom() + px(1.)
            })
    }

    /// Answers the oldest open card, from the keyboard.
    fn answer_first(&mut self, decision: Decision, cx: &mut Context<Self>) {
        let fleet = self.host().is_none();
        let Some((index, decision)) = self.thread.first_question(decision, fleet) else {
            return;
        };
        // Never answer a card the user can't see: show it first.
        if !self.card_in_view(index) {
            if let Some(row) = self.rows.iter().position(|row| row.item == index) {
                self.list.scroll_to_reveal_item(row);
            }
            cx.notify();
            return;
        }
        self.answer(index, decision, cx);
    }

    /// Ends the turn; on the fleet, every command it's running too. While
    /// the session is still opening, the queued message is dropped.
    fn stop(&mut self, cx: &mut Context<Self>) {
        // The cards close first, as not answered: Stop withdraws them too,
        // and a countdown card says "Started" only once its plan does.
        let closed = self.thread.close_withdrawn();
        if closed || self.thread.waiting_for_answer() {
            self.thread.expire_questions();
            self.sync_rows();
        }
        if let Target::Fleet { stop, .. } = &self.target {
            stop.stop();
        }
        if let Some(control) = self.phase.control() {
            control.cancel();
        } else if let Phase::Starting { queued } = &mut self.phase
            && queued.take().is_some()
        {
            self.end_session();
            self.thread.notice("Stopped.");
            self.changed(cx);
            return;
        }
        cx.notify();
    }

    fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A running plan reports to this thread: it stays until then.
        if self.plan_running() {
            return;
        }
        self.reset_thread(cx);
        self.warm(cx);
        window.focus(&self.composer.focus_handle(cx), cx);
        self.changed(cx);
    }

    /// Ends the session and clears the thread.
    fn reset_thread(&mut self, cx: &mut Context<Self>) {
        // Ending the session turns fleet Bypass off too.
        self.end_session();
        self.thread = Thread::default();
        self.runs.clear();
        self.open_thoughts.clear();
        self.flipped_outputs.clear();
        self.countdowns.clear();
        self.list = following();
        self.rows.clear();
        // Bypass is for one thread only.
        if self.policy.mode == Mode::Bypass {
            self.policy.mode = start_mode(agent_settings(cx).mode);
        }
    }

    /// Turns fleet Bypass on (after asking) or off.
    fn toggle_fleet_bypass(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fleet_bypass {
            self.set_fleet_bypass(false, cx);
            return;
        }
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title("Bypass permissions for this thread?")
                .description(
                    "Hosts at Ask run commands and read files without asking you, and \
                     plans on them start after the 10 s countdown. Off and Read-only \
                     hosts, forbidden commands and the read-only check still apply.",
                )
                .confirm()
                .ok_text("Turn on")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_fleet_bypass(true, cx));
                    true
                })
        });
    }

    fn set_fleet_bypass(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.fleet_bypass == on {
            return;
        }
        self.fleet_bypass = on;
        if let Some(servers) = &self.fleet_servers {
            servers.set_bypass(on);
        }
        self.thread.notice(if on {
            "Bypass permissions is on: hosts at Ask run commands, read files and start \
             plans without asking, until this session ends."
        } else {
            "Bypass permissions is off: hosts at Ask ask again."
        });
        self.changed(cx);
    }

    pub(crate) fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        self.policy.mode = mode;
        if let Some(control) = self.phase.control() {
            control.set_mode(mode);
        }
        // An open read card says what Auto-read allows.
        self.changed(cx);
    }

    /// The user picked `value` for Claude's `kind` option: it applies now if
    /// a session is open, and to every new thread from now on.
    fn set_option(
        &mut self,
        kind: OptionKind,
        id: String,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.options_done.contains(&kind) {
            self.options_done.push(kind);
        }
        if let Some(control) = self.phase.control() {
            control.set_option(id, value.clone());
        }
        let provider = self.provider();
        crate::settings::change(
            move |s| match kind {
                OptionKind::Model => s.agent.choices_mut(provider).model = Some(value),
                OptionKind::Effort => s.agent.choices_mut(provider).effort = Some(value),
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// Which agent this panel's threads run.
    fn provider(&self) -> AgentProvider {
        self.provider
    }

    /// The panel's agent may no longer be offered or allowed (its command
    /// changed, or it was removed): Claude Code runs instead.
    fn follow_agent(&mut self, cx: &mut Context<Self>) {
        let settings = agent_settings(cx);
        let fleet = self.host().is_none();
        let allowed = (self.provider != AgentProvider::Custom || custom_trusted(&settings))
            && offered(&settings, fleet).contains(&self.provider);
        if allowed {
            return;
        }
        self.provider = AgentProvider::Claude;
        if self
            .session_provider
            .is_some_and(|p| p != AgentProvider::Claude)
            && !self.phase.busy()
            && !self.plan_running()
        {
            self.end_session();
            if self.thread.is_empty() {
                self.warm(cx);
            } else {
                self.thread.notice(
                    "That agent changed in Settings: your next message starts a new thread \
                     with Claude Code.",
                );
            }
        }
    }

    /// Picks the agent for the next thread. The user's own agent asks once
    /// per command, since Termon can't switch off its own tools.
    fn pick_provider(
        &mut self,
        provider: AgentProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if provider == self.provider || self.phase.busy() || self.plan_running() {
            return;
        }
        let settings = agent_settings(cx);
        if provider == AgentProvider::Custom && !custom_trusted(&settings) {
            let command = settings.custom.trust_key();
            let this = cx.entity().downgrade();
            window.open_alert_dialog(cx, move |alert, _, _| {
                let (this, command) = (this.clone(), command.clone());
                alert
                    .title(format!(
                        "Use {}?",
                        agent_name(AgentProvider::Custom, &settings)
                    ))
                    .description(super::providers::CUSTOM_WARNING)
                    .confirm()
                    .ok_text("Use it")
                    .ok_variant(ButtonVariant::Danger)
                    .on_ok(move |_, window, cx| {
                        let command = command.clone();
                        let _ = this.update(cx, |this, cx| {
                            crate::settings::change(
                                move |s| {
                                    if !s.agent.custom_trusted.contains(&command) {
                                        s.agent.custom_trusted.push(command);
                                    }
                                },
                                window,
                                cx,
                            );
                            this.set_provider(AgentProvider::Custom, window, cx);
                        });
                        true
                    })
            });
            return;
        }
        self.set_provider(provider, window, cx);
    }

    fn set_provider(
        &mut self,
        provider: AgentProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.provider = provider;
        let fleet = self.host().is_none();
        crate::settings::change(
            move |s| {
                if fleet {
                    s.agent.fleet_provider = provider;
                } else {
                    s.agent.provider = provider;
                }
            },
            window,
            cx,
        );
        if !matches!(self.phase, Phase::Off) && self.session_provider != Some(provider) {
            self.end_session();
        }
        if self.thread.is_empty() {
            self.warm(cx);
        } else if self.session_provider.is_none() {
            let name = agent_name(provider, &agent_settings(cx));
            self.thread.notice(format!(
                "Your next message starts a new thread with {name}."
            ));
        }
        self.changed(cx);
    }

    /// Asks the open session for the user's model and effort, one at a time.
    fn follow_preferences(&mut self, cx: &mut Context<Self>) {
        let Some(control) = self.phase.control() else {
            return;
        };
        let choices = agent_settings(cx).choices_for(self.provider());
        let preferred = Preferred {
            model: choices.model.as_deref(),
            effort: choices.effort.as_deref(),
        };
        if let Some((id, value)) =
            next_change(self.thread.options(), preferred, &mut self.options_done)
        {
            control.set_option(id, value);
        }
    }

    fn toggle_thought(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.open_thoughts.remove(&index) {
            self.open_thoughts.insert(index);
        }
        self.changed(cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && self.phase.busy() {
            cx.stop_propagation();
            self.stop(cx);
        }
    }

    // Rendering

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        let title = self
            .thread
            .title()
            .cloned()
            .unwrap_or_else(|| "New Thread".into());
        let weak = cx.entity().downgrade();
        let fleet = self.host().is_none();
        let current = self.provider;
        let settings = agent_settings(cx);
        let agents: Vec<(AgentProvider, SharedString)> = offered(&settings, fleet)
            .into_iter()
            .map(|p| (p, SharedString::from(agent_name(p, &settings))))
            .collect();
        let current_name = SharedString::from(agent_name(current, &settings));
        let agent_menu = {
            let weak = weak.clone();
            move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                agents.iter().fold(menu, |menu, (provider, name)| {
                    let (weak, provider) = (weak.clone(), *provider);
                    menu.item(
                        PopupMenuItem::new(name.clone())
                            .accessibility_label(name.clone())
                            .checked(provider == current)
                            .on_click(move |_, window, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.pick_provider(provider, window, cx)
                                });
                            }),
                    )
                })
            }
        };
        h_flex()
            .h(px(40.))
            .flex_none()
            .pl_3()
            .pr_1()
            .gap_1()
            .border_b_1()
            .border_color(c.divider)
            .child(Icon::new(IconName::Sparkles).small().text_color(c.accent))
            .child(
                div()
                    .id("agent-title")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(title),
            )
            .child(
                Button::new("agent-provider")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Bot))
                    .label(current_name)
                    .tooltip("Which agent the next thread runs")
                    .disabled(self.phase.busy())
                    .dropdown_caret(true)
                    .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, agent_menu),
            )
            .children(self.thread.usage().map(|(used, size)| {
                div()
                    .id("agent-usage")
                    .flex_none()
                    .px_1()
                    .text_xs()
                    .text_color(c.muted)
                    .child(format!("{} / {}", tokens(used), tokens(size)))
            }))
            .child(
                Button::new("agent-new")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::Plus))
                    .disabled(self.plan_running())
                    .tooltip(if self.plan_running() {
                        "A plan is still running"
                    } else {
                        "New thread"
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.new_thread(window, cx))),
            )
            .when(self.host().is_some(), |this| {
                this.child(
                    Button::new("agent-wide")
                        .ghost()
                        .small()
                        .icon(Icon::new(if self.wide {
                            IconName::Minimize2
                        } else {
                            IconName::Maximize2
                        }))
                        .tooltip(if self.wide {
                            "Back beside the terminal"
                        } else {
                            "Fill the tab"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.emit(AgentPanelEvent::Wide(!this.wide));
                        })),
                )
                .child(
                    Button::new("agent-close")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::X))
                        .tooltip(keys("Close", "⌘⇧I", "Ctrl+Shift+I"))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(AgentPanelEvent::Close))),
                )
            })
    }

    fn render_item(
        &self,
        index: usize,
        item: &Item,
        tool: Option<ToolState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = colors(cx);
        let id = |name: &str| SharedString::from(format!("{name}-{index}"));
        match item {
            Item::User(text) => div()
                .id(id("agent-user"))
                .test_support()
                .w_full()
                .px_3()
                .py_2()
                .rounded(RADIUS_SM)
                // The page fill on the panel's surface sets it apart.
                .bg(c.bg)
                .text_sm()
                .child(text.clone())
                .into_any_element(),
            Item::Reply(text) => div()
                .id(id("agent-reply"))
                .test_support()
                .w_full()
                .text_sm()
                .child(TextView::markdown(
                    SharedString::from(format!("agent-reply-text-{index}")),
                    text.clone(),
                ))
                .into_any_element(),
            Item::Thought(text) => {
                let open = self.open_thoughts.contains(&index);
                let live = self.thinking(index);
                v_flex()
                    .id(id("agent-thought"))
                    .test_support()
                    .gap_1()
                    .child(
                        h_flex()
                            .id(id("agent-thought-toggle"))
                            .gap_1()
                            .text_xs()
                            .text_color(c.muted)
                            .cursor_pointer()
                            .hover(|s| s.text_color(c.fg))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.toggle_thought(index, cx)),
                            )
                            .child(
                                Icon::new(if open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .xsmall(),
                            )
                            .child(if live { "Thinking…" } else { "Thought" }),
                    )
                    .when(open, |this| {
                        this.child(
                            div()
                                .pl_4()
                                .text_xs()
                                .text_color(c.muted)
                                .child(text.clone()),
                        )
                    })
                    .into_any_element()
            }
            Item::Tool {
                title,
                state,
                detail,
                output,
                ..
            } => {
                let (icon, label) = tool_label(title);
                let label = detail.clone().unwrap_or(label);
                let is_command = matches!(tool_name(title), "run_command" | "fleet_run");
                v_flex()
                    .id(id("agent-tool"))
                    .test_support()
                    .w_full()
                    .rounded(RADIUS_SM)
                    .border_1()
                    .border_color(c.border)
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .gap_2()
                            .text_xs()
                            .text_color(c.fg_2)
                            .child(Icon::new(icon).xsmall().text_color(c.muted))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(label),
                            )
                            .child(tool_status(*state, &c)),
                    )
                    .children(
                        output
                            .clone()
                            .map(|text| self.render_output(index, text, is_command, cx)),
                    )
                    .into_any_element()
            }
            Item::Approval { action, output, .. } => {
                let card = self.render_approval(index, item, tool, cx);
                match output {
                    // The output sits in the card, under its answer.
                    Some(text) => v_flex()
                        .w_full()
                        .gap_0()
                        .child(card)
                        .child(self.render_output(
                            index,
                            text.clone(),
                            matches!(action, Action::RunCommand { .. } | Action::RunOn { .. }),
                            cx,
                        ))
                        .into_any_element(),
                    None => card,
                }
            }
            Item::Suggestion(command) => self.render_suggestion(index, command, cx),
            Item::Rollout(r) => self.render_rollout(index, r, cx),
            Item::Notice(text) => h_flex()
                .id(id("agent-notice"))
                .test_support()
                .gap_2()
                .text_xs()
                .text_color(c.muted)
                .child(Icon::new(IconName::Info).xsmall())
                .child(text.clone())
                .into_any_element(),
        }
    }

    /// A command Claude suggests: typed at the prompt only when the user
    /// asks, and run only when they press Enter there.
    fn render_suggestion(
        &self,
        index: usize,
        command: &SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = colors(cx);
        let mono = cx.theme().mono_font_family.clone();
        let id = |name: &str| SharedString::from(format!("{name}-{index}"));
        let host = self.host();
        v_flex()
            .id(id("agent-suggestion"))
            .test_support()
            .w_full()
            .rounded(RADIUS_SM)
            .border_1()
            .border_color(c.border)
            .overflow_hidden()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .text_sm()
                    .child(
                        Icon::new(IconName::SquareTerminal)
                            .small()
                            .text_color(c.muted),
                    )
                    .child(div().flex_1().min_w_0().child("Suggested command")),
            )
            .child(
                div().px_3().pb_2().child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded(RADIUS_XS)
                        .bg(c.bg)
                        .font_family(mono)
                        .text_xs()
                        .child(command.clone()),
                ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .bg(c.bg)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl_1()
                            .text_xs()
                            .text_color(c.muted)
                            .when(host.is_some(), |this| {
                                this.child("You run it, with Enter at the prompt.")
                            }),
                    )
                    .child(save_as_snippet_button(
                        id("agent-suggestion-save"),
                        command,
                        host,
                    ))
                    // The fleet has no prompt to type at.
                    .when(host.is_some(), |this| {
                        this.child(
                            Button::new(id("agent-suggestion-type"))
                                .primary()
                                .small()
                                .label("Type at prompt")
                                .disabled(!self.online)
                                .on_click({
                                    let command = command.to_string();
                                    cx.listener(move |_, _, _, cx| {
                                        cx.emit(AgentPanelEvent::TypeCommand(command.clone()))
                                    })
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    /// A plan's rollout: where it is, and each host's state in the order
    /// they run.
    fn render_rollout(&self, index: usize, r: &Rollout, cx: &mut Context<Self>) -> AnyElement {
        use termon_agent::{HostOutcome, HostState};
        let c = colors(cx);
        let hosts = r.hosts().map(|(id, name, state)| {
            let (color, strong) = match state {
                Some(HostState::Ended(HostOutcome::Done)) => (c.success, false),
                Some(HostState::Ended(HostOutcome::RollbackFailed { .. })) => (c.danger, true),
                Some(HostState::Ended(HostOutcome::NotStarted)) | None => (c.muted, false),
                Some(HostState::Ended(_)) => (c.warn, false),
                Some(_) => (c.fg_2, false),
            };
            h_flex()
                .id(SharedString::from(format!("agent-rollout-host-{id}")))
                .test_support()
                .gap_2()
                .text_xs()
                .child(
                    div()
                        .w(px(120.))
                        .flex_none()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_color(c.fg)
                        .child(name.to_owned()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(color)
                        .when(strong, |this| this.font_weight(gpui_kit::FontWeight::BOLD))
                        .child(state_text(state)),
                )
        });
        v_flex()
            .id(SharedString::from(format!("agent-rollout-{index}")))
            .test_support()
            .w_full()
            .rounded(RADIUS_SM)
            .border_1()
            .border_color(c.border)
            .overflow_hidden()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .text_sm()
                    .child(Icon::new(IconName::ListChecks).small().text_color(c.muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(format!("Rolling out: {}", r.title)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(c.muted)
                            .child(stage_line(r)),
                    ),
            )
            .child(v_flex().px_3().pb_2().gap_1().children(hosts))
            .into_any_element()
    }

    /// A tool's output: a toggle, and the text in a scrolling box when open.
    /// Command output starts open; file contents and listings closed.
    fn render_output(
        &self,
        index: usize,
        text: SharedString,
        open_by_default: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = colors(cx);
        let open = open_by_default != self.flipped_outputs.contains(&index);
        let lines = text.lines().count();
        v_flex()
            .id(SharedString::from(format!("agent-output-{index}")))
            .test_support()
            .w_full()
            .child(
                h_flex()
                    .id(SharedString::from(format!("agent-output-toggle-{index}")))
                    .px_2()
                    .py_1()
                    .gap_1()
                    .text_xs()
                    .text_color(c.muted)
                    .cursor_pointer()
                    .hover(|s| s.text_color(c.fg))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_output(index, cx)))
                    .child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall(),
                    )
                    .child(match lines {
                        1 => "Output · 1 line".to_owned(),
                        n => format!("Output · {n} lines"),
                    }),
            )
            .when(open, |this| {
                this.child(
                    div()
                        .id(SharedString::from(format!("agent-output-text-{index}")))
                        .test_support()
                        .mx_2()
                        .mb_2()
                        .px_2()
                        .py_1()
                        .max_h(px(220.))
                        .overflow_y_scroll()
                        .rounded(RADIUS_XS)
                        .bg(c.bg)
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_xs()
                        .text_color(c.fg_2)
                        .child(text),
                )
            })
            .into_any_element()
    }

    /// A fleet read's `HOST:PATH`, split; `None` on a tab's panel.
    fn fleet_path<'a>(&self, path: &'a str) -> Option<(&'a str, &'a str)> {
        self.host()
            .is_none()
            .then(|| path.split_once(':'))
            .flatten()
    }

    /// What an approval card asks.
    fn approval_question(&self, action: &Action) -> String {
        match action {
            Action::RunCommand { .. } => "Run this command on the server?".into(),
            Action::RunOn { host, .. } => format!("Run this command on {host}?"),
            Action::ReadFile { path } => match self.fleet_path(path) {
                Some((host, _)) => format!("Read this file on {host}?"),
                None => "Read this file?".into(),
            },
            Action::ListDir { path } => match self.fleet_path(path) {
                Some((host, _)) => format!("List this folder on {host}?"),
                None => "List this folder?".into(),
            },
            Action::WriteFile { path, before, .. } => match before {
                Some(_) => format!("Save changes to {path}?"),
                None => format!("Create {path}?"),
            },
            Action::RunPlan {
                review,
                starts_in: None,
            } => format!("Run this plan on {} hosts?", review.host_count()),
            Action::RunPlan {
                starts_in: Some(_), ..
            } => "This plan starts on its own: every host is Autonomous.".into(),
        }
    }

    fn render_approval(
        &self,
        index: usize,
        card: &Item,
        tool: Option<ToolState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Item::Approval {
            action,
            request,
            answer,
            diff,
            ..
        } = card
        else {
            return div().into_any_element();
        };
        let (open, answer) = (request.is_some(), *answer);
        let started = matches!(card, Item::Approval { started: true, .. });
        let c = colors(cx);
        let mono = cx.theme().mono_font_family.clone();
        let id = |name: &str| SharedString::from(format!("{name}-{index}"));
        let code = |text: String| {
            div()
                .px_2()
                .py_1()
                .rounded(RADIUS_XS)
                .bg(c.bg)
                .font_family(mono.clone())
                .text_xs()
                .child(text)
        };
        let question = self.approval_question(action);
        let (icon, body, allow): (IconName, AnyElement, &str) = match action {
            Action::RunCommand { command } | Action::RunOn { command, .. } => (
                IconName::SquareTerminal,
                code(command.clone()).into_any_element(),
                "Run",
            ),
            Action::ReadFile { path } => (
                IconName::FileText,
                code(
                    self.fleet_path(path)
                        .map_or(path.as_str(), |(_, p)| p)
                        .to_owned(),
                )
                .into_any_element(),
                "Allow",
            ),
            Action::ListDir { path } => (
                IconName::Folder,
                code(
                    self.fleet_path(path)
                        .map_or(path.as_str(), |(_, p)| p)
                        .to_owned(),
                )
                .into_any_element(),
                "Allow",
            ),
            Action::WriteFile { .. } => (IconName::Pencil, render_diff(diff, &mono, cx), "Save"),
            Action::RunPlan { review, starts_in } => (
                IconName::ListChecks,
                render_plan_body(index, review, &mono, cx),
                if starts_in.is_some() {
                    "Run now"
                } else {
                    "Approve & run"
                },
            ),
        };
        let countdown = match action {
            Action::RunPlan {
                starts_in: Some(_), ..
            } => Some(self.starts_in(index)),
            _ => None,
        };
        let is_plan = matches!(action, Action::RunPlan { .. });
        let deny = match countdown {
            Some(_) => "Cancel",
            None if is_plan => "Reject",
            None => "Deny",
        };
        let is_read = matches!(action, Action::ReadFile { .. } | Action::ListDir { .. });
        let is_command = matches!(action, Action::RunCommand { .. } | Action::RunOn { .. });
        // The fleet's reads ask once per host: "Always" covers the host.
        let fleet_read = is_read && self.host().is_none();
        let outcome = match (open, answer) {
            (true, _) => None,
            (false, _) if started => Some((IconName::Check, "Started")),
            (false, Some(Decision::Deny)) if countdown.is_some() => {
                Some((IconName::CircleX, "Cancelled"))
            }
            (false, None) if countdown.is_some() => Some((IconName::CircleX, "Not started")),
            (false, Some(Decision::Allow | Decision::AllowForSession)) if is_plan => {
                Some((IconName::Check, "Approved"))
            }
            (false, Some(Decision::Deny)) if is_plan => Some((IconName::CircleX, "Rejected")),
            (false, Some(Decision::Allow)) => Some((IconName::Check, "Allowed")),
            (false, Some(Decision::AllowForSession)) => {
                Some((IconName::Check, "Allowed for this thread"))
            }
            (false, Some(Decision::Deny)) => Some((IconName::CircleX, "Denied")),
            (false, None) => Some((IconName::CircleX, "Not answered")),
        };
        let mac = cfg!(target_os = "macos");
        let keys_hint = match countdown {
            Some(left) => {
                let when = match left {
                    Some(secs) => format!("Starts in {secs} s"),
                    None => "Starts in a moment".into(),
                };
                if mac {
                    format!("{when} · ⌘Y run now · ⌘⌥Z cancel")
                } else {
                    format!("{when} · Ctrl+Y run now · Ctrl+Alt+Z cancel")
                }
            }
            None => match (is_plan, mac) {
                (true, true) => "⌘Y approve · ⌘⌥Z reject".into(),
                (true, false) => "Ctrl+Y approve · Ctrl+Alt+Z reject".into(),
                (false, true) => "⌘Y allow · ⌘⌥Z deny".into(),
                (false, false) => "Ctrl+Y allow · Ctrl+Alt+Z deny".into(),
            },
        };
        v_flex()
            .id(id("agent-approval"))
            .test_support()
            .w_full()
            .rounded(RADIUS_SM)
            .border_1()
            .border_color(if open { c.warn } else { c.border })
            .overflow_hidden()
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .text_sm()
                    .child(Icon::new(icon).small().text_color(c.muted))
                    .child(div().flex_1().min_w_0().child(question))
                    .children(tool.filter(|_| !open).map(|state| tool_status(state, &c))),
            )
            .child(div().px_3().pb_2().child(body))
            .when(
                open && is_read && self.policy.mode == Mode::AutoRead,
                |this| {
                    this.child(
                        div()
                            .px_3()
                            .pb_2()
                            .text_xs()
                            .text_color(c.muted)
                            .child("Reading is then allowed for the rest of this thread."),
                    )
                },
            )
            .when(open, |this| {
                this.child(
                    h_flex()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .bg(c.bg)
                        .child(
                            div()
                                .id(id("agent-keys"))
                                .test_support()
                                .aria_label(SharedString::from(keys_hint.clone()))
                                .flex_1()
                                .min_w_0()
                                .pl_1()
                                .text_xs()
                                .text_color(c.muted)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(keys_hint),
                        )
                        .child(
                            Button::new(id("agent-deny"))
                                .ghost()
                                .small()
                                .label(deny)
                                .tooltip(keys(deny, "⌘⌥Z", "Ctrl+Alt+Z"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.answer(index, Decision::Deny, cx)
                                })),
                        )
                        .when(is_command || fleet_read, |this| {
                            this.child(
                                Button::new(id("agent-always"))
                                    .outline()
                                    .small()
                                    .label("Always")
                                    .tooltip(keys(
                                        if fleet_read {
                                            "Read and list on this host without asking, in \
                                             this thread"
                                        } else {
                                            "Run this exact command again without asking, \
                                             in this thread"
                                        },
                                        "⌘⌥Y",
                                        "Ctrl+Alt+Y",
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.answer(index, Decision::AllowForSession, cx)
                                    })),
                            )
                        })
                        .child(
                            Button::new(id("agent-allow"))
                                .primary()
                                .small()
                                .label(allow)
                                .tooltip(keys(allow, "⌘Y", "Ctrl+Y"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.answer(index, Decision::Allow, cx)
                                })),
                        ),
                )
            })
            .children(outcome.map(|(icon, text)| {
                h_flex()
                    .id(id("agent-answer"))
                    .test_support()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(c.divider)
                    .text_xs()
                    .text_color(c.muted)
                    .child(Icon::new(icon).xsmall())
                    .child(
                        div()
                            .id(id("agent-answer-text"))
                            .test_support()
                            .aria_label(text)
                            .flex_1()
                            .child(text),
                    )
                    .children(match action {
                        Action::RunCommand { command } | Action::RunOn { command, .. } => Some(
                            save_as_snippet_button(id("agent-command-save"), command, self.host()),
                        ),
                        _ => None,
                    })
            }))
            .into_any_element()
    }

    fn render_plan(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let plan = self.thread.plan();
        if plan.is_empty() {
            return None;
        }
        let c = colors(cx);
        let done = plan.iter().filter(|s| s.done).count();
        let current = plan
            .iter()
            .find(|s| s.active)
            .map(|s| s.text.clone())
            .unwrap_or_default();
        Some(
            v_flex()
                .id("agent-plan")
                .test_support()
                .flex_none()
                .mx_2()
                .rounded(RADIUS_SM)
                .border_1()
                .border_color(c.border)
                .child(
                    h_flex()
                        .id("agent-plan-toggle")
                        .px_2()
                        .py_1()
                        .gap_2()
                        .text_xs()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.plan_open = !this.plan_open;
                            cx.notify();
                        }))
                        .child(
                            Icon::new(if self.plan_open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall()
                            .text_color(c.muted),
                        )
                        .child(div().text_color(c.fg_2).child("Plan"))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(c.muted)
                                .child(current),
                        )
                        .child(
                            div()
                                .text_color(c.muted)
                                .child(format!("{done}/{}", plan.len())),
                        ),
                )
                .when(self.plan_open, |this| {
                    this.child(
                        v_flex()
                            .px_2()
                            .pb_2()
                            .gap_1()
                            .children(plan.iter().map(|step| {
                                let (icon, color) = if step.done {
                                    (IconName::Check, c.success)
                                } else if step.active {
                                    (IconName::ChevronRight, c.fg)
                                } else {
                                    (IconName::Dash, c.muted)
                                };
                                h_flex()
                                    .gap_2()
                                    .text_xs()
                                    .text_color(if step.active { c.fg } else { c.muted })
                                    .child(Icon::new(icon).xsmall().text_color(color))
                                    .child(div().flex_1().min_w_0().child(step.text.clone()))
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    /// The thread's settings under the message box, and Send / Stop.
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        let weak = cx.entity().downgrade();
        let mode = self.policy.mode;
        let mode_menu = {
            let weak = weak.clone();
            move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                [
                    (
                        Mode::AutoRead,
                        "Auto-read: reads ask once, commands and edits always",
                    ),
                    (
                        Mode::AskAll,
                        "Ask always: every read, command and edit asks",
                    ),
                    (
                        Mode::Bypass,
                        "Bypass permissions: nothing asks, for this thread",
                    ),
                ]
                .into_iter()
                .fold(menu, |menu, (choice, label)| {
                    let weak = weak.clone();
                    menu.item(PopupMenuItem::new(label).checked(choice == mode).on_click(
                        move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| this.set_mode(choice, cx));
                        },
                    ))
                })
            }
        };
        // Before a session says what it offers, the last ones seen show,
        // with the user's choice.
        let settings_now = agent_settings(cx);
        let choices_now = settings_now.choices_for(self.provider());
        let known = from_saved(&choices_now.last_options);
        let options = shown(
            self.thread.options(),
            &known,
            Preferred {
                model: choices_now.model.as_deref(),
                effort: choices_now.effort.as_deref(),
            },
        );
        let option = |kind: OptionKind| options.iter().find(|o| o.kind == kind).cloned();
        let selector = |option: SessionOption, icon: Option<IconName>, weak: WeakEntity<Self>| {
            let current = button_label(&option);
            let id = SharedString::from(format!("agent-option-{}", option.id));
            let tooltip = option.name.clone();
            let kind = option.kind;
            let menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                option.choices.iter().fold(menu, |menu, choice| {
                    let (weak, id, value) = (weak.clone(), option.id.clone(), choice.value.clone());
                    let (name, about) = (
                        SharedString::from(choice.name.clone()),
                        choice.description.clone().map(SharedString::from),
                    );
                    let label = name.clone();
                    // The name, and what the adapter says about it.
                    let item = PopupMenuItem::element(move |_, cx| {
                        v_flex()
                            .py_0p5()
                            .max_w(px(320.))
                            .child(name.clone())
                            .when_some(about.clone(), |this, about| {
                                this.child(
                                    div().text_xs().text_color(colors(cx).muted).child(about),
                                )
                            })
                    });
                    menu.item(
                        item.accessibility_label(label)
                            .checked(choice.value == option.current)
                            .on_click(move |_, window, cx| {
                                let (id, value) = (id.clone(), value.clone());
                                let _ = weak.update(cx, |this, cx| {
                                    this.set_option(kind, id, value, window, cx)
                                });
                            }),
                    )
                })
            };
            Button::new(id)
                .ghost()
                .xsmall()
                .when_some(icon, |b, icon| b.icon(Icon::new(icon)))
                .label(current)
                .tooltip(tooltip)
                .dropdown_caret(true)
                .dropdown_menu_with_anchor(gpui_kit::Anchor::BottomLeft, menu)
        };
        let access = self.access(cx);
        let host = self.host();
        let access_menu = host.map(|host| {
            move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                [
                    (
                        HostAccess::Full,
                        "Full access: reads, commands and edits, as the mode allows",
                    ),
                    (
                        HostAccess::ReadOnly,
                        "Read-only: files and folders only, no commands or edits",
                    ),
                    (
                        HostAccess::Off,
                        "Off: nothing from this host goes to the agent",
                    ),
                    (
                        HostAccess::Autonomous,
                        "Autonomous (fleet): the Fleet agent runs commands without asking",
                    ),
                ]
                .into_iter()
                .fold(menu, |menu, (choice, label)| {
                    menu.item(
                        PopupMenuItem::new(label)
                            .checked(choice == access)
                            .on_click(move |_, window, cx| {
                                set_access(host, choice, window, cx);
                            }),
                    )
                })
            }
        });
        let can_send = !self.phase.busy() && !self.needs_scope(cx);
        // The settings shrink and clip; Send / Stop always shows.
        let settings = h_flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .gap_1()
            // The fleet's tools ask per host level, not per mode.
            .when(self.host().is_some(), |this| {
                this.child(
                    Button::new("agent-mode")
                        .ghost()
                        .xsmall()
                        .map(|b| {
                            if mode == Mode::Bypass {
                                b.icon(Icon::new(IconName::ShieldOff)).text_color(c.danger)
                            } else {
                                b.icon(Icon::new(IconName::ShieldCheck))
                            }
                        })
                        .label(mode_label(mode))
                        .tooltip(if mode == Mode::Bypass {
                            "The agent runs commands and edits files without asking"
                        } else {
                            "When the agent has to ask you"
                        })
                        .dropdown_caret(true)
                        .dropdown_menu_with_anchor(gpui_kit::Anchor::BottomLeft, mode_menu),
                )
            })
            // The fleet's one switch: Ask hosts run without asking.
            .when(self.host().is_none(), |this| {
                let on = self.fleet_bypass;
                this.child(
                    Button::new("agent-bypass")
                        .ghost()
                        .xsmall()
                        .map(|b| {
                            if on {
                                b.icon(Icon::new(IconName::ShieldOff)).text_color(c.danger)
                            } else {
                                b.icon(Icon::new(IconName::ShieldCheck))
                            }
                        })
                        .label(if on {
                            "Bypass permissions"
                        } else {
                            "Host levels"
                        })
                        .tooltip(if on {
                            "Hosts at Ask run commands without asking, for this thread"
                        } else {
                            "Bypass permissions for this thread"
                        })
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_fleet_bypass(window, cx)),
                        ),
                )
            })
            // The fleet's levels apply per host, in Settings.
            .children(access_menu.map(|access_menu| {
                Button::new("agent-access")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(if access == HostAccess::ReadOnly {
                        IconName::Eye
                    } else {
                        IconName::Server
                    }))
                    .label(access_label(access))
                    .tooltip("What the agent may do on this host")
                    .dropdown_caret(true)
                    .dropdown_menu_with_anchor(gpui_kit::Anchor::BottomLeft, access_menu)
            }))
            .children(
                option(OptionKind::Effort)
                    .map(|o| selector(o, Some(IconName::Lightbulb), weak.clone())),
            )
            .children(option(OptionKind::Model).map(|o| selector(o, None, weak.clone())));
        h_flex()
            .flex_none()
            .w_full()
            .gap_1()
            .child(settings)
            .map(|this| {
                if matches!(self.phase, Phase::Ready { busy: true, .. }) {
                    this.child(
                        Button::new("agent-stop")
                            .outline()
                            .small()
                            .icon(Icon::new(IconName::Square))
                            .tooltip("Stop (Esc)")
                            .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                    )
                } else {
                    this.child(
                        Button::new("agent-send")
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::ArrowUp))
                            .tooltip("Send (Enter)")
                            .disabled(!can_send)
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    )
                }
            })
    }

    fn render_composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        let working = self.phase.busy() && !self.thread.waiting_for_answer();
        v_flex()
            .id("agent-composer")
            .test_support()
            .flex_none()
            .m_2()
            .p_2()
            .gap_2()
            .rounded(RADIUS_SM)
            .border_1()
            .border_color(c.border)
            .bg(c.bg)
            .when(working, |this| {
                this.child(
                    h_flex()
                        .id("agent-working")
                        .test_support()
                        .gap_2()
                        .text_xs()
                        .text_color(c.muted)
                        .child(Spinner::new().xsmall())
                        .child(if matches!(self.phase, Phase::Starting { .. }) {
                            "Starting the agent…"
                        } else {
                            "Working…"
                        }),
                )
            })
            .when(self.needs_scope(cx), |this| {
                this.child(
                    div()
                        .id("agent-needs-scope")
                        .test_support()
                        .text_xs()
                        .text_color(c.muted)
                        .child("Choose hosts first."),
                )
            })
            .child(Textarea::new(&self.composer).appearance(false).small())
            .child(self.render_toolbar(cx))
    }

    /// In place of the thread and the message box when the agent may not
    /// start here.
    fn render_gate(&self, gate: Gate, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let host = self.host();
        let name = agent_name(self.provider, &agent_settings(cx));
        let privacy = privacy(self.provider);
        let (title, text, button): (&str, String, &str) = match gate {
            Gate::Disabled if host.is_none() => (
                "The AI agent is off",
                format!(
                    "Turn the agent on to ask {name} about your servers. It runs on \
                     this computer and reaches them only through Termon, within each host's \
                     level. What you write, and what its tools return, is {privacy}."
                ),
                "Turn on",
            ),
            Gate::Disabled => (
                "The AI agent is off",
                format!(
                    "Turn it on to ask {name} about this server. It runs on this \
                     computer and reaches the server only through Termon; commands and edits \
                     wait for your OK. What you write, and what its tools return, is \
                     {privacy}."
                ),
                "Turn on",
            ),
            Gate::HostOff => (
                "The agent is off for this host",
                "Nothing from this server is sent to the agent. Allow it to read only, or \
                 to also run commands and edit files with your OK."
                    .to_owned(),
                "Allow read-only",
            ),
        };
        v_flex()
            .id("agent-gate")
            .test_support()
            .flex_1()
            .min_h_0()
            .justify_center()
            .items_center()
            .px_6()
            .gap_2()
            .text_xs()
            .text_center()
            .text_color(c.muted)
            .child(Icon::new(IconName::Sparkles).large().text_color(c.muted))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(c.fg)
                    .child(title),
            )
            .child(text)
            .child(
                h_flex()
                    .pt_1()
                    .gap_2()
                    .child(
                        Button::new("agent-gate-allow")
                            .primary()
                            .small()
                            .label(button)
                            .on_click({
                                move |_, window, cx| match gate {
                                    Gate::Disabled => crate::settings::change(
                                        |s| s.agent.enabled = true,
                                        window,
                                        cx,
                                    ),
                                    Gate::HostOff => {
                                        if let Some(host) = host {
                                            set_access(host, HostAccess::ReadOnly, window, cx)
                                        }
                                    }
                                }
                            }),
                    )
                    .child(
                        Button::new("agent-gate-settings")
                            .ghost()
                            .small()
                            .label("Settings…")
                            .on_click(|_, window, cx| {
                                window.dispatch_action(
                                    Box::new(crate::actions::OpenAgentSettings),
                                    cx,
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    /// The empty thread's two lines: what runs where, and where what you
    /// write goes.
    pub(crate) fn intro_text(&self, cx: &App) -> [String; 2] {
        let fleet = self.host().is_none();
        let name = agent_name(self.provider, &agent_settings(cx));
        let reach = if self.provider == AgentProvider::Custom {
            format!(
                "{name} runs on this computer. It reaches the server through Termon, \
                 where commands and edits wait for your OK, but Termon can't switch off \
                 its own tools."
            )
        } else if fleet {
            format!(
                "{name} runs on this computer and checks the servers in scope \
                 only through Termon: read-only checks on many at once, anything else on \
                 one host, as its level allows."
            )
        } else {
            format!(
                "{name} runs on this computer and reaches the server only through \
                 Termon. Commands and edits wait for your OK."
            )
        };
        let privacy = privacy(self.provider);
        [
            reach,
            format!("What you write, and what the agent’s tools return, is {privacy}."),
        ]
    }

    fn render_intro(&self, cx: &App) -> AnyElement {
        let c = colors(cx);
        let fleet = self.host().is_none();
        let [reach, privacy] = self.intro_text(cx);
        v_flex()
            .id("agent-intro")
            .test_support()
            .flex_1()
            .min_h_0()
            .justify_center()
            .items_center()
            .px_6()
            .gap_2()
            .text_xs()
            .text_center()
            .text_color(c.muted)
            .child(Icon::new(IconName::Sparkles).large().text_color(c.muted))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(c.fg)
                    .child(if fleet {
                        "Ask AI about your servers"
                    } else {
                        "Ask AI about this server"
                    }),
            )
            .child(reach)
            .child(privacy)
            .when(!self.online, |this| {
                this.child(
                    div()
                        .text_color(c.warn)
                        .child("Connect to the server to start."),
                )
            })
            .into_any_element()
    }
}

/// The order a plan runs in, in one line: "Canary web-1 · wait 60 s ·
/// then web-2, web-3 · web-4, web-5"; "Only web-1" for one host.
fn batches_line(review: &termon_agent::Reviewed) -> String {
    let mut batches = review.batches.iter().map(|batch| {
        batch
            .iter()
            .map(|h| h.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    });
    let canary = batches.next().unwrap_or_default();
    let rest: Vec<String> = batches.collect();
    if rest.is_empty() {
        return format!("Only {canary}");
    }
    let mut line = format!("Canary {canary}");
    if review.wait_secs > 0 {
        line.push_str(&format!(" · wait {} s", review.wait_secs));
    }
    line.push_str(&format!(" · then {}", rest.join(" · ")));
    line
}

/// What a plan does, for its card: title, why, each step with its check
/// and undo, the verify check, and the order of the hosts.
fn render_plan_body(
    index: usize,
    review: &termon_agent::Reviewed,
    mono: &SharedString,
    cx: &App,
) -> AnyElement {
    let c = colors(cx);
    let plan = &review.plan;
    // Commands carry their text as a label, for screen readers and tests.
    let code = |id: String, text: &str| {
        div()
            .id(SharedString::from(id))
            .test_support()
            .aria_label(SharedString::from(text.to_owned()))
            .min_w_0()
            .px_1()
            .rounded(RADIUS_XS)
            .bg(c.bg)
            .font_family(mono.clone())
            .text_xs()
            .child(text.to_owned())
    };
    let label = |text: &'static str| div().w(px(44.)).flex_none().text_color(c.muted).child(text);
    let steps = plan.steps.iter().enumerate().map(|(n, step)| {
        let id = |what: &str| format!("agent-plan-{what}-{index}-{n}");
        v_flex()
            .gap_0p5()
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(div().flex_none().child(format!("{}. {}", n + 1, step.name)))
                    .child(code(id("step"), &step.command)),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .pl_4()
                    .text_xs()
                    .child(label("check"))
                    .child(code(id("check"), &step.check.command))
                    .children(step.rollback.as_deref().map(|undo| {
                        h_flex()
                            .gap_1()
                            .child(label("undo"))
                            .child(code(id("undo"), undo))
                    })),
            )
    });
    v_flex()
        .gap_2()
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(plan.title.clone()),
        )
        .child(div().text_xs().text_color(c.muted).child(plan.why.clone()))
        .children(steps)
        .child(
            h_flex()
                .gap_2()
                .text_xs()
                .child(label("Verify"))
                .child(code(
                    format!("agent-plan-verify-{index}"),
                    &plan.verify.command,
                )),
        )
        .child({
            let line = batches_line(review);
            div()
                .id(SharedString::from(format!("agent-plan-batches-{index}")))
                .test_support()
                .aria_label(SharedString::from(line.clone()))
                .text_xs()
                .text_color(c.muted)
                .child(line)
        })
        .into_any_element()
}

/// Opens the snippet form with `command` as its body, for this host.
fn save_as_snippet_button(id: SharedString, command: &str, host: Option<HostId>) -> Button {
    let command = command.to_owned();
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::Bookmark))
        .label("Save as snippet")
        .on_click(move |_, window, cx| {
            let form = crate::snippets::open_snippet_sheet(None, host, window, cx);
            form.update(cx, |form, cx| form.prefill(&command, window, cx));
        })
}

fn render_diff(lines: &[(Kind, SharedString)], mono: &SharedString, cx: &App) -> AnyElement {
    let c = colors(cx);
    let tint = |color: Hsla| color.opacity(0.14);
    v_flex()
        .id("agent-diff")
        .test_support()
        .max_h(px(280.))
        .overflow_y_scroll()
        .rounded(RADIUS_XS)
        .bg(c.bg)
        .py_1()
        .font_family(mono.clone())
        .text_xs()
        .children(lines.iter().map(|(kind, text)| {
            let (sign, bg, fg) = match *kind {
                Kind::Added => ("+", Some(tint(c.success)), c.fg),
                Kind::Removed => ("-", Some(tint(c.danger)), c.fg),
                Kind::Context => (" ", None, c.fg_2),
                Kind::Meta => ("", None, c.muted),
            };
            h_flex()
                .px_2()
                .text_color(fg)
                .when_some(bg, |this, bg| this.bg(bg))
                .child(div().w(px(12.)).flex_none().child(sign))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .child(text.clone()),
                )
        }))
        .into_any_element()
}

/// Whole seconds left, rounded up: "1 s" until it's over.
fn whole_secs(left: Duration) -> u64 {
    left.as_secs() + u64::from(left.subsec_nanos() > 0)
}

/// From `left`, how long until the next whole second of it: when the
/// shown number changes.
fn to_next_second(left: Duration) -> Duration {
    match left.subsec_nanos() {
        0 => Duration::from_secs(1),
        nanos => Duration::from_nanos(u64::from(nanos)),
    }
}

impl Drop for AgentPanel {
    /// The page goes away: a plan it started stops rather than running on
    /// unseen.
    fn drop(&mut self) {
        if let Target::Fleet { stop, .. } = &self.target {
            stop.stop();
        }
    }
}

/// An empty thread that follows its bottom.
fn following() -> ListState {
    let thread = ListState::new(0, ListAlignment::Top, px(600.));
    thread.set_follow_mode(FollowMode::Tail);
    thread
}

impl AgentPanel {
    /// The panel's box: its root's layout, and where the session embeds it.
    pub(crate) fn cached_style(&self) -> gpui_kit::StyleRefinement {
        crate::theme::components::side_panel_box(self.wide, WIDTH)
    }
}

impl Render for AgentPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        let gate = self.gate(cx);
        // A thread stays readable after the agent is turned off.
        let empty = self.thread.is_empty() || gate == Some(Gate::Disabled);
        #[cfg(test)]
        {
            self.renders += 1;
        }
        v_flex()
            .id("agent-panel")
            .test_support()
            .key_context(super::AGENT_CONTEXT)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(|this, _: &super::AllowAction, _, cx| {
                this.answer_first(Decision::Allow, cx)
            }))
            .on_action(cx.listener(|this, _: &super::AllowAlways, _, cx| {
                this.answer_first(Decision::AllowForSession, cx)
            }))
            .on_action(cx.listener(|this, _: &super::DenyAction, _, cx| {
                this.answer_first(Decision::Deny, cx)
            }))
            .map(|mut this| {
                gpui_kit::Refineable::refine(this.style(), &self.cached_style());
                this
            })
            // Beside the terminal, the surface fill is the edge; no line.
            .overflow_hidden()
            .bg(c.surface)
            .child(self.render_header(cx))
            .when(!self.online && !empty, |this| {
                this.child(
                    div()
                        .flex_none()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(c.warn)
                        .child("Offline: the agent’s tools can’t reach the server until the connection is back."),
                )
            })
            .when(!empty, |this| {
                this.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .id("agent-scroll")
                        .test_support()
                        .child(
                            list(
                                self.list.clone(),
                                cx.processor(|this, row, _, cx| this.render_row(row, cx)),
                            )
                            .size_full(),
                        )
                        .vertical_scrollbar(&self.list),
                )
            })
            .map(|this| match gate {
                Some(gate) => this.child(self.render_gate(gate, cx)),
                None => this
                    .when(empty, |this| this.child(self.render_intro(cx)))
                    .children(self.render_plan(cx))
                    .child(self.render_composer(cx)),
            })
    }
}

#[cfg(test)]
impl AgentPanel {
    /// A thread is open or opening.
    pub(crate) fn thread_open(&self) -> bool {
        !matches!(self.phase, Phase::Off)
    }

    /// The next thread may only read.
    pub(crate) fn read_only(&self) -> bool {
        self.policy.read_only
    }

    /// A long thread, for timing.
    /// Takes in `event` as if the session sent it.
    pub(crate) fn apply_for_test(&mut self, event: AgentEvent, cx: &mut Context<Self>) {
        if self.apply(event, cx) {
            self.changed(cx);
        }
    }

    /// Opens a fleet session and has it fail (or be lost, `lost`) at once,
    /// before its job is stored; returns its backend, to wait for the job.
    pub(crate) fn start_then_fail_for_test(
        &mut self,
        lost: bool,
        cx: &mut Context<Self>,
    ) -> termon_core::FleetServers {
        self.end_session();
        self.start(None, cx);
        let servers = self.fleet_servers.clone().expect("a fleet session");
        if lost {
            self.session_lost(cx);
        } else {
            self.failed("gone".into(), cx);
        }
        servers
    }

    /// Fleet Bypass permissions is on for this thread.
    pub(crate) fn fleet_bypass(&self) -> bool {
        self.fleet_bypass
    }

    /// The open fleet session's backend.
    pub(crate) fn fleet_servers_for_test(&self) -> Option<termon_core::FleetServers> {
        self.fleet_servers.clone()
    }

    /// Sets fleet Bypass without the dialog.
    pub(crate) fn set_fleet_bypass_for_test(&mut self, on: bool, cx: &mut Context<Self>) {
        self.set_fleet_bypass(on, cx);
    }

    pub(crate) fn provider_for_test(&self) -> AgentProvider {
        self.provider
    }

    pub(crate) fn session_provider_for_test(&self) -> Option<AgentProvider> {
        self.session_provider
    }

    pub(crate) fn new_thread_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_thread(window, cx);
    }

    pub(crate) fn fill_for_timing(&mut self, turns: usize, cx: &mut Context<Self>) {
        self.thread.fill_for_timing(turns);
        self.changed(cx);
    }

    /// Asks the user about `action`, as the session would.
    /// What the open approval cards ask.
    pub(crate) fn open_questions(&self) -> Vec<String> {
        self.thread
            .items()
            .iter()
            .filter_map(|item| match item {
                Item::Approval {
                    action,
                    request: Some(_),
                    ..
                } => Some(self.approval_question(action)),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn ask_for_test(&mut self, action: Action, cx: &mut Context<Self>) {
        let (approver, mut asks) = approvals();
        // Kept, so the question isn't withdrawn.
        self.asked.push(approver.approve(action));
        let request = asks.try_recv().expect("the question");
        self.ask(request, cx);
    }

    /// The fleet panel's Stop.
    pub(crate) fn fleet_stop_for_test(&self) -> FleetStop {
        match &self.target {
            Target::Fleet { stop, .. } => stop.clone(),
            Target::Host(_) => panic!("not a fleet panel"),
        }
    }

    /// The session stops asking every question `ask_for_test` asked.
    pub(crate) fn withdraw_for_test(&mut self) {
        self.asked.clear();
    }

    /// Answers the oldest open card, as the keyboard would.
    pub(crate) fn answer_first_for_test(&mut self, decision: Decision, cx: &mut Context<Self>) {
        self.answer_first(decision, cx);
    }

    /// The rows shown, as `transcript` lines. A card with its tool call in
    /// it ends with that call's line, in brackets.
    pub(crate) fn shown_rows(&self) -> Vec<String> {
        let lines = self.thread.transcript();
        let pairs = self.thread.pairs();
        let paired: HashSet<usize> = pairs.iter().flatten().copied().collect();
        (0..lines.len())
            .filter(|index| !paired.contains(index))
            .map(|index| match pairs[index] {
                Some(tool) => format!("{} ({})", lines[index], lines[tool]),
                None => lines[index].clone(),
            })
            .collect()
    }

    /// Times rendered.
    pub(crate) fn renders(&self) -> usize {
        self.renders
    }

    /// Whether the list has a row for each item shown, as `sync_rows`
    /// would make them, without a render in between.
    pub(crate) fn rows_in_sync(&self) -> bool {
        let pairs = self.thread.pairs();
        let paired: HashSet<usize> = pairs.iter().flatten().copied().collect();
        let expected: Vec<usize> = (0..pairs.len())
            .filter(|index| !paired.contains(index))
            .collect();
        let rows: Vec<usize> = self.rows.iter().map(|row| row.item).collect();
        rows == expected && self.list.item_count() == rows.len()
    }

    /// The conversation as lines: who said what, and the cards.
    pub(crate) fn transcript(&self) -> Vec<String> {
        self.thread.transcript()
    }

    /// The last rollout's hosts: name and state, in the order they run.
    pub(crate) fn rollout_hosts(&self) -> Vec<(String, String)> {
        self.thread.rollout_hosts()
    }

    /// The outputs shown.
    pub(crate) fn outputs(&self) -> Vec<String> {
        self.thread.outputs()
    }

    /// The thread's title and its settings.
    pub(crate) fn header_state(&self) -> (String, Vec<(String, String)>) {
        self.thread.header_state()
    }

    /// How far the thread is scrolled down, and how far it can go (pixels,
    /// both positive).
    pub(crate) fn scroll_state(&self) -> (f32, f32) {
        (
            f32::from(-self.list.scroll_px_offset_for_scrollbar().y),
            f32::from(self.list.max_offset_for_scrollbar().y),
        )
    }

    /// Whether the thread is open and waiting for a message.
    pub(crate) fn is_ready(&self) -> bool {
        matches!(self.phase, Phase::Ready { .. })
    }

    pub(crate) fn mode(&self) -> Mode {
        self.policy.mode
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_fence_the_terminal_text_and_keep_its_end() {
        let message = question_message(Question::Explain, "\n$ ls\nfoo\n");
        assert_eq!(
            message,
            "Explain this, from my terminal on this server:\n\n```\n$ ls\nfoo\n```"
        );
        // Backticks in the text can't close the fence early.
        let message = question_message(Question::Fix, "a ```` b");
        assert!(message.contains("\n`````\na ```` b\n`````"), "{message}");
        // Long text keeps its end: the error is usually last.
        let long = format!("{}END", "x".repeat(QUESTION_TEXT * 2));
        let message = question_message(Question::Fix, &long);
        assert!(message.contains("…\n"));
        assert!(message.ends_with("END\n```"));
        assert!(message.len() < QUESTION_TEXT + 400);
    }

    #[test]
    fn a_plans_order_is_one_line() {
        let review = crate::agent::reviewed_for_test(&["web-1", "web-2", "web-3"], 60);
        assert_eq!(
            batches_line(&review),
            "Canary web-1 · wait 60 s · then web-2, web-3"
        );
        let review =
            crate::agent::reviewed_for_test(&["web-1", "web-2", "web-3", "web-4", "web-5"], 0);
        assert_eq!(
            batches_line(&review),
            "Canary web-1 · then web-2, web-3 · web-4, web-5"
        );
        let review = crate::agent::reviewed_for_test(&["web-1"], 60);
        assert_eq!(batches_line(&review), "Only web-1");
    }

    #[test]
    fn a_countdown_shows_whole_seconds_rounded_up() {
        assert_eq!(whole_secs(Duration::from_secs(10)), 10);
        assert_eq!(whole_secs(Duration::from_millis(9_001)), 10);
        assert_eq!(whole_secs(Duration::from_millis(9_999)), 10);
        assert_eq!(whole_secs(Duration::from_millis(1)), 1);
        assert_eq!(whole_secs(Duration::ZERO), 0);
    }

    #[test]
    fn the_countdown_ticks_on_each_whole_second_of_its_deadline() {
        // 7.3 s left: "8 s" until 7.0 s left, then "7 s".
        let wait = to_next_second(Duration::from_millis(7_300));
        assert_eq!(wait, Duration::from_millis(300));
        let left = Duration::from_millis(7_300) - wait;
        assert_eq!(whole_secs(left), 7);
        // Ticking that way, every number shows once.
        let mut left = Duration::from_millis(3_450);
        let mut shown = vec![whole_secs(left)];
        while !left.is_zero() {
            left = left.saturating_sub(to_next_second(left));
            shown.push(whole_secs(left));
        }
        assert_eq!(shown, [4, 3, 2, 1, 0]);
        // On a boundary, a whole second.
        assert_eq!(
            to_next_second(Duration::from_secs(5)),
            Duration::from_secs(1)
        );
    }

    #[test]
    fn labels_drop_their_notes() {
        use crate::agent::options::short_label;

        assert_eq!(short_label("Default (recommended)"), "Default");
        assert_eq!(short_label("Opus"), "Opus");
        assert_eq!(short_label("(odd)"), "(odd)");
    }

    #[test]
    fn only_a_ready_session_has_a_turn_to_stop() {
        assert!(!Phase::Off.busy());
        assert!(!Phase::Starting { queued: None }.busy());
        assert!(
            Phase::Starting {
                queued: Some("hi".into())
            }
            .busy()
        );
        assert!(Phase::Off.control().is_none());
    }
}
