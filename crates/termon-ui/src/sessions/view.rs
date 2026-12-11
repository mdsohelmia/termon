use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    notification::Notification,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::component::{Disableable as _, menu::ContextMenuExt as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollEvent,
    SharedString, Size, Styled as _, Subscription, Task, Window, div, prelude::FluentBuilder as _,
    px,
};
use std::time::{Duration, Instant};

use termon_core::{
    ChallengeField, HistoryEntry, PtySize, Secret, SecretRequest, ServerKey, SessionEvent,
    SessionFailure, SessionGroup, SessionHandle, SessionInput, ShellId, SshError, Stage, oneshot,
};
use termon_hosts::{HostId, HostOs};
use termon_suggest::{Kind as SuggestionKind, Suggestion};
use termon_terminal::{
    Effect, GridSize, Key, Mods, MouseButton as TermButton, MouseEvent as TermMouse, SelectionKind,
    Terminal, encode_key, encode_mouse, encode_paste,
};

use super::{
    Clear, Copy, DecreaseFontSize, Find, IncreaseFontSize, Paste, ResetFontSize, SelectAll,
    ShowFilesOnly, TERMINAL_CONTEXT, TerminalBackTab, TerminalTab, ToggleFiles, element,
};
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

pub(crate) enum SessionViewEvent {
    /// The user asked to close this tab.
    Close,
    /// A restored pane was asked to connect.
    Started,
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

/// Where the command starts on the prompt line: the cursor's position when
/// the user first pressed a key at this prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PromptAnchor {
    col: u16,
    row: u16,
}

