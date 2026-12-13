use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    menu::ContextMenuExt as _,
    notification::Notification,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollEvent,
    SharedString, Size, Styled as _, Subscription, Task, Window, div, prelude::FluentBuilder as _,
    px,
};
use std::time::{Duration, Instant};

use termon_core::{
    ChallengeField, PtySize, Secret, SecretRequest, ServerKey, SessionEvent, SessionFailure,
    SessionGroup, SessionHandle, SessionInput, ShellId, Stage, oneshot,
};
use termon_hosts::{HostId, HostOs};
use termon_suggest::Kind as SuggestionKind;
use termon_terminal::{
    Effect, GridSize, Key, Mods, MouseButton as TermButton, MouseEvent as TermMouse, SelectionKind,
    Terminal, encode_key, encode_mouse, encode_paste,
};

use super::{
    Clear, Copy, DecreaseFontSize, Find, IncreaseFontSize, Paste, ResetFontSize, SelectAll,
    ShowCompletions, ShowFilesOnly, TERMINAL_CONTEXT, TerminalBackTab, TerminalTab, ToggleFiles,
    element,
    prompt::{MenuKey, Prompt},
};
use crate::agent::{AgentPanel, AgentPanelEvent, ExplainThis, FixThis, Question, ToggleAgent};
use crate::files::{FilesPanel, FilesPanelEvent};
use crate::hosts::HostStore;

/// Events handled per UI update; the rest wait for the next frame.
const EVENT_BATCH: usize = 512;
/// Output parsed per UI update. A flood (`cat` of a large file) is spread
/// over frames, so the window keeps drawing and taking input meanwhile.
const OUTPUT_BUDGET: usize = 1024 * 1024;
/// Written into the scrollback when a new shell replaces a lost one. Also
/// leaves any full-screen program's state behind (alternate screen, hidden
/// cursor, colors).
const RECONNECTED_MARK: &[u8] =
    b"\x1b[?1049l\x1b[0m\x1b[?25h\r\n\x1b[2m\xe2\x94\x80\xe2\x94\x80 Reconnected \xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n";

// Parts of `SessionView` in files of their own, beside this one.
#[path = "completion.rs"]
mod completion;
#[path = "find.rs"]
mod find;
#[path = "overlay.rs"]
mod overlay;

pub(crate) enum SessionViewEvent {
    /// The user asked to close this tab.
    Close,
    /// A restored pane was asked to connect.
    Started,
    /// Something its tab shows changed (see `TabState`). Output alone
    /// doesn't: the tab strip and saved layout stay as they are.
    TabChanged,
}

/// What a pane's tab shows of it: the title-bar entry, the saved layout and
/// the lists of open sessions.
#[derive(Clone, PartialEq)]
struct TabState {
    title: Option<SharedString>,
    bell: bool,
    busy: bool,
    idle: bool,
    connected: bool,
    files_only: bool,
    os: HostOs,
}

enum Phase {
    /// Restored at launch: shown, not connected until asked.
    Idle,
    Connecting(Stage),
    TrustKey {
        key: ServerKey,
        reply: Option<oneshot::Sender<bool>>,
    },
    Secret {
        request: SecretRequest,
        input: Entity<InputState>,
        reply: Option<oneshot::Sender<Option<Secret>>>,
    },
    Challenge {
        name: String,
        instructions: String,
        fields: Vec<(ChallengeField, Entity<InputState>)>,
        reply: Option<oneshot::Sender<Option<Vec<Secret>>>>,
    },
    Running,
    /// The connection dropped after the shell opened. The terminal stays
    /// usable for reading while the session reconnects in the background.
    Reconnecting {
        reason: String,
        /// Failed attempts so far.
        attempt: u32,
        /// When the next attempt starts; `None` while one is under way.
        retry_at: Option<Instant>,
        stage: Option<Stage>,
    },
    Closed {
        exit_status: Option<u32>,
    },
    Failed(SessionFailure),
}

/// Where the grid was last painted, for mapping the pointer to cells.
#[derive(Debug, Clone, Copy)]
pub(super) struct GridLayout {
    pub(super) origin: Point<Pixels>,
    pub(super) cell: Size<Pixels>,
}

/// One session tab.
pub(crate) struct SessionView {
    host: HostId,
    name: SharedString,
    address: (String, u16),
    os: HostOs,
    phase: Phase,
    pub(super) terminal: Terminal,
    input: Option<SessionInput>,
    /// The connection this pane shares with its splits.
    group: SessionGroup,
    /// The status bar's server stats.
    stats: super::stats::StatsState,
    /// This pane shows the stats bar (one pane per connection in a tab does).
    stats_shown: bool,
    /// The stats detail panel is open.
    stats_open: bool,
    /// The sparklines' last five minutes.
    stats_history: super::stats::History,
    /// The shell keystrokes go to; `None` while none is open.
    shell: Option<ShellId>,
    /// A shell has been open at least once, so connection progress shows in
    /// the bottom bar instead of covering the terminal.
    connected_once: bool,
    focus: FocusHandle,
    /// The connection prompt's safe choice (Cancel), focused when the
    /// host-key question appears so the keyboard can answer it.
    prompt_focus: FocusHandle,
    pub(super) layout: Option<GridLayout>,
    selecting: bool,
    scroll_remainder: f32,
    /// The shell's prompt, the completion menu and command history.
    prompt: Prompt,
    /// Fetches server data for completion.
    fetcher: completion::Fetcher,
    /// Shows a new completion list once typing pauses at this input;
    /// replaced (and so cancelled) when the input changes.
    reveal: Option<(String, Task<()>)>,
    /// Text being composed with an input method (dead keys, CJK), drawn at
    /// the cursor until it's committed.
    marked: Option<String>,
    scrollback: usize,
    /// Blink phase of a blinking cursor.
    blink_on: bool,
    last_typed: Instant,
    /// The title the remote program set (OSC 0/2).
    title: Option<SharedString>,
    /// The bell rang while this tab wasn't being looked at.
    bell: bool,
    /// The terminal has the keyboard, for focus reports (mode 1004) and
    /// the bell.
    focused: bool,
    /// What the tab showed when `TabChanged` was last sent.
    tab: TabState,
    /// The button a program with mouse reporting saw pressed.
    mouse_held: Option<TermButton>,
    last_mouse_cell: Option<(u16, u16)>,
    /// The find bar's field, while it's open.
    find: Option<Entity<InputState>>,
    /// The last find matched nothing.
    find_missed: bool,
    /// The Files panel, kept while hidden so transfers carry on.
    files: Option<Entity<FilesPanel>>,
    files_shown: bool,
    /// The tab was opened for its files: they fill it and the terminal is
    /// hidden until asked for.
    files_only: bool,
    /// The agent panel, kept while hidden so the conversation carries on.
    agent: Option<Entity<AgentPanel>>,
    agent_shown: bool,
    /// The agent panel fills the tab.
    agent_wide: bool,
    _blink: Task<()>,
    _events: Option<Task<()>>,
    _countdown: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SessionViewEvent> for SessionView {}

impl SessionView {
    pub(crate) fn new(host: HostId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_in(host, SessionGroup::new(), true, window, cx)
    }

    /// A pane for `host` on `group`'s connection; `connect: false` leaves it
    /// idle until the user asks (restored layouts).
    pub(crate) fn new_in(
        host: HostId,
        group: SessionGroup,
        connect: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (name, address, os) = HostStore::global(cx)
            .read(cx)
            .host(host)
            .map(|h| (h.name.clone().into(), (h.hostname.clone(), h.port), h.os))
            .unwrap_or_else(|| ("Host".into(), (String::new(), 22), HostOs::Unknown));
        let palette = crate::theme::terminal_palette(cx);
        let scrollback = terminal_settings(cx).scrollback();
        let focus = cx.focus_handle();
        let blink = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                let alive = this.update_in(cx, |this, window, cx| this.blink(window, cx));
                if alive.is_err() {
                    break;
                }
            }
        });
        let mut view = Self {
            host,
            name,
            address,
            os,
            phase: Phase::Connecting(Stage::Resolving),
            terminal: Terminal::new(GridSize::new(100, 30), scrollback, palette),
            input: None,
            shell: None,
            connected_once: false,
            focus: focus.clone(),
            prompt_focus: cx.focus_handle(),
            layout: None,
            selecting: false,
            scroll_remainder: 0.,
            prompt: Prompt::default(),
            fetcher: Default::default(),
            reveal: None,
            marked: None,
            scrollback,
            blink_on: true,
            last_typed: Instant::now(),
            title: None,
            bell: false,
            focused: false,
            tab: TabState {
                title: None,
                bell: false,
                busy: false,
                idle: false,
                connected: false,
                files_only: false,
                os,
            },
            mouse_held: None,
            last_mouse_cell: None,
            find: None,
            find_missed: false,
            files: None,
            files_shown: false,
            files_only: false,
            agent: None,
            agent_shown: false,
            agent_wide: false,
            stats: Default::default(),
            stats_shown: true,
            stats_open: false,
            stats_history: Default::default(),
            group,
            _blink: blink,
            _events: None,
            _countdown: None,
            _subscriptions: vec![
                cx.observe_global::<gpui_kit::component::Theme>(|this, cx| {
                    this.terminal
                        .set_palette(crate::theme::terminal_palette(cx));
                    cx.notify();
                }),
                cx.observe(
                    &crate::settings::SettingsModel::global(cx),
                    |this, _, cx| {
                        this.sync_stats(cx);
                        let lines = terminal_settings(cx).scrollback();
                        if lines != this.scrollback {
                            this.scrollback = lines;
                            this.terminal.set_scrollback(lines);
                        }
                        cx.notify();
                    },
                ),
                cx.on_focus(&focus, window, |this, _, cx| this.focus_changed(true, cx)),
                cx.on_blur(&focus, window, |this, _, cx| this.focus_changed(false, cx)),
                // Every redraw passes here; the tab hears only of its own
                // changes.
                cx.observe_self(|this, cx| this.sync_tab(cx)),
            ],
        };
        // The host list stops showing this pane's figures when it goes.
        let (host, pane) = (view.host, cx.entity_id());
        cx.on_release(move |_, cx| {
            super::stats::LiveStats::global(cx)
                .update(cx, |live, cx| live.set(host, pane, None, cx));
        })
        .detach();
        if connect {
            view.connect(window, cx);
        } else {
            view.phase = Phase::Idle;
        }
        view.load_history(window, cx);
        view.tab = view.tab_state();
        view
    }

    fn tab_state(&self) -> TabState {
        TabState {
            title: self.title.clone(),
            bell: self.bell,
            busy: self.is_busy(),
            idle: self.is_idle(),
            connected: self.is_connected(),
            files_only: self.files_only(),
            os: self.os,
        }
    }

    /// Tells the tab when something it shows changed.
    fn sync_tab(&mut self, cx: &mut Context<Self>) {
        let tab = self.tab_state();
        if tab != self.tab {
            self.tab = tab;
            cx.emit(SessionViewEvent::TabChanged);
        }
    }

    /// The terminal gained or lost the keyboard: a program that asked is
    /// told (mode 1004), and a bell rung meanwhile has been seen.
    fn focus_changed(&mut self, focused: bool, cx: &mut Context<Self>) {
        if focused == self.focused {
            return;
        }
        self.focused = focused;
        if let Some(report) = self.terminal.focus_report(focused) {
            self.write_raw(report.to_vec());
        }
        if focused {
            self.clear_bell(cx);
        }
    }

    fn files_offline(&self, cx: &mut Context<Self>) {
        if let Some(panel) = &self.files {
            panel.update(cx, |panel, cx| panel.disconnected(cx));
        }
        if let Some(panel) = &self.agent {
            panel.update(cx, |panel, cx| panel.disconnected(cx));
        }
    }

    /// The side panel kept in `slot`: made by `new` the first time (on this
    /// pane's session, if a shell is open), with its events going to
    /// `on_event`. Kept while hidden, so its work carries on.
    fn side_panel<P, E>(
        &mut self,
        slot: impl Fn(&mut Self) -> &mut Option<Entity<P>>,
        new: impl FnOnce(Option<SessionInput>, &mut Window, &mut Context<P>) -> P,
        on_event: impl FnMut(&mut Self, &Entity<P>, &E, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<P>
    where
        P: EventEmitter<E>,
        E: 'static,
    {
        if let Some(panel) = slot(self) {
            return panel.clone();
        }
        let input = self.shell.and(self.input.clone());
        let panel = cx.new(|cx| new(input, window, cx));
        self._subscriptions
            .push(cx.subscribe_in(&panel, window, on_event));
        *slot(self) = Some(panel.clone());
        panel
    }

    /// Shows the agent panel (creating it the first time) and focuses its
    /// message field.
    pub(crate) fn show_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.host;
        let panel = self.side_panel(
            |this| &mut this.agent,
            |input, window, cx| AgentPanel::new(host, input, window, cx),
            |this, _, event: &AgentPanelEvent, window, cx| match event {
                AgentPanelEvent::Close => this.hide_agent(window, cx),
                AgentPanelEvent::Wide(wide) => this.set_agent_wide(*wide, cx),
                AgentPanelEvent::TypeCommand(command) => this.type_suggestion(command, window, cx),
                // A tab's thread is no fleet job.
                AgentPanelEvent::JobChanged => {}
            },
            window,
            cx,
        );
        self.agent_shown = true;
        panel.update(cx, |panel, cx| panel.warm(cx));
        window.focus(&panel.focus_handle(cx), cx);
        cx.notify();
    }

    /// Asks the agent about the selection, or the screen without one.
    fn ask_agent(&mut self, question: Question, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .terminal
            .selection_text()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| self.terminal.visible_text());
        if text.trim().is_empty() {
            return;
        }
        let message = crate::agent::question_message(question, &text);
        self.show_agent(window, cx);
        if let Some(panel) = &self.agent {
            panel.update(cx, |panel, cx| panel.ask_about(message, window, cx));
        }
    }

    fn explain_this(&mut self, _: &ExplainThis, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_agent(Question::Explain, window, cx);
    }

    fn fix_this(&mut self, _: &FixThis, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_agent(Question::Fix, window, cx);
    }

    /// Types a command the agent suggested at the prompt, without Enter,
    /// and hands the keyboard to the terminal so the user decides.
    fn type_suggestion(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.type_text(command, false, cx) {
            self.set_agent_wide(false, cx);
            window.focus(&self.focus, cx);
        }
    }

    fn set_agent_wide(&mut self, wide: bool, cx: &mut Context<Self>) {
        self.agent_wide = wide;
        if let Some(panel) = &self.agent {
            panel.update(cx, |panel, cx| panel.set_wide(wide, cx));
        }
        cx.notify();
    }

    fn hide_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_agent_wide(false, cx);
        self.agent_shown = false;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn toggle_agent(&mut self, _: &ToggleAgent, window: &mut Window, cx: &mut Context<Self>) {
        if self.agent_shown {
            self.hide_agent(window, cx);
        } else {
            self.show_agent(window, cx);
        }
    }

    /// Opens a server file in an editor tab that saves through `panel`.
    fn edit_file(
        &mut self,
        panel: &Entity<FilesPanel>,
        path: &termon_core::RemotePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = cx
            .try_global::<crate::sessions::WorkspaceHandle>()
            .and_then(|handle| handle.0.upgrade())
        else {
            return;
        };
        let (source, host, path) = (panel.downgrade(), self.name(), path.clone());
        window.defer(cx, move |window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_editor(source, host, path, window, cx)
            });
        });
    }

    /// Shows the Files panel (creating it the first time) and focuses it.
    pub(crate) fn show_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.side_panel(
            |this| &mut this.files,
            |input, _, cx| FilesPanel::new(input, cx),
            |this, panel, event: &FilesPanelEvent, window, cx| match event {
                FilesPanelEvent::Close => this.hide_files(window, cx),
                FilesPanelEvent::ShowTerminal => this.show_terminal(window, cx),
                FilesPanelEvent::Expand => this.show_files_only(window, cx),
                FilesPanelEvent::Edit(path) => this.edit_file(panel, path, window, cx),
            },
            window,
            cx,
        );
        self.files_shown = true;
        window.focus(&panel.focus_handle(cx), cx);
        cx.notify();
    }

    /// Shows the files across the whole tab, with a local pane beside them.
    pub(crate) fn show_files_only(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files_only = true;
        self.show_files(window, cx);
        if let Some(panel) = &self.files {
            panel.update(cx, |panel, cx| panel.set_wide(true, cx));
        }
    }

    pub(crate) fn files_only(&self) -> bool {
        self.files_only && self.files_shown
    }

    /// From files-only: the terminal comes back with the panel beside it.
    fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files_only = false;
        if let Some(panel) = &self.files {
            panel.update(cx, |panel, cx| panel.set_wide(false, cx));
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn hide_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.files_only {
            self.show_terminal(window, cx);
        }
        self.files_shown = false;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn files_only_action(
        &mut self,
        _: &ShowFilesOnly,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_files_only(window, cx);
    }

    fn toggle_files(&mut self, _: &ToggleFiles, window: &mut Window, cx: &mut Context<Self>) {
        if self.files_shown {
            self.hide_files(window, cx);
        } else {
            self.show_files(window, cx);
        }
    }

    fn load_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = crate::core(cx).history().load(self.host);
        cx.spawn_in(window, async move |this, cx| match task.await {
            Ok(history) => {
                let _ = this.update(cx, |this, _| this.prompt.set_history(history));
            }
            Err(error) => tracing::warn!(%error, "couldn't load command history"),
        })
        .detach();
    }

    /// The connection this pane shares with its splits.
    pub(crate) fn group(&self) -> &SessionGroup {
        &self.group
    }

    /// Shares this pane's latest figures with the host list, or withdraws
    /// them when there are none to share.
    fn publish_stats(&self, cx: &mut Context<Self>) {
        let stats = self
            .stats
            .shown()
            .filter(|_| self.is_connected() || self.shell.is_some())
            .cloned();
        let (host, pane) = (self.host, cx.entity_id());
        super::stats::LiveStats::global(cx).update(cx, |live, cx| live.set(host, pane, stats, cx));
    }

    /// Whether this pane shows (and so reads) server stats.
    pub(crate) fn set_stats_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.stats_shown != shown {
            self.stats_shown = shown;
            self.sync_stats(cx);
            cx.notify();
        }
    }

    fn sync_stats(&self, cx: &App) {
        if let Some(input) = &self.input {
            input.show_stats(self.stats_shown && terminal_settings(cx).server_stats);
        }
    }

    /// Not connected yet: restored at launch.
    pub(crate) fn is_idle(&self) -> bool {
        matches!(self.phase, Phase::Idle)
    }

    /// Connects a restored pane.
    pub(crate) fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_idle() {
            self.connect(window, cx);
            cx.emit(SessionViewEvent::Started);
            cx.notify();
        }
    }

    pub(crate) fn host_id(&self) -> HostId {
        self.host
    }

    /// The live session's input, while connected.
    pub(crate) fn session_input(&self) -> Option<SessionInput> {
        self.is_connected().then(|| self.input.clone()).flatten()
    }

    /// A shell is open and usable.
    pub(crate) fn is_connected(&self) -> bool {
        matches!(self.phase, Phase::Running) && self.input.is_some()
    }

    pub(crate) fn name(&self) -> SharedString {
        self.name.clone()
    }

    /// The title the remote program set, if any.
    pub(crate) fn title(&self) -> Option<SharedString> {
        self.title.clone()
    }

    /// The bell rang while the tab was in the background.
    pub(crate) fn rang(&self) -> bool {
        self.bell
    }

    pub(crate) fn clear_bell(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.bell) {
            cx.notify();
        }
    }

    pub(crate) fn os(&self) -> HostOs {
        self.os
    }

    /// `true` while connecting, reconnecting or asking something.
    pub(crate) fn is_busy(&self) -> bool {
        !matches!(
            self.phase,
            Phase::Idle | Phase::Running | Phase::Closed { .. } | Phase::Failed(_)
        )
    }

    /// Starts (or restarts) the connection. Earlier output stays on screen;
    /// nothing typed before is sent again.
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let size = self.terminal.size();
        let SessionHandle { mut events, input } = crate::core(cx).sessions().open_in(
            &self.group,
            self.host,
            PtySize::cells(size.cols, size.rows),
        );
        self.input = Some(input);
        self.sync_stats(cx);
        self.stats = Default::default();
        self.stats_history.clear();
        self.publish_stats(cx);
        self.shell = None;
        self.set_progress(Stage::Resolving);
        self._events = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(first) = events.recv().await {
                let mut output = output_len(&first);
                let mut batch = vec![first];
                while batch.len() < EVENT_BATCH && output < OUTPUT_BUDGET {
                    match events.try_recv() {
                        Ok(event) => {
                            output += output_len(&event);
                            batch.push(event);
                        }
                        Err(_) => break,
                    }
                }
                let alive = this.update_in(cx, |this, window, cx| {
                    for event in batch {
                        this.handle(event, window, cx);
                    }
                    this.refresh_completion(cx);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
                if output >= OUTPUT_BUDGET {
                    // Let the window draw before parsing more.
                    cx.background_executor()
                        .timer(Duration::from_millis(1))
                        .await;
                }
            }
        }));
        cx.notify();
    }

    /// Shows connection progress: over the terminal the first time, in the
    /// bottom bar once a shell has been open.
    fn set_progress(&mut self, stage: Stage) {
        self.phase = match &mut self.phase {
            Phase::Reconnecting {
                reason, attempt, ..
            } => Phase::Reconnecting {
                reason: std::mem::take(reason),
                attempt: *attempt,
                retry_at: None,
                stage: Some(stage),
            },
            _ if self.connected_once => Phase::Reconnecting {
                reason: String::new(),
                attempt: 0,
                retry_at: None,
                stage: Some(stage),
            },
            _ => Phase::Connecting(stage),
        };
    }

    fn handle(&mut self, event: SessionEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SessionEvent::Stage(stage) => {
                if matches!(
                    self.phase,
                    Phase::Connecting(_) | Phase::Reconnecting { .. }
                ) {
                    self.set_progress(stage);
                }
            }
            SessionEvent::TrustHostKey { key, reply } => {
                let take_keyboard = self.has_keyboard(window, cx);
                self.phase = Phase::TrustKey {
                    key,
                    reply: Some(reply),
                };
                // Enter cancels; trusting takes a deliberate Tab first.
                if take_keyboard {
                    window.focus(&self.prompt_focus, cx);
                }
            }
            SessionEvent::Secret { request, reply } => {
                let take_keyboard = self.has_keyboard(window, cx);
                let input = self.secret_input(true, window, cx);
                if take_keyboard {
                    input.update(cx, |state, cx| state.focus(window, cx));
                }
                self.phase = Phase::Secret {
                    request,
                    input,
                    reply: Some(reply),
                };
            }
            SessionEvent::Challenge {
                name,
                instructions,
                fields,
                reply,
            } => {
                let take_keyboard = self.has_keyboard(window, cx);
                let fields: Vec<_> = fields
                    .into_iter()
                    .map(|field| {
                        let input = self.secret_input(!field.echo, window, cx);
                        (field, input)
                    })
                    .collect();
                if let (true, Some((_, first))) = (take_keyboard, fields.first()) {
                    first.update(cx, |state, cx| state.focus(window, cx));
                }
                self.phase = Phase::Challenge {
                    name,
                    instructions,
                    fields,
                    reply: Some(reply),
                };
            }
            SessionEvent::Banner(_) => {}
            SessionEvent::Connected { shell } => {
                if self.connected_once {
                    self.terminal.advance(RECONNECTED_MARK);
                } else if !self.has_keyboard(window, cx) {
                    // A tab connecting in the background leaves the keyboard
                    // where it is.
                } else if let (true, Some(panel)) = (self.files_only, &self.files) {
                    window.focus(&panel.focus_handle(cx), cx);
                } else {
                    // Only the first time: a tab reconnecting in the
                    // background mustn't take focus from the one in use.
                    window.focus(&self.focus, cx);
                }
                self.connected_once = true;
                self.prompt.reset();
                self.shell = Some(shell);
                self.phase = Phase::Running;
                self._countdown = None;
                self.completion_connected(cx);
                if let (Some(panel), Some(input)) = (&self.files, &self.input) {
                    let input = input.clone();
                    panel.update(cx, |panel, cx| panel.connected(input, cx));
                }
                if let (Some(panel), Some(input)) = (&self.agent, &self.input) {
                    let (input, shown) = (input.clone(), self.agent_shown);
                    panel.update(cx, |panel, cx| {
                        panel.connected(input, cx);
                        if shown {
                            panel.warm(cx);
                        }
                    });
                }
            }
            SessionEvent::ConnectionLost { reason } => {
                self.files_offline(cx);
                if self.stats != super::stats::StatsState::Off {
                    self.stats = Default::default();
                }
                self.publish_stats(cx);
                self.shell = None;
                self.selecting = false;
                self.phase = Phase::Reconnecting {
                    reason,
                    attempt: 0,
                    retry_at: None,
                    stage: None,
                };
            }
            SessionEvent::Reconnecting {
                attempt,
                delay,
                reason,
            } => {
                self.phase = Phase::Reconnecting {
                    reason,
                    attempt,
                    retry_at: Some(Instant::now() + delay),
                    stage: None,
                };
                self.start_countdown(window, cx);
            }
            SessionEvent::Stats(update) => {
                self.stats.update(update);
                if let Some(stats) = self.stats.shown() {
                    self.stats_history.push(stats);
                }
                self.publish_stats(cx);
            }
            SessionEvent::OsDetected(os) => {
                self.os = os;
                HostStore::global(cx).update(cx, |store, cx| store.reload(cx));
            }
            SessionEvent::Output(bytes) => {
                let output = self.prompt.output(&mut self.terminal, &bytes);
                for effect in output.effects {
                    self.apply(effect);
                }
                if let Some(command) = output.command {
                    self.remember(command, cx);
                }
            }
            SessionEvent::Closed { exit_status } => {
                self.files_offline(cx);
                self.input = None;
                self.shell = None;
                self._countdown = None;
                self.phase = Phase::Closed { exit_status };
                self.publish_stats(cx);
            }
            SessionEvent::Failed(failure) => {
                self.files_offline(cx);
                self.input = None;
                self.shell = None;
                self._countdown = None;
                self.phase = Phase::Failed(failure);
                self.publish_stats(cx);
            }
        }
    }

    /// Acts on what output asked of the terminal: answers its queries,
    /// takes a title, notes the bell.
    fn apply(&mut self, effect: Effect) {
        match effect {
            Effect::Reply(reply) => {
                if let (Some(input), Some(shell)) = (&self.input, self.shell) {
                    input.write(shell, reply);
                }
            }
            Effect::Title(title) => {
                self.title = title
                    .map(|t| t.chars().filter(|c| !c.is_control()).take(200).collect())
                    .filter(|t: &String| !t.trim().is_empty())
                    .map(SharedString::from);
            }
            // Only worth showing for a tab that isn't being looked at.
            Effect::Bell => self.bell = !self.focused,
            // The prompt reads shell-integration marks as output passes.
            Effect::Shell { .. } => {}
        }
    }

    /// Writes bytes as they are: no scrolling, no selection change.
    fn write_raw(&self, bytes: Vec<u8>) {
        if let (Some(input), Some(shell)) = (&self.input, self.shell) {
            input.write(shell, bytes);
        }
    }

    fn blink(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let blinking = self.terminal.cursor_blinking() && self.focus.is_focused(window);
        let on = !blinking || self.last_typed.elapsed() < BLINK || !self.blink_on;
        if on != self.blink_on {
            self.blink_on = on;
            cx.notify();
        }
    }

    /// Whether to draw the cursor this frame.
    pub(super) fn cursor_shown(&self) -> bool {
        self.blink_on || !self.terminal.cursor_blinking()
    }

    pub(crate) fn marked_text(&self) -> Option<&str> {
        self.marked.as_deref()
    }

    pub(crate) fn focus_handle_ref(&self) -> &FocusHandle {
        &self.focus
    }

    /// Whether the keyboard is in this pane (or nowhere), so a new question
    /// may take it. A pane in another tab mustn't: keys meant for the tab
    /// in use would answer it unseen.
    fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        let Some(focused) = window.focused(cx) else {
            return true;
        };
        let panel = |focus: Option<FocusHandle>| {
            focus.is_some_and(|focus| focus.contains_focused(window, cx))
        };
        focused == self.focus
            || focused == self.prompt_focus
            || focused == Focusable::focus_handle(self, cx)
            || self.focus.contains_focused(window, cx)
            || panel(self.files.as_ref().map(|p| p.focus_handle(cx)))
            || panel(self.agent.as_ref().map(|p| p.focus_handle(cx)))
    }

    fn secret_input(
        &mut self,
        masked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx).masked(masked));
        self._subscriptions.push(cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_prompt(window, cx);
                }
            },
        ));
        input
    }

    fn answer_host_key(&mut self, trust: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Phase::TrustKey { reply, .. } = &mut self.phase
            && let Some(reply) = reply.take()
        {
            let _ = reply.send(trust);
            self.set_progress(Stage::Handshake);
            if !trust {
                window.focus(&self.focus, cx);
            }
            cx.notify();
        }
    }

    fn submit_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &mut self.phase {
            Phase::Secret { input, reply, .. } => {
                let secret = Secret::new(input.read(cx).value().to_string());
                if let Some(reply) = reply.take() {
                    let _ = reply.send(Some(secret));
                }
            }
            Phase::Challenge { fields, reply, .. } => {
                let answers = fields
                    .iter()
                    .map(|(_, input)| Secret::new(input.read(cx).value().to_string()))
                    .collect();
                if let Some(reply) = reply.take() {
                    let _ = reply.send(Some(answers));
                }
            }
            _ => return,
        }
        self.set_progress(Stage::Authenticating);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn cancel_prompt(&mut self, cx: &mut Context<Self>) {
        match &mut self.phase {
            Phase::Secret { reply, .. } => {
                if let Some(reply) = reply.take() {
                    let _ = reply.send(None);
                }
            }
            Phase::Challenge { reply, .. } => {
                if let Some(reply) = reply.take() {
                    let _ = reply.send(None);
                }
            }
            Phase::TrustKey { reply, .. } => {
                if let Some(reply) = reply.take() {
                    let _ = reply.send(false);
                }
            }
            _ => return,
        }
        self.set_progress(Stage::Authenticating);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(SessionViewEvent::Close);
    }

    /// Starts a new session after the last one ended or failed.
    fn reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.connect(window, cx);
    }

    /// Skips the wait before the next background attempt.
    fn reconnect_now(&mut self, cx: &mut Context<Self>) {
        if let (Some(input), Phase::Reconnecting { retry_at, .. }) = (&self.input, &mut self.phase)
            && input.reconnect_now()
        {
            *retry_at = None;
            self._countdown = None;
            cx.notify();
        }
    }

    /// Redraws once a second while waiting to retry, for the countdown.
    fn start_countdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._countdown = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let waiting = this.update(cx, |this, cx| {
                    cx.notify();
                    matches!(
                        this.phase,
                        Phase::Reconnecting {
                            retry_at: Some(_),
                            ..
                        }
                    )
                });
                if !matches!(waiting, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn forget_host_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (host, port) = self.address.clone();
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (host, port, this) = (host.clone(), port, this.clone());
            alert
                .title("Remove the saved host key?")
                .description(
                    "Only do this if you know why the key changed, for example because the \
                     server was reinstalled. Termon will show the new key and ask before \
                     connecting.",
                )
                .confirm()
                .ok_text("Remove and reconnect")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let task = crate::core(cx).known_hosts().remove(&host, port);
                    let this = this.clone();
                    window
                        .spawn(cx, async move |cx| {
                            let result = task.await;
                            cx.update(|window, cx| match result {
                                Ok(_) => {
                                    this.update(cx, |view, cx| view.connect(window, cx)).ok();
                                }
                                Err(error) => window.push_notification(
                                    Notification::error(format!(
                                        "Couldn’t remove the key. {error}"
                                    )),
                                    cx,
                                ),
                            })
                            .ok();
                        })
                        .detach();
                    true
                })
        });
    }

    // ---- terminal input -------------------------------------------------

    fn send(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.last_typed = Instant::now();
        self.blink_on = true;
        if let (Some(input), Some(shell)) = (&self.input, self.shell)
            && input.write(shell, bytes)
        {
            if self.terminal.display_offset() != 0 {
                self.terminal.scroll_to_bottom();
            }
            self.terminal.clear_selection();
            // The echo decides the menu; until it comes, keep it as it is.
            cx.notify();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let m = keystroke.modifiers;
        if self.is_idle() {
            if keystroke.key == "enter" && !m.modified() {
                self.start(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        // App shortcuts never reach the server.
        if m.platform {
            return;
        }
        // Ctrl+Space opens the completion list at a prompt.
        if keystroke.key == "space"
            && m.control
            && !m.alt
            && !m.shift
            && self.request_completions(cx)
        {
            cx.stop_propagation();
            return;
        }
        let plain = !m.control && !m.alt && !m.shift && !m.function;
        if plain && self.menu_key(&keystroke.key, cx) {
            cx.stop_propagation();
            return;
        }
        self.track_prompt(&keystroke.key, m.control);
        let mods = Mods {
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
        };
        let app_cursor = self.terminal.app_cursor();
        let bytes = if keystroke.key.chars().count() > 1 {
            Key::from_name(&keystroke.key).and_then(|key| encode_key(key, mods, app_cursor))
        } else if m.control {
            encode_key(Key::Text(&keystroke.key), mods, app_cursor)
        } else if let Some(text) = keystroke.key_char.as_deref() {
            let meta =
                m.alt && (!cfg!(target_os = "macos") || terminal_settings(cx).option_as_meta);
            if meta {
                // Alt is Meta: ESC, then the unmodified key.
                let base = if m.shift {
                    keystroke.key.to_uppercase()
                } else {
                    keystroke.key.clone()
                };
                let mods = Mods {
                    alt: true,
                    ..Mods::default()
                };
                encode_key(Key::Text(&base), mods, app_cursor)
            } else if text.chars().any(char::is_control) {
                encode_key(Key::Text(text), Mods::default(), app_cursor)
            } else {
                // Printable text goes through the platform's text input, so
                // dead keys, Option-composed characters and input methods
                // work (`replace_text_in_range`).
                return;
            }
        } else {
            None
        };
        if let Some(bytes) = bytes {
            cx.stop_propagation();
            self.send(bytes, cx);
        }
    }

    // ---- completion menu ---------------------------------------------------

    fn suggestions_enabled(&self, cx: &App) -> bool {
        crate::settings::SettingsModel::global(cx)
            .read(cx)
            .settings()
            .terminal
            .suggestions
    }

    /// Notes where the command starts before the first key at a prompt, and
    /// that a command runs when Enter is pressed.
    fn track_prompt(&mut self, key: &str, ctrl: bool) {
        let running = matches!(self.phase, Phase::Running);
        self.prompt.key(&self.terminal, running, key, ctrl);
    }

    fn remember(&mut self, command: String, cx: &mut Context<Self>) {
        if !self.suggestions_enabled(cx) {
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        if !self.prompt.remember(&command, now) {
            return;
        }
        let task = crate::core(cx).history().record(self.host, &command);
        cx.background_spawn(async move {
            if let Err(error) = task.await {
                tracing::warn!(%error, "couldn't save the command to history");
            }
        })
        .detach();
    }

    /// Recomputes the menu for what's on the prompt line now, fetches what
    /// it needs from the server, and types the integration hook if it's
    /// waiting for a prompt.
    fn refresh_completion(&mut self, cx: &mut Context<Self>) {
        let enabled = matches!(self.phase, Phase::Running) && self.suggestions_enabled(cx);
        let on_demand = terminal_settings(cx).suggestions_on_demand;
        self.prompt.set_on_demand(on_demand);
        let engine = super::completion_engine(cx);
        let fetch = self.prompt.refresh(&self.terminal, enabled, &engine);
        if !fetch.is_empty() {
            self.fetch(fetch, cx);
        }
        // A new list shows once typing pauses, so it doesn't flicker while
        // you type quickly.
        match self.prompt.menu() {
            Some(menu) if !menu.open && !on_demand => {
                let pending = self.reveal.as_ref().map(|(input, _)| input);
                if pending != Some(&menu.input) {
                    let input = menu.input.clone();
                    let task = cx.spawn({
                        let input = input.clone();
                        async move |this, cx| {
                            cx.background_executor().timer(MENU_DELAY).await;
                            let _ = this.update(cx, |this, cx| {
                                this.prompt.reveal(&input);
                                this.reveal = None;
                                cx.notify();
                            });
                        }
                    });
                    self.reveal = Some((input, task));
                }
            }
            _ => self.reveal = None,
        }
        if enabled {
            self.type_hook(cx);
        }
        cx.notify();
    }

    /// The grey hint after the cursor.
    pub(super) fn ghost(&self) -> Option<&str> {
        self.prompt.ghost()
    }

    /// Handles a key aimed at the open menu. `false` lets it go to the shell.
    fn menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let action = self.prompt.menu_key(key);
        self.menu_action(action, cx)
    }

    /// Carries out what the menu made of a key or click; `false` if nothing.
    fn menu_action(&mut self, action: MenuKey, cx: &mut Context<Self>) -> bool {
        match action {
            MenuKey::Pass => return false,
            MenuKey::Changed => {}
            MenuKey::Type(bytes) => self.send(bytes, cx),
        }
        cx.notify();
        true
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.prompt.menu().filter(|m| m.open)?;
        let layout = self.layout?;
        let design = crate::theme::colors::colors(cx);
        let theme = cx.theme();
        let rows = self.terminal.size().rows;
        let x = layout.origin.x + layout.cell.width * f32::from(menu.col);
        // Below the prompt, or above it in the lower half of the screen.
        let (y, anchor) = if menu.row < rows / 2 {
            (
                layout.origin.y + layout.cell.height * f32::from(menu.row + 1) + px(2.),
                gpui_kit::Anchor::TopLeft,
            )
        } else {
            (
                layout.origin.y + layout.cell.height * f32::from(menu.row) - px(2.),
                gpui_kit::Anchor::BottomLeft,
            )
        };
        let mono = theme.mono_font_family.clone();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let items = menu.shown().map(|(i, item)| {
            let selected = i == menu.selected;
            let line = item.kind == SuggestionKind::History && item.label.contains(' ');
            // Matched letters stand out on a word; on a history line, what
            // was typed is dimmed so the rest stands out.
            let emphasis = if line {
                gpui_kit::HighlightStyle {
                    color: Some(theme.muted_foreground),
                    ..Default::default()
                }
            } else {
                gpui_kit::HighlightStyle {
                    color: Some(design.fg),
                    font_weight: Some(gpui_kit::FontWeight::MEDIUM),
                    ..Default::default()
                }
            };
            let label = gpui_kit::StyledText::new(item.label.clone())
                .with_highlights(char_ranges(&item.label, &item.matched).map(|r| (r, emphasis)));
            let detail = item_detail(item, now);
            // A line that's hard to undo is marked, and says why.
            let (icon, tint) = match item.risk {
                Some(_) => (
                    Icon::new(gpui_kit::assets::IconName::TriangleAlert),
                    design.danger,
                ),
                None => (Icon::new(kind_icon(item.kind)), theme.muted_foreground),
            };
            h_flex()
                .id(("completion-item", i))
                .justify_between()
                .gap_4()
                .px_2()
                .py_0p5()
                .rounded(crate::theme::tokens::RADIUS_SM)
                .when(selected, |this| this.bg(design.veil).text_color(design.fg))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let action = this.prompt.accept(i, false);
                        this.menu_action(action, cx);
                    }),
                )
                .child(
                    h_flex()
                        .min_w_0()
                        .flex_none()
                        .gap_2()
                        .overflow_hidden()
                        .child(icon.xsmall().text_color(tint))
                        .child(label),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(tint)
                        .child(detail),
                )
        });
        // The highlighted item's whole description, when the row cuts it.
        let preview = menu
            .items
            .get(menu.selected)
            .filter(|item| row_cut_off(item, now))
            .and_then(|item| item.description.clone());
        let count = menu.items.len();
        let mut hint = String::from("Tab to complete · ↑↓ to choose");
        if menu.ghost.is_some() {
            hint.push_str(" · → takes the hint");
        }
        hint.push_str(" · Esc to close");
        if let Some(risk) = menu.items.get(menu.selected).and_then(|i| i.risk) {
            hint = format!("{risk}: Enter only types it · Tab to complete · Esc to close");
        }
        if count > super::prompt::VISIBLE {
            hint = format!("{} of {count} · {hint}", menu.selected + 1);
        }
        let list = crate::theme::components::menu_surface(cx)
            .id("completion-menu")
            .test_support()
            .flex()
            .flex_col()
            .min_w(px(240.))
            .max_w(px(560.))
            .p_1()
            .gap_px()
            .text_color(design.fg_2)
            .font_family(mono)
            .text_sm()
            .children(items)
            .when_some(preview, |this, preview| {
                this.child(
                    div()
                        .id("completion-preview")
                        .px_2()
                        .pt_1()
                        .text_xs()
                        .text_color(design.fg_2)
                        .child(preview),
                )
            })
            .child(
                div()
                    .px_2()
                    .pt_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    // One line: it widens the menu, and is cut at its widest.
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(hint),
            );
        Some(
            gpui_kit::deferred(
                gpui_kit::anchored()
                    .position(gpui_kit::point(x, y))
                    .anchor(anchor)
                    .snap_to_window()
                    .child(list),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// Opens the completion list, if at a prompt with suggestions on.
    fn request_completions(&mut self, cx: &mut Context<Self>) -> bool {
        let asked = matches!(self.phase, Phase::Running)
            && self.suggestions_enabled(cx)
            && self.prompt.request(&self.terminal);
        if asked {
            self.refresh_completion(cx);
        }
        asked
    }

    fn show_completions(&mut self, _: &ShowCompletions, _: &mut Window, cx: &mut Context<Self>) {
        self.request_completions(cx);
    }

    fn tab(&mut self, _: &TerminalTab, _: &mut Window, cx: &mut Context<Self>) {
        if !self.menu_key("tab", cx) {
            self.track_prompt("tab", false);
            self.send(b"\t".to_vec(), cx);
        }
    }

    fn back_tab(&mut self, _: &TerminalBackTab, _: &mut Window, cx: &mut Context<Self>) {
        self.track_prompt("tab", false);
        self.send(b"\x1b[Z".to_vec(), cx);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.terminal.selection_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Whether the shell asked for bracketed paste, so pasted lines wait.
    pub(crate) fn bracketed_paste(&self) -> bool {
        self.terminal.bracketed_paste()
    }

    /// Types `text` at the prompt as a paste, then Return when `run`.
    /// `false` when the pane isn't connected.
    pub(crate) fn type_text(&mut self, text: &str, run: bool, cx: &mut Context<Self>) -> bool {
        if !self.is_connected() {
            return false;
        }
        let mut bytes = encode_paste(text, self.terminal.bracketed_paste());
        if run {
            bytes.push(b'\r');
        }
        self.send(bytes, cx);
        true
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let bytes = encode_paste(&text, self.terminal.bracketed_paste());
            self.send(bytes, cx);
        }
    }

    fn cell_at(&self, position: Point<Pixels>) -> Option<(u16, u16, bool)> {
        let layout = self.layout?;
        let size = self.terminal.size();
        let x = (position.x - layout.origin.x) / layout.cell.width;
        let y = (position.y - layout.origin.y) / layout.cell.height;
        let col = x.floor().clamp(0., f32::from(size.cols - 1)) as u16;
        let row = y.floor().clamp(0., f32::from(size.rows - 1)) as u16;
        Some((col, row, x.fract() >= 0.5))
    }

    fn mods(m: gpui_kit::Modifiers) -> Mods {
        Mods {
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
        }
    }

    /// Sends a pointer event to a program that asked for them (vim, tmux,
    /// htop). Shift keeps the pointer for selecting text, as in xterm.
    fn report_mouse(
        &mut self,
        event: TermMouse,
        position: Point<Pixels>,
        modifiers: gpui_kit::Modifiers,
    ) -> bool {
        let Some(tracking) = self.terminal.mouse_tracking() else {
            return false;
        };
        if modifiers.shift || self.input.is_none() {
            return false;
        }
        let Some((col, row, _)) = self.cell_at(position) else {
            return false;
        };
        if matches!(event, TermMouse::Move(_)) && self.last_mouse_cell == Some((col, row)) {
            return true;
        }
        self.last_mouse_cell = Some((col, row));
        if let Some(bytes) = encode_mouse(tracking, event, col, row, Self::mods(modifiers)) {
            self.write_raw(bytes);
        }
        true
    }

    fn term_button(button: MouseButton) -> Option<TermButton> {
        match button {
            MouseButton::Left => Some(TermButton::Left),
            MouseButton::Middle => Some(TermButton::Middle),
            MouseButton::Right => Some(TermButton::Right),
            _ => None,
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        if let Some(button) = Self::term_button(event.button)
            && self.report_mouse(TermMouse::Press(button), event.position, event.modifiers)
        {
            self.mouse_held = Some(button);
            cx.stop_propagation();
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        // ⌘-click (Ctrl-click on Linux) opens a link.
        if event.modifiers.secondary(cx)
            && let Some((col, row, _)) = self.cell_at(event.position)
            && let Some(url) = self.terminal.link_at(col, row)
        {
            cx.open_url(&url);
            return;
        }
        let Some((col, row, right)) = self.cell_at(event.position) else {
            return;
        };
        let kind = match event.click_count {
            2 => SelectionKind::Word,
            n if n >= 3 => SelectionKind::Line,
            _ => SelectionKind::Simple,
        };
        self.terminal.select_start(col, row, right, kind);
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting {
            let held = self.mouse_held.unwrap_or(TermButton::None);
            self.report_mouse(TermMouse::Move(held), event.position, event.modifiers);
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if let Some((col, row, right)) = self.cell_at(event.position) {
            self.terminal.select_update(col, row, right);
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(button) = self.mouse_held.take() {
            self.report_mouse(TermMouse::Release(button), event.position, event.modifiers);
            return;
        }
        if !self.selecting {
            return;
        }
        self.selecting = false;
        match self.terminal.selection_text() {
            None => self.terminal.clear_selection(),
            Some(text) if terminal_settings(cx).copy_on_select => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            Some(_) => {}
        }
        cx.notify();
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.layout.map(|l| l.cell.height).unwrap_or(px(17.));
        self.scroll_remainder += event.delta.pixel_delta(line_height).y / line_height;
        let lines = self.scroll_remainder.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll_remainder -= lines as f32;
        if self.terminal.mouse_tracking().is_some() && !event.modifiers.shift {
            // Programs with mouse reporting get wheel events.
            let button = if lines > 0 {
                TermButton::WheelUp
            } else {
                TermButton::WheelDown
            };
            for _ in 0..lines.unsigned_abs() {
                self.last_mouse_cell = None;
                self.report_mouse(TermMouse::Press(button), event.position, event.modifiers);
            }
        } else if self.terminal.alternate_scroll() {
            // Full-screen programs (less, vim) get arrow keys instead.
            let key = if lines > 0 { Key::Up } else { Key::Down };
            let app_cursor = self.terminal.app_cursor();
            if let Some(bytes) = encode_key(key, Mods::default(), app_cursor) {
                self.write_raw(bytes.repeat(lines.unsigned_abs() as usize));
            }
        } else {
            self.terminal.scroll(lines);
        }
        cx.notify();
    }

    fn zoom(&mut self, step: i32, window: &mut Window, cx: &mut Context<Self>) {
        let theme_size = f32::from(cx.theme().mono_font_size).round() as i32;
        let size = if step == 0 {
            None
        } else {
            let current = terminal_settings(cx)
                .font_size()
                .map_or(theme_size, i32::from);
            let min = i32::from(termon_settings::TerminalSettings::MIN_FONT_SIZE);
            let max = i32::from(termon_settings::TerminalSettings::MAX_FONT_SIZE);
            Some((current + step).clamp(min, max) as u16)
        };
        let task = crate::settings::SettingsModel::global(cx).update(cx, |model, cx| {
            model.update(|s| s.terminal.font_size = size, window, cx)
        });
        cx.spawn(async move |_, _| {
            if let Err(error) = task.await {
                tracing::error!(%error, "saving the terminal font size failed");
            }
        })
        .detach();
    }

    fn increase_font(&mut self, _: &IncreaseFontSize, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom(1, window, cx);
    }

    fn decrease_font(&mut self, _: &DecreaseFontSize, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom(-1, window, cx);
    }

    fn reset_font(&mut self, _: &ResetFontSize, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom(0, window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.terminal.select_all();
        cx.notify();
    }

    /// Clears the history; at a prompt the shell also redraws the screen
    /// (Ctrl+L), as Terminal.app's Clear does.
    fn clear(&mut self, _: &Clear, _: &mut Window, cx: &mut Context<Self>) {
        self.terminal.clear_history();
        if self.terminal.at_prompt() {
            self.write_raw(vec![0x0c]);
        }
        cx.notify();
    }

    /// Called while painting with the size the grid fits into.
    pub(super) fn fit(&mut self, size: GridSize, layout: GridLayout) {
        self.layout = Some(layout);
        let cell = (
            f32::from(layout.cell.width).round() as u16,
            f32::from(layout.cell.height).round() as u16,
        );
        self.terminal.set_cell_pixels(cell.0, cell.1);
        if size != self.terminal.size() {
            self.terminal.resize(size);
            if let Some(input) = &self.input {
                input.resize(PtySize {
                    cols: size.cols,
                    rows: size.rows,
                    pixel_width: size.cols.saturating_mul(cell.0),
                    pixel_height: size.rows.saturating_mul(cell.1),
                });
            }
        }
    }

    // ---- rendering ------------------------------------------------------

    fn render_terminal(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        div()
            .id("terminal")
            .test_support()
            .track_focus(&self.focus)
            .key_context(TERMINAL_CONTEXT)
            .flex_1()
            .min_h_0()
            .size_full()
            .cursor_text()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::tab))
            .on_action(cx.listener(Self::show_completions))
            .on_action(cx.listener(Self::back_tab))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::open_find))
            .on_action(cx.listener(Self::increase_font))
            .on_action(cx.listener(Self::decrease_font))
            .on_action(cx.listener(Self::reset_font))
            .on_action(cx.listener(Self::clear))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(element::terminal_canvas(cx.entity(), focused))
            .context_menu({
                let focus = self.focus.clone();
                let has_selection = self.terminal.selection_text().is_some();
                let files = if self.files_shown {
                    "Hide Files"
                } else {
                    "Show Files"
                };
                let agent = if self.agent_shown {
                    "Hide AI"
                } else {
                    "Ask AI…"
                };
                move |menu, _, _| {
                    menu.action_context(focus.clone())
                        .menu_with_disabled("Copy", Box::new(Copy), !has_selection)
                        .menu("Paste", Box::new(Paste))
                        .separator()
                        .menu("Select All", Box::new(SelectAll))
                        .menu("Find…", Box::new(Find))
                        .menu(files, Box::new(ToggleFiles))
                        .menu("Files Only", Box::new(ShowFilesOnly))
                        .menu(agent, Box::new(ToggleAgent))
                        .menu(
                            if has_selection {
                                "Explain This"
                            } else {
                                "Explain the Screen"
                            },
                            Box::new(ExplainThis),
                        )
                        .menu(
                            if has_selection {
                                "Fix This Error"
                            } else {
                                "Fix the Error on Screen"
                            },
                            Box::new(FixThis),
                        )
                        .separator()
                        .menu("Split Right", Box::new(crate::panes::SplitRight))
                        .menu("Split Down", Box::new(crate::panes::SplitDown))
                        .separator()
                        .menu("Run Snippet…", Box::new(crate::snippets::RunSnippet))
                        .menu(
                            "Run Snippet on All Panes…",
                            Box::new(crate::snippets::RunSnippetOnAllPanes),
                        )
                        .menu(
                            "Copy Public Key to Server…",
                            Box::new(crate::actions::CopyKeyToServer),
                        )
                        .separator()
                        .menu("Clear", Box::new(Clear))
                }
            })
    }
}

/// What tests read of a pane.
#[cfg(test)]
impl SessionView {
    /// What the status bar shows: CPU, disk and traffic figures as text.
    pub(crate) fn stats_text(&self) -> Option<[String; 4]> {
        match &self.stats {
            super::stats::StatsState::Shown(stats) => Some([
                stats.cpu.map(super::stats::percent).unwrap_or_default(),
                stats
                    .disk
                    .map(|d| super::stats::percent(d.percent()))
                    .unwrap_or_default(),
                stats
                    .traffic
                    .map(|t| super::stats::rate(t.received))
                    .unwrap_or_default(),
                stats
                    .traffic
                    .map(|t| super::stats::rate(t.sent))
                    .unwrap_or_default(),
            ]),
            _ => None,
        }
    }

    pub(crate) fn agent_transcript(&self, cx: &App) -> Vec<String> {
        self.agent
            .as_ref()
            .map(|panel| panel.read(cx).transcript())
            .unwrap_or_default()
    }

    pub(crate) fn agent_panel(&self) -> Option<Entity<AgentPanel>> {
        self.agent.clone()
    }

    /// The thread's title and settings, and whether the panel fills the tab.
    pub(crate) fn agent_header(&self, cx: &App) -> (String, Vec<(String, String)>, bool) {
        let (title, options) = self
            .agent
            .as_ref()
            .map(|panel| panel.read(cx).header_state())
            .unwrap_or_default();
        (title, options, self.agent_wide)
    }

    /// The detail panel under the stats bar is open.
    pub(crate) fn stats_open(&self) -> bool {
        self.stats_open
    }

    /// The visible terminal text.
    pub(crate) fn visible_text(&self) -> String {
        self.terminal.visible_text()
    }
}

fn output_len(event: &SessionEvent) -> usize {
    match event {
        SessionEvent::Output(bytes) => bytes.len(),
        _ => 0,
    }
}

impl Focusable for SessionView {
    /// Where the keyboard goes when the tab is shown: the open question,
    /// if there is one, or the terminal.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.phase {
            Phase::TrustKey { .. } => self.prompt_focus.clone(),
            Phase::Secret { input, .. } => input.read(cx).focus_handle(cx),
            Phase::Challenge { fields, .. } => match fields.first() {
                Some((_, input)) => input.read(cx).focus_handle(cx),
                None => self.focus.clone(),
            },
            _ => self.focus.clone(),
        }
    }
}

impl Render for SessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = element::hsla(self.terminal.palette().background);
        let terminal = self.render_terminal(window, cx).into_any_element();
        let ended = self
            .render_ended_bar(cx)
            .map(IntoElement::into_any_element)
            .or_else(|| {
                self.render_reconnect_bar(cx)
                    .map(IntoElement::into_any_element)
            });
        let overlay = self.render_overlay(window, cx);
        let menu = self.render_menu(cx);
        let find = self.render_find(cx);
        let files = self.files.clone().filter(|_| self.files_shown);
        let agent = self
            .agent
            .clone()
            .filter(|_| self.agent_shown && !self.files_only());
        let agent_wide = agent.is_some() && self.agent_wide;
        let files = files.filter(|_| !agent_wide);
        let stats_visible =
            self.stats_shown && self.shell.is_some() && !self.files_only() && ended.is_none();
        let toggle = cx.listener(|this, _: &gpui_kit::ClickEvent, _, cx| {
            this.stats_open = !this.stats_open;
            cx.notify();
        });
        let stats = stats_visible
            .then(|| super::stats::render(&self.stats, self.stats_open, toggle, cx))
            .flatten();
        let stats_detail = (stats.is_some() && self.stats_open).then(|| {
            let close = cx.listener(|this, _: &gpui_kit::ClickEvent, _, cx| {
                this.stats_open = false;
                cx.notify();
            });
            super::stats::render_detail(self.stats.shown(), &self.stats_history, close, cx)
        });
        // The bottom bar: the server's stats, and Ask AI.
        let bottom = (!self.files_only() && ended.is_none()).then(|| {
            let theme = cx.theme();
            // The same soft line as the stats bar beside it.
            let (border, bar_bg) = (crate::theme::colors::colors(cx).divider, theme.background);
            let shown = self.agent_shown;
            h_flex()
                .id("session-bottom-bar")
                .flex_none()
                .w_full()
                .child(div().flex_1().min_w_0().children(stats))
                .child(
                    h_flex()
                        .flex_none()
                        .h(px(24.))
                        .px_1()
                        .border_t_1()
                        .border_color(border)
                        .bg(bar_bg)
                        .child(
                            Button::new("session-ask-ai")
                                .ghost()
                                .xsmall()
                                .selected(shown)
                                .icon(Icon::new(gpui_kit::assets::IconName::Sparkles))
                                .label("Ask AI")
                                .tooltip(crate::actions::with_keys(
                                    "Ask AI about this server",
                                    "⌘⇧I",
                                    "Ctrl+Shift+I",
                                ))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_agent(&ToggleAgent, window, cx)
                                })),
                        ),
                )
        });
        v_flex()
            .size_full()
            .relative()
            .bg(background)
            .on_action(cx.listener(Self::toggle_files))
            .on_action(cx.listener(Self::toggle_agent))
            .on_action(cx.listener(Self::explain_this))
            .on_action(cx.listener(Self::fix_this))
            .on_action(cx.listener(Self::files_only_action))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(!self.files_only() && !agent_wide, |this| {
                        this.child(div().flex_1().min_w_0().h_full().flex().child(terminal))
                    })
                    // Cached: output in the terminal leaves them as drawn.
                    .children(files.map(|panel| {
                        let style = panel.read(cx).cached_style();
                        panel.cached(style)
                    }))
                    .children(agent.map(|panel| {
                        let style = panel.read(cx).cached_style();
                        panel.cached(style)
                    })),
            )
            .children(stats_detail)
            .children(bottom)
            .children(ended)
            .children(overlay)
            .children(menu)
            .children(find)
    }
}