/// The completion menu under the prompt.
struct Menu {
    /// The input the items were computed for.
    input: String,
    items: Vec<Suggestion>,
    selected: usize,
    /// The user moved the highlight, so Enter takes the item.
    chosen: bool,
    /// Where the current word starts, for placing the menu.
    col: u16,
    row: u16,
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
    /// Commands run before, from every host, for suggestions.
    history: Vec<HistoryEntry>,
    prompt: Option<PromptAnchor>,
    /// Enter was pressed at this prompt; the command is read from the screen
    /// once the shell has echoed all of it (at the line break that follows).
    pending_command: Option<PromptAnchor>,
    /// A command was submitted (or interrupted): the next prompt's position
    /// comes from the shell drawing it, not from keys typed ahead meanwhile.
    awaiting_prompt: bool,
    /// A line break arrived since then.
    prompt_break_seen: bool,
    menu: Option<Menu>,
    /// The input the user dismissed the menu at (Esc); it stays closed until
    /// the input changes.
    dismissed: Option<String>,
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
    /// Focus as of the last frame, for focus reports (mode 1004).
    was_focused: bool,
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
            focus: cx.focus_handle(),
            prompt_focus: cx.focus_handle(),
            layout: None,
            selecting: false,
            scroll_remainder: 0.,
            history: Vec::new(),
            prompt: None,
            pending_command: None,
            awaiting_prompt: false,
            prompt_break_seen: false,
            menu: None,
            dismissed: None,
            marked: None,
            scrollback,
            blink_on: true,
            last_typed: Instant::now(),
            title: None,
            bell: false,
            was_focused: false,
            mouse_held: None,
            last_mouse_cell: None,
            find: None,
            find_missed: false,
            files: None,
            files_shown: false,
            files_only: false,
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
        view
    }

    /// What the status bar shows: CPU, disk and traffic figures as text.
    #[cfg(test)]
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

    fn files_offline(&self, cx: &mut Context<Self>) {
        if let Some(panel) = &self.files {
            panel.update(cx, |panel, cx| panel.disconnected(cx));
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
        let panel = match &self.files {
            Some(panel) => panel.clone(),
            None => {
                let input = self.shell.and(self.input.clone());
                let panel = cx.new(|cx| FilesPanel::new(input, cx));
                self._subscriptions.push(cx.subscribe_in(
                    &panel,
                    window,
                    |this, panel, event: &FilesPanelEvent, window, cx| match event {
                        FilesPanelEvent::Close => this.hide_files(window, cx),
                        FilesPanelEvent::ShowTerminal => this.show_terminal(window, cx),
                        FilesPanelEvent::Expand => this.show_files_only(window, cx),
                        FilesPanelEvent::Edit(path) => this.edit_file(panel, path, window, cx),
                    },
                ));
                self.files = Some(panel.clone());
                panel
            }
        };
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
                let _ = this.update(cx, |this, _| this.history = history);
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

    /// The detail panel under the stats bar is open.
    #[cfg(test)]
    pub(crate) fn stats_open(&self) -> bool {
        self.stats_open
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

    /// The visible terminal text, for tests.
    #[cfg(test)]
    pub(crate) fn visible_text(&self) -> String {
        self.terminal.visible_text()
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
                    this.refresh_menu(cx);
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
                self.phase = Phase::TrustKey {
                    key,
                    reply: Some(reply),
                };
                // Enter cancels; trusting takes a deliberate Tab first.
                window.focus(&self.prompt_focus, cx);
            }
            SessionEvent::Secret { request, reply } => {
                let input = self.secret_input(true, window, cx);
                input.update(cx, |state, cx| state.focus(window, cx));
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
                let fields: Vec<_> = fields
                    .into_iter()
                    .map(|field| {
                        let input = self.secret_input(!field.echo, window, cx);
                        (field, input)
                    })
                    .collect();
                if let Some((_, first)) = fields.first() {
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
                } else if let (true, Some(panel)) = (self.files_only, &self.files) {
                    window.focus(&panel.focus_handle(cx), cx);
                } else {
                    // Only the first time: a tab reconnecting in the
                    // background mustn't take focus from the one in use.
                    window.focus(&self.focus, cx);
                }
                self.connected_once = true;
                self.prompt = None;
                self.pending_command = None;
                self.awaiting_prompt = false;
                self.menu = None;
                self.shell = Some(shell);
                self.phase = Phase::Running;
                self._countdown = None;
                if let (Some(panel), Some(input)) = (&self.files, &self.input) {
                    let input = input.clone();
                    panel.update(cx, |panel, cx| panel.connected(input, cx));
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
                HostStore::global(cx).update(cx, |store, cx| store.refresh(cx));
            }
            SessionEvent::Output(bytes) => {
                let mut rest = &bytes[..];
                if let Some(anchor) = self.pending_command
                    && let Some(newline) = rest.iter().position(|&b| b == b'\n')
                {
                    // Up to the line break the cursor is still on the
                    // command's line, with the echo complete.
                    self.feed(&rest[..newline]);
                    self.pending_command = None;
                    if let Some(command) = self.command_on(anchor) {
                        self.remember(command, cx);
                    }
                    rest = &rest[newline..];
                }
                if self.awaiting_prompt && rest.contains(&b'\n') {
                    self.prompt_break_seen = true;
                }
                self.feed(rest);
                if self.awaiting_prompt && self.prompt_break_seen && self.terminal.at_prompt() {
                    // The shell has drawn its next prompt: input starts here.
                    let (col, row) = self.terminal.cursor_position();
                    self.prompt = Some(PromptAnchor { col, row });
                    self.awaiting_prompt = false;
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

    /// Runs output through the terminal, answering its queries.
    fn feed(&mut self, bytes: &[u8]) {
        for effect in self.terminal.advance(bytes) {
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
                Effect::Bell => self.bell = !self.was_focused,
            }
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

    pub(super) fn focus_handle_ref(&self) -> &FocusHandle {
        &self.focus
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
        let plain = !m.control && !m.alt && !m.shift && !m.function;
        if plain && self.menu_key(&keystroke.key, cx) {
            cx.stop_propagation();
            return;
        }
        self.track_prompt(&keystroke.key, m.control, cx);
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
    /// records the command when Enter runs it.
    fn track_prompt(&mut self, key: &str, ctrl: bool, _: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Running) || !self.terminal.at_prompt() {
            self.prompt = None;
            return;
        }
        if self.prompt.is_none() && !self.awaiting_prompt {
            let (col, row) = self.terminal.cursor_position();
            self.prompt = Some(PromptAnchor { col, row });
        }
        match (key, ctrl) {
            ("enter", false) => {
                if self.prompt.is_some() {
                    self.pending_command = self.prompt;
                }
                self.await_next_prompt();
            }
            ("c" | "d", true) => self.await_next_prompt(),
            _ => {}
        }
    }

    fn await_next_prompt(&mut self) {
        self.prompt = None;
        self.menu = None;
        self.dismissed = None;
        self.awaiting_prompt = true;
        self.prompt_break_seen = false;
    }

    /// The whole command on the prompt line at `anchor`, if it's still where
    /// the cursor is and fits on one line.
    fn command_on(&self, anchor: PromptAnchor) -> Option<String> {
        let (_, row) = self.terminal.cursor_position();
        if row != anchor.row {
            return None;
        }
        let line = self
            .terminal
            .row_text(anchor.row, anchor.col, self.terminal.size().cols);
        let command = termon_suggest::command_at_prompt(&line);
        (!command.is_empty()).then(|| command.to_owned())
    }

    /// What's typed between the prompt and the cursor, when the cursor is at
    /// the end of it.
    fn prompt_input(&self) -> Option<String> {
        let anchor = self.prompt?;
        if !self.terminal.at_prompt() || self.terminal.display_offset() != 0 {
            return None;
        }
        let (col, row) = self.terminal.cursor_position();
        if row != anchor.row || col < anchor.col {
            return None;
        }
        let after = self.terminal.row_text(row, col, col.saturating_add(1));
        if !after.trim().is_empty() {
            return None;
        }
        Some(self.terminal.row_text(row, anchor.col, col))
    }

    fn remember(&mut self, command: String, cx: &mut Context<Self>) {
        if !self.suggestions_enabled(cx) || !termon_suggest::should_record(&command) {
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        match self
            .history
            .iter_mut()
            .find(|e| e.this_host && e.command == command)
        {
            Some(entry) => {
                entry.uses = entry.uses.saturating_add(1);
                entry.last_used = now;
            }
            None => self.history.push(HistoryEntry {
                command: command.clone(),
                uses: 1,
                last_used: now,
                this_host: true,
            }),
        }
        let task = crate::core(cx).history().record(self.host, &command);
        cx.background_spawn(async move {
            if let Err(error) = task.await {
                tracing::warn!(%error, "couldn't save the command to history");
            }
        })
        .detach();
    }

    /// Recomputes the menu for what's on the prompt line now.
    fn refresh_menu(&mut self, cx: &App) {
        if !matches!(self.phase, Phase::Running) || !self.suggestions_enabled(cx) {
            self.menu = None;
            return;
        }
        if !self.terminal.at_prompt() {
            // A command is running: its prompt is gone.
            self.prompt = None;
        }
        let Some(input) = self.prompt_input() else {
            self.menu = None;
            return;
        };
        if self.dismissed.as_deref() == Some(input.as_str()) {
            self.menu = None;
            return;
        }
        self.dismissed = None;
        if self.menu.as_ref().is_some_and(|menu| menu.input == input) {
            return;
        }
        let screen = self.terminal.visible_text();
        let items = termon_suggest::suggest(&input, &self.history, &screen);
        if items.is_empty() {
            self.menu = None;
            return;
        }
        let anchor = self.prompt.unwrap_or(PromptAnchor { col: 0, row: 0 });
        let word_start = input
            .rfind(char::is_whitespace)
            .map_or(0, |i| input[..=i].chars().count());
        let col = if items[0].kind == SuggestionKind::History {
            anchor.col
        } else {
            anchor.col + word_start as u16
        };
        self.menu = Some(Menu {
            input,
            items,
            selected: 0,
            chosen: false,
            col,
            row: anchor.row,
        });
    }

    /// Handles a key aimed at the open menu. `false` lets it go to the shell.
    fn menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(menu) = &mut self.menu else {
            return false;
        };
        let count = menu.items.len();
        match key {
            "tab" | "right" => {
                let selected = menu.selected;
                self.accept(selected, false, cx);
            }
            "enter" if menu.chosen => {
                let selected = menu.selected;
                self.accept(selected, true, cx);
            }
            "down" => {
                menu.selected = (menu.selected + 1) % count;
                menu.chosen = true;
            }
            "up" => {
                menu.selected = (menu.selected + count - 1) % count;
                menu.chosen = true;
            }
            "escape" => {
                self.dismissed = Some(menu.input.clone());
                self.menu = None;
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Types the rest of item `index`, and runs the line if `run`.
    fn accept(&mut self, index: usize, run: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else {
            return;
        };
        let Some(item) = menu.items.get(index) else {
            return;
        };
        let mut bytes = item.insert.clone().into_bytes();
        if run {
            // Read back from the screen like a typed command.
            self.pending_command = self.prompt;
            self.await_next_prompt();
            bytes.push(b'\r');
        }
        self.send(bytes, cx);
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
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
        let typed = menu.input.len();
        let mono = theme.mono_font_family.clone();
        let items = menu.items.iter().enumerate().map(|(i, item)| {
            let selected = i == menu.selected;
            // History lines show what was typed dimmed; words show whole.
            let (head, tail) = match item.kind {
                SuggestionKind::History => (
                    item.label[..typed.min(item.label.len())].to_owned(),
                    item.insert.clone(),
                ),
                _ => (
                    item.label[..item.label.len() - item.insert.len()].to_owned(),
                    item.insert.clone(),
                ),
            };
            let kind = match item.kind {
                SuggestionKind::History => "history",
                SuggestionKind::Command => "command",
                SuggestionKind::Screen => "on screen",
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
                        this.accept(i, false, cx);
                    }),
                )
                .child(
                    h_flex()
                        .min_w_0()
                        .overflow_hidden()
                        .child(div().text_color(theme.muted_foreground).child(head))
                        .child(div().child(tail)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(kind),
                )
        });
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
            .child(
                div()
                    .px_2()
                    .pt_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Tab to complete · ↑↓ to choose · Esc to close"),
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

    fn tab(&mut self, _: &TerminalTab, _: &mut Window, cx: &mut Context<Self>) {
        if !self.menu_key("tab", cx) {
            self.track_prompt("tab", false, cx);
            self.send(b"\t".to_vec(), cx);
        }
    }

    fn back_tab(&mut self, _: &TerminalBackTab, _: &mut Window, cx: &mut Context<Self>) {
        self.track_prompt("tab", false, cx);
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

    fn open_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        let input = match &self.find {
            Some(input) => input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
                self._subscriptions.push(cx.subscribe_in(
                    &input,
                    window,
                    |this, input, event: &InputEvent, _, cx| match event {
                        // Typing searches again from the newest output.
                        InputEvent::Change => {
                            let query = input.read(cx).value().to_string();
                            this.find_step(&query, true, cx);
                        }
                        InputEvent::PressEnter { shift, .. } => {
                            let query = input.read(cx).value().to_string();
                            this.find_step(&query, !shift, cx);
                        }
                        _ => {}
                    },
                ));
                self.find = Some(input.clone());
                input
            }
        };
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    /// Enter: the next older match; Shift+Enter: the next newer one.
    fn find_step(&mut self, query: &str, older: bool, cx: &mut Context<Self>) {
        let found = self.terminal.find(query, older);
        self.find_missed = !query.is_empty() && !found;
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.find_missed = false;
        self.terminal.end_find();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let input = self.find.as_ref()?;
        let c = crate::theme::colors::colors(cx);
        let query_empty = input.read(cx).value().is_empty();
        let step =
            |id: &'static str, icon: gpui_kit::assets::IconName, older: bool, tip: &'static str| {
                let input = input.clone();
                Button::new(id)
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(icon))
                    .tooltip(tip)
                    .disabled(query_empty)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let query = input.read(cx).value().to_string();
                        this.find_step(&query, older, cx);
                    }))
            };
        Some(
            crate::theme::components::menu_surface(cx)
                .id("find-bar")
                .test_support()
                .absolute()
                .top(px(8.))
                .right(px(16.))
                .flex()
                .items_center()
                .gap_1()
                .p_1()
                .w(px(340.))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.close_find(window, cx);
                    }
                }))
                .child(
                    div().flex_1().min_w_0().child(
                        crate::theme::components::text_input(input, cx)
                            .small()
                            .prefix(
                                Icon::new(gpui_kit::assets::IconName::Search).text_color(c.muted),
                            ),
                    ),
                )
                .when(self.find_missed, |this| {
                    this.child(
                        div()
                            .id("find-missed")
                            .test_support()
                            .flex_none()
                            .text_size(crate::theme::tokens::TEXT_MICRO)
                            .text_color(c.muted)
                            .child("No matches"),
                    )
                })
                .child(step(
                    "find-older",
                    gpui_kit::assets::IconName::ChevronUp,
                    true,
                    "Older match (Enter)",
                ))
                .child(step(
                    "find-newer",
                    gpui_kit::assets::IconName::ChevronDown,
                    false,
                    "Newer match (Shift+Enter)",
                ))
                .child(
                    Button::new("find-close")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(gpui_kit::assets::IconName::X))
                        .tooltip("Close (Esc)")
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                )
                .into_any_element(),
        )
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

    fn render_terminal(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        if focused != self.was_focused {
            self.was_focused = focused;
            if let Some(report) = self.terminal.focus_report(focused) {
                self.write_raw(report.to_vec());
            }
            if focused {
                self.bell = false;
            }
        }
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
                move |menu, _, _| {
                    menu.action_context(focus.clone())
                        .menu_with_disabled("Copy", Box::new(Copy), !has_selection)
                        .menu("Paste", Box::new(Paste))
                        .separator()
                        .menu("Select All", Box::new(SelectAll))
                        .menu("Find…", Box::new(Find))
                        .menu(files, Box::new(ToggleFiles))
                        .menu("Files Only", Box::new(ShowFilesOnly))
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

    fn card(&self, cx: &App) -> gpui_kit::Div {
        let theme = cx.theme();
        v_flex()
            .w(px(440.))
            .max_w_full()
            .gap_4()
            .p_6()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .shadow_lg()
            .child(
                h_flex()
                    .gap_3()
                    .child(crate::os::host_tile(self.os, false, true, cx))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(div().font_medium().child(self.name.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .child(self.target_label()),
                            ),
                    ),
            )
    }

    fn target_label(&self) -> String {
        let (host, port) = &self.address;
        if *port == 22 {
            host.clone()
        } else {
            format!("{host}:{port}")
        }
    }

    fn render_overlay(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();
        let card = match &self.phase {
            Phase::Idle | Phase::Running | Phase::Reconnecting { .. } | Phase::Closed { .. } => {
                return None;
            }
            Phase::Connecting(stage) => self
                .card(cx)
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .text_color(muted)
                        .child(Spinner::new().small())
                        .child(stage_label(*stage)),
                )
                .child(
                    h_flex().justify_end().child(
                        Button::new("session-cancel")
                            .outline()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
                ),
            Phase::TrustKey { key, .. } => {
                // `SHA256:abc…` shows its algorithm on the label line, so the
                // digest itself fits on one line.
                let hash = key.fingerprint.split_once(':');
                self.card(cx)
                    .child(
                        v_flex()
                            .gap_2()
                            .child(div().font_medium().child("Is this the right server?"))
                            .child(div().text_sm().text_color(muted).child(
                                "This is the first connection to this address, so its identity \
                             can’t be checked automatically. Compare the fingerprint with the \
                             one your server administrator gave you.",
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .p_3()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .child(div().text_xs().text_color(muted).child(match &hash {
                                Some((alg, _)) => format!("{} · {alg}", key.algorithm),
                                None => key.algorithm.clone(),
                            }))
                            .child(
                                div()
                                    .id("session-fingerprint")
                                    .test_support()
                                    .text_sm()
                                    .font_family(mono)
                                    .child(match &hash {
                                        Some((_, digest)) => digest.to_string(),
                                        None => key.fingerprint.clone(),
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("session-reject")
                                    .outline()
                                    .small()
                                    .label("Cancel")
                                    .track_focus(&self.prompt_focus)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.answer_host_key(false, window, cx)
                                    })),
                            )
                            .child(
                                Button::new("session-trust")
                                    .primary()
                                    .small()
                                    .label("Trust and connect")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.answer_host_key(true, window, cx)
                                    })),
                            ),
                    )
            }
            Phase::Secret { request, input, .. } => {
                let (title, label) = match request {
                    SecretRequest::Password { user, retry, .. } => {
                        if *retry {
                            (
                                "Wrong password. Try again.".to_owned(),
                                format!("Password for {user}"),
                            )
                        } else {
                            (format!("Sign in as {user}"), "Password".to_owned())
                        }
                    }
                    SecretRequest::Passphrase { key_name, retry } => (
                        if *retry {
                            "Wrong passphrase. Try again."
                        } else {
                            "Key passphrase"
                        }
                        .to_owned(),
                        format!("Passphrase for “{key_name}”"),
                    ),
                };
                self.card(cx)
                    .child(div().font_medium().child(title))
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_sm().text_color(muted).child(label))
                            .child(Input::new(input).id("session-secret").mask_toggle()),
                    )
                    .child(self.prompt_buttons(cx))
            }
            Phase::Challenge {
                name,
                instructions,
                fields,
                ..
            } => {
                let mut card = self
                    .card(cx)
                    .child(div().font_medium().child(if name.is_empty() {
                        "The server asks:".to_owned()
                    } else {
                        name.clone()
                    }));
                if !instructions.is_empty() {
                    card = card.child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(instructions.clone()),
                    );
                }
                for (i, (field, input)) in fields.iter().enumerate() {
                    card = card.child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(muted)
                                    .child(field.label.trim().to_owned()),
                            )
                            .child(Input::new(input).id(("session-challenge", i))),
                    );
                }
                card.child(self.prompt_buttons(cx))
            }
            Phase::Failed(failure) => self.render_failure(failure, window, cx),
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.background.opacity(0.72))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        if matches!(this.phase, Phase::TrustKey { .. }) {
                            this.answer_host_key(false, window, cx);
                        } else {
                            this.cancel_prompt(cx);
                        }
                    }
                }))
                .child(card)
                .into_any_element(),
        )
    }

    fn prompt_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .justify_end()
            .gap_2()
            .child(
                Button::new("session-prompt-cancel")
                    .outline()
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_prompt(cx))),
            )
            .child(
                Button::new("session-prompt-submit")
                    .primary()
                    .small()
                    .label("Continue")
                    .on_click(cx.listener(|this, _, window, cx| this.submit_prompt(window, cx))),
            )
    }

    fn render_failure(
        &self,
        failure: &SessionFailure,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let theme = cx.theme();
        let (muted, danger, mono) = (
            theme.muted_foreground,
            theme.danger,
            theme.mono_font_family.clone(),
        );
        let mismatch = matches!(
            failure,
            SessionFailure::Ssh(SshError::HostKeyMismatch { .. })
        );
        let title = match failure {
            SessionFailure::Ssh(SshError::HostKeyMismatch { .. }) => "The host key has changed",
            SessionFailure::Ssh(SshError::HostKeyRejected) => "Host key not trusted",
            SessionFailure::Ssh(SshError::AuthFailed { .. }) => "Couldn’t sign in",
            SessionFailure::Ssh(SshError::Cancelled) => "Connection cancelled",
            _ => "Couldn’t connect",
        };
        let mut card = self.card(cx).child(
            h_flex()
                .gap_2()
                .text_color(if mismatch { danger } else { theme.foreground })
                .child(Icon::new(gpui_kit::assets::IconName::TriangleAlert).small())
                .child(div().font_medium().child(title)),
        );
        if let SessionFailure::Ssh(SshError::HostKeyMismatch { expected, actual }) = failure {
            card = card
                .child(div().text_sm().text_color(muted).child(
                    "The server presented a different key than the one you trusted. This \
                     happens when a server is reinstalled, but it can also mean someone is \
                     intercepting the connection. Termon won’t connect until the saved key \
                     is removed.",
                ))
                .child(
                    v_flex()
                        .gap_1()
                        .text_xs()
                        .font_family(mono)
                        .child(div().text_color(muted).child(format!("Saved  {expected}")))
                        .child(
                            div()
                                .id("session-new-fingerprint")
                                .child(format!("Now    {actual}")),
                        ),
                );
        } else {
            card = card.child(
                div()
                    .id("session-error")
                    .test_support()
                    .text_sm()
                    .text_color(muted)
                    .child(failure.to_string()),
            );
        }
        let can_retry = failure.can_retry();
        card.child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("session-close")
                        .outline()
                        .small()
                        .label("Close")
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                )
                .when(mismatch, |this| {
                    this.child(
                        Button::new("session-forget-key")
                            .danger()
                            .small()
                            .label("Remove saved key…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.forget_host_key(window, cx)),
                            ),
                    )
                })
                .when(
                    can_retry
                        || matches!(
                            failure,
                            SessionFailure::Ssh(SshError::Cancelled | SshError::HostKeyRejected)
                        ),
                    |this| {
                        this.child(
                            Button::new("session-retry")
                                .primary()
                                .small()
                                .label("Try again")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.reconnect(window, cx)),
                                ),
                        )
                    },
                ),
        )
    }

    fn render_reconnect_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let Phase::Reconnecting {
            reason,
            attempt,
            retry_at,
            stage,
        } = &self.phase
        else {
            return None;
        };
        let theme = cx.theme();
        let lost = if reason.is_empty() {
            "Connection lost".to_owned()
        } else {
            format!("Connection lost: {reason}")
        };
        let status = match (retry_at, stage) {
            (Some(at), _) => {
                let secs = at
                    .saturating_duration_since(Instant::now())
                    .as_secs_f32()
                    .ceil();
                format!("{lost}. Retrying in {secs:.0}s (attempt {})", attempt + 1)
            }
            (None, Some(stage)) => format!("Reconnecting. {}", stage_label(*stage)),
            (None, None) => format!("{lost}. Reconnecting…"),
        };
        Some(
            h_flex()
                .id("session-reconnecting")
                .test_support()
                .flex_none()
                .justify_between()
                .gap_3()
                .px_3()
                .py_1p5()
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(
                    h_flex()
                        .gap_2()
                        .min_w_0()
                        .child(Spinner::new().small())
                        .child(div().truncate().child(status)),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .when(retry_at.is_some(), |this| {
                            this.child(
                                Button::new("session-reconnect-now")
                                    .small()
                                    .primary()
                                    .label("Reconnect now")
                                    .on_click(cx.listener(|this, _, _, cx| this.reconnect_now(cx))),
                            )
                        })
                        .child(
                            Button::new("session-reconnect-close")
                                .small()
                                .ghost()
                                .label("Close")
                                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                        ),
                ),
        )
    }

    fn render_ended_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (text, action) = match self.phase {
            Phase::Idle => ("Not connected".to_owned(), "Connect"),
            Phase::Closed {
                exit_status: Some(0) | None,
            } => ("Session ended".to_owned(), "Reconnect"),
            Phase::Closed {
                exit_status: Some(code),
            } => (format!("Session ended (exit status {code})"), "Reconnect"),
            _ => return None,
        };
        let theme = cx.theme();
        Some(
            h_flex()
                .id("session-ended")
                .flex_none()
                .justify_between()
                .px_3()
                .py_1p5()
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new(if self.is_idle() {
                                "session-connect"
                            } else {
                                "session-reconnect"
                            })
                            .small()
                            .primary()
                            .label(action)
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    if this.is_idle() {
                                        this.start(window, cx)
                                    } else {
                                        this.reconnect(window, cx)
                                    }
                                },
                            )),
                        )
                        .child(
                            Button::new("session-close-tab")
                                .small()
                                .ghost()
                                .label("Close")
                                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                        ),
                ),
        )
    }
}

fn output_len(event: &SessionEvent) -> usize {
    match event {
        SessionEvent::Output(bytes) => bytes.len(),
        _ => 0,
    }
}

fn stage_label(stage: Stage) -> &'static str {
    match stage {
        Stage::Resolving => "Looking up the address…",
        Stage::Connecting => "Connecting…",
        Stage::Handshake => "Securing the connection…",
        Stage::Authenticating => "Signing in…",
        Stage::OpeningShell => "Starting the shell…",
    }
}

impl Focusable for SessionView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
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
        v_flex()
            .size_full()
            .relative()
            .bg(background)
            .on_action(cx.listener(Self::toggle_files))
            .on_action(cx.listener(Self::files_only_action))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(!self.files_only(), |this| {
                        this.child(div().flex_1().min_w_0().h_full().flex().child(terminal))
                    })
                    .children(files),
            )
            .children(stats_detail)
            .children(stats)
            .children(ended)
            .children(overlay)
            .children(menu)
            .children(find)
    }
}

/// Half a blink cycle, as in Terminal.app.
const BLINK: Duration = Duration::from_millis(530);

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
        self.track_prompt(text, false, cx);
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