/// Half a blink cycle, as in Terminal.app.
const BLINK: Duration = Duration::from_millis(530);

/// How long typing must pause before a new completion list shows.
const MENU_DELAY: Duration = Duration::from_millis(80);

fn terminal_settings(cx: &App) -> termon_settings::TerminalSettings {
    crate::settings::SettingsModel::global(cx)
        .read(cx)
        .settings()
        .terminal
        .clone()
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The platform's text input: typed text, dead keys and input methods. The
/// "document" is only the text being composed; committed text goes to the
/// server.
impl gpui_kit::EntityInputHandler for SessionView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let marked = self.marked.as_deref().unwrap_or("");
        let units: Vec<u16> = marked.encode_utf16().collect();
        let end = range.end.min(units.len());
        let start = range.start.min(end);
        *adjusted = Some(start..end);
        Some(String::from_utf16_lossy(&units[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<gpui_kit::UTF16Selection> {
        let end = self.marked.as_deref().map_or(0, utf16_len);
        Some(gpui_kit::UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked.as_deref().map(|text| 0..utf16_len(text))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        if text.is_empty() || !matches!(self.phase, Phase::Running) {
            cx.notify();
            return;
        }
        self.track_prompt(text, false);
        let bytes = encode_key(Key::Text(text), Mods::default(), self.terminal.app_cursor())
            .unwrap_or_else(|| text.as_bytes().to_vec());
        self.send(bytes, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        _: gpui_kit::Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<gpui_kit::Bounds<Pixels>> {
        // The candidate window goes under the composed text, at the cursor.
        let layout = self.layout?;
        let (col, row) = self.terminal.cursor_position();
        let col = f32::from(col) + range.start as f32;
        Some(gpui_kit::Bounds::new(
            layout.origin
                + gpui_kit::point(layout.cell.width * col, layout.cell.height * f32::from(row)),
            layout.cell,
        ))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        matches!(self.phase, Phase::Running) && self.input.is_some()
    }
}

/// What a completion is, when it has no description.
fn kind_name(kind: SuggestionKind) -> &'static str {
    match kind {
        SuggestionKind::History => "history",
        SuggestionKind::Command => "command",
        SuggestionKind::Subcommand => "subcommand",
        SuggestionKind::Option => "option",
        SuggestionKind::Value => "value",
        SuggestionKind::Folder => "folder",
        SuggestionKind::File => "file",
        SuggestionKind::Screen => "on screen",
    }
}

fn kind_icon(kind: SuggestionKind) -> gpui_kit::assets::IconName {
    use gpui_kit::assets::IconName as Lucide;
    match kind {
        SuggestionKind::History => Lucide::Clock,
        SuggestionKind::Command => Lucide::SquareTerminal,
        SuggestionKind::Subcommand => Lucide::CornerDownRight,
        SuggestionKind::Option => Lucide::Flag,
        SuggestionKind::Value => Lucide::Tag,
        SuggestionKind::Folder => Lucide::Folder,
        SuggestionKind::File => Lucide::File,
        SuggestionKind::Screen => Lucide::Monitor,
    }
}

/// The right-hand text: what it is, and how often and when it was used
/// here before (`nginx.service  web server · 3×`, `git push  5× · 2h ago`).
fn item_detail(item: &termon_suggest::Item, now: i64) -> String {
    let about = item
        .description
        .clone()
        .unwrap_or_else(|| kind_name(item.kind).to_owned());
    match item.used {
        Some(used) if item.kind == SuggestionKind::History && item.label.contains(' ') => {
            let when = format!("{}× · {}", used.uses, ago(now - used.last_used));
            match item.risk {
                Some(risk) => format!("{risk} · {when}"),
                None => when,
            }
        }
        Some(used) => format!("{about} · {}×", used.uses),
        None => about,
    }
}

/// Characters a menu row shows at the menu's widest (560 px of small
/// mono text, less the icon and gaps), a little under, so a row near the
/// edge still gets its preview.
const ROW_CHARS: usize = 58;

/// Whether the row for `item` is too long to show its whole detail.
fn row_cut_off(item: &termon_suggest::Item, now: i64) -> bool {
    item.label.chars().count() + item_detail(item, now).chars().count() > ROW_CHARS
}

/// `5m ago`, `3h ago`, `2d ago`.
fn ago(seconds: i64) -> String {
    match seconds.max(0) {
        s if s < 60 => "just now".into(),
        s if s < 3_600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3_600),
        s => format!("{}d ago", s / 86_400),
    }
}

/// Byte ranges of `text` covering the characters at `chars` (indices).
fn char_ranges<'a>(
    text: &'a str,
    chars: &'a [usize],
) -> impl Iterator<Item = std::ops::Range<usize>> + 'a {
    text.char_indices()
        .enumerate()
        .filter(|(i, _)| chars.contains(i))
        .map(|(_, (at, c))| at..at + c.len_utf8())
}

#[cfg(test)]
mod menu_text_tests {
    use super::*;

    #[test]
    fn matched_letters_become_byte_ranges() {
        let ranges: Vec<_> = char_ranges("cherry-pick", &[0, 1, 7]).collect();
        assert_eq!(ranges, [0..1, 1..2, 7..8]);
        // Multi-byte characters keep their whole bytes.
        let ranges: Vec<_> = char_ranges("é-ö", &[2]).collect();
        assert_eq!(ranges.first(), Some(&(3..5)));
    }

    #[test]
    fn details_say_how_often_and_when() {
        assert_eq!(ago(30), "just now");
        assert_eq!(ago(300), "5m ago");
        assert_eq!(ago(7_200), "2h ago");
        assert_eq!(ago(3 * 86_400), "3d ago");
        let engine = termon_suggest::Engine::default();
        let history = [termon_core::HistoryEntry {
            command: "systemctl restart nginx".into(),
            uses: 4,
            last_used: 1_000,
            this_host: true,
        }];
        let got = engine.complete(&termon_suggest::Request {
            input: "systemctl res",
            after: "",
            dialect: termon_suggest::Dialect::Bash,
            cwd: None,
            home: None,
            history: &history,
            screen: "",
            data: &termon_suggest::NoData,
        });
        assert_eq!(item_detail(&got.items[0], 1_000 + 7_200), "4× · 2h ago");
        let word = got.items.iter().find(|i| i.label == "restart").unwrap();
        assert_eq!(item_detail(word, 0), "Restart units · 4×");
    }

    #[test]
    fn a_risky_line_says_why_first() {
        let engine = termon_suggest::Engine::default();
        let history = [termon_core::HistoryEntry {
            command: "rm -rf build".into(),
            uses: 2,
            last_used: 0,
            this_host: true,
        }];
        let got = engine.complete(&termon_suggest::Request {
            input: "rm -",
            after: "",
            dialect: termon_suggest::Dialect::Bash,
            cwd: None,
            home: None,
            history: &history,
            screen: "",
            data: &termon_suggest::NoData,
        });
        assert_eq!(
            item_detail(&got.items[0], 60),
            "deletes recursively · 2× · 1m ago"
        );
    }

    #[test]
    fn only_cut_off_rows_get_a_preview() {
        let engine = termon_suggest::Engine::default();
        let got = engine.complete(&termon_suggest::Request {
            input: "git chec",
            after: "",
            dialect: termon_suggest::Dialect::Bash,
            cwd: None,
            home: None,
            history: &[],
            screen: "",
            data: &termon_suggest::NoData,
        });
        let item = |label: &str, description: &str| {
            let mut item = got.items[0].clone();
            item.label = label.into();
            item.description = Some(description.into());
            item
        };
        assert!(!row_cut_off(
            &item("ssh.socket", "OpenBSD Secure Shell server socket"),
            0
        ));
        assert!(row_cut_off(
            &item(
                "snapd.snap-repair.service",
                "Automatically fetch and run repair assertions"
            ),
            0
        ));
    }
}
