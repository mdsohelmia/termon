//! The main window: title bar, navigation sidebar, the active destination and
//! the status bar. The shell composes features; it holds no feature logic.

use std::collections::HashMap;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, TitleBar,
    button::{Button, ButtonVariants as _},
    h_flex,
    kbd::Kbd,
    sidebar::SidebarToggleButton,
    spinner::Spinner,
    status_bar::StatusBar,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnimationExt as _, AnyElement, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use termon_hosts::HostId;
use termon_settings::{HostLayout, ThemePreference};

use crate::actions::{
    FocusSearch, NewGroup, NewHost, OpenPalette, OpenSettings, ShowFavorites, ShowFiles, ShowFleet,
    ShowHosts, ShowKeys, ShowSnippets, StopAll, ToggleTheme, WORKSPACE_CONTEXT,
};
use crate::editor::{FileEditor, FileEditorEvent};
use crate::files::FilesPanel;
use crate::fleet::FleetPage;
use crate::hosts::{self, HostScope, HostStore, HostsPage};
use crate::keys::{self, KeysPage};
use crate::panes::{DraggedTab, TabPanes, TabPanesEvent};
use crate::sessions::{self, SessionView, WorkspaceHandle};
use crate::settings::{SettingsModel, SettingsPage, SettingsSection};
use crate::snippets::{self, Reach, RunSnippet, RunSnippetOnAllPanes, SnippetsPage};
use crate::store::LoadState;

mod palette;
mod sidebar;

use palette::{PaletteChoice, PaletteCommand};
use sidebar::Sidebar;

use crate::theme::colors::colors;
use crate::theme::components::{key_cap, status_dot, tab, tab_close};
use crate::theme::motion;
use crate::theme::tokens::{
    COMPACT_BELOW, RADIUS_CONTROL, SPACE_1, SPACE_2, SPACE_4, TEXT_LABEL, TEXT_MICRO,
};

pub(crate) fn init(cx: &mut gpui_kit::App) {
    sidebar::init(cx);
}

/// A top-level destination in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Hosts,
    Favorites,
    Keys,
    Files,
    Snippets,
    Fleet,
    Settings,
}

impl Destination {
    /// Sidebar order, top to bottom; the last (Settings) is pinned to the bottom.
    pub(crate) const ALL: [Destination; 7] = [
        Destination::Hosts,
        Destination::Favorites,
        Destination::Keys,
        Destination::Files,
        Destination::Snippets,
        Destination::Fleet,
        Destination::Settings,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Destination::Hosts => "Hosts",
            Destination::Favorites => "Favorites",
            Destination::Keys => "Keys",
            Destination::Files => "SFTP",
            Destination::Snippets => "Snippets",
            Destination::Fleet => "Fleet agent",
            Destination::Settings => "Settings",
        }
    }

    pub(crate) fn icon(self) -> Icon {
        match self {
            Destination::Hosts => Icon::new(gpui_kit::assets::IconName::Server),
            Destination::Favorites => Icon::new(IconName::Star),
            Destination::Keys => Icon::new(gpui_kit::assets::IconName::KeyRound),
            Destination::Files => Icon::new(gpui_kit::assets::IconName::FolderOpen),
            Destination::Snippets => Icon::new(gpui_kit::assets::IconName::SquareTerminal),
            Destination::Fleet => Icon::new(gpui_kit::assets::IconName::Sparkles),
            Destination::Settings => Icon::new(IconName::Settings),
        }
    }

    /// The action that opens this destination, for showing its key binding.
    pub(crate) fn action(self) -> Box<dyn gpui_kit::Action> {
        match self {
            Destination::Hosts => Box::new(ShowHosts),
            Destination::Favorites => Box::new(ShowFavorites),
            Destination::Keys => Box::new(ShowKeys),
            Destination::Files => Box::new(ShowFiles),
            Destination::Snippets => Box::new(ShowSnippets),
            Destination::Fleet => Box::new(ShowFleet),
            Destination::Settings => Box::new(OpenSettings),
        }
    }
}

/// A tab after the library: terminal panes (SSH sessions), or a file from
/// a server being edited.
#[derive(Clone)]
enum Tab {
    Terminal(Entity<TabPanes>),
    Editor(Entity<FileEditor>),
}

impl Tab {
    fn focus_handle(&self, cx: &gpui_kit::App) -> FocusHandle {
        match self {
            Tab::Terminal(panes) => panes.read(cx).focus_handle(cx),
            Tab::Editor(editor) => editor.read(cx).focus_handle(cx),
        }
    }

    fn entity_id(&self) -> gpui_kit::EntityId {
        match self {
            Tab::Terminal(panes) => panes.entity_id(),
            Tab::Editor(editor) => editor.entity_id(),
        }
    }
}

/// `tab`, fading in over its first moments on screen. The wrapper fades, not
/// the tab, so the tab itself never reads as hidden.
fn fading_in(id: (&'static str, usize), tab: impl IntoElement) -> impl IntoElement {
    div().flex_none().child(tab).with_animation(
        id,
        motion::ease_out_over(motion::APPEAR),
        |wrapper, t| wrapper.opacity(t),
    )
}

/// A session tab's connection, as its status dot shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabStatus {
    /// Connecting, reconnecting or waiting on a prompt: amber, pulsing.
    Connecting,
    Connected,
    /// Restored at launch, not connected until asked.
    NotConnected,
    /// The connection closed or failed.
    Dropped,
}

impl TabStatus {
    fn of(busy: bool, connected: bool, idle: bool) -> Self {
        match (busy, connected, idle) {
            (true, _, _) => TabStatus::Connecting,
            (_, true, _) => TabStatus::Connected,
            (_, _, true) => TabStatus::NotConnected,
            _ => TabStatus::Dropped,
        }
    }

    fn label(self) -> &'static str {
        match self {
            TabStatus::Connecting => "Connecting",
            TabStatus::Connected => "Connected",
            TabStatus::NotConnected => "Not connected",
            TabStatus::Dropped => "Disconnected",
        }
    }

    /// The 6px dot of tab `i`.
    fn dot(self, i: usize, cx: &gpui_kit::App) -> AnyElement {
        let c = colors(cx);
        let color = match self {
            TabStatus::Connecting => c.warn,
            TabStatus::Connected => c.success,
            TabStatus::NotConnected => c.meta,
            TabStatus::Dropped => c.danger,
        };
        let dot = status_dot(color)
            .id(("tab-status", i))
            .aria_label(self.label())
            .test_support();
        if self == TabStatus::Connecting {
            dot.with_animation(("tab-status-pulse", i), motion::pulse(0.35), |dot, t| {
                dot.opacity(t)
            })
            .into_any_element()
        } else {
            dot.into_any_element()
        }
    }
}

/// How long layout changes settle before they're saved.
const LAYOUT_SAVE_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// The root view of the main window.
pub struct Workspace {
    destination: Destination,
    sidebar: Entity<Sidebar>,
    /// The saved choice: icons only. Applies to wide windows.
    sidebar_collapsed: bool,
    /// Narrow windows are compact; the toggle can expand one for now (not
    /// saved; cleared when the window widens).
    sidebar_expanded_while_narrow: bool,
    /// What the sidebar shows this frame.
    sidebar_compact: bool,
    focus_handle: FocusHandle,
    hosts: Entity<HostsPage>,
    favorites: Entity<HostsPage>,
    keys: Entity<KeysPage>,
    files: Entity<crate::files::FilesPage>,
    snippets: Entity<SnippetsPage>,
    fleet: Entity<FleetPage>,
    settings: Entity<SettingsPage>,
    /// Open sessions and editors, in tab order.
    tabs: Vec<Tab>,
    /// `0` is the library tab; `n` is `tabs[n - 1]`.
    active_tab: usize,
    /// The layout as last saved, to skip saving what didn't change.
    saved_layout: Option<String>,
    /// Set once the saved layout was restored: saving before would wipe it.
    restored: bool,
    _save_layout: Option<gpui_kit::Task<()>>,
    /// Each tab's subscription, by tab entity; closing the tab drops it.
    tab_subscriptions: HashMap<gpui_kit::EntityId, Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hosts_page = cx.new(|cx| HostsPage::new(HostScope::All, window, cx));
        let favorites = cx.new(|cx| HostsPage::new(HostScope::Favorites, window, cx));
        let keys = cx.new(|cx| KeysPage::new(window, cx));
        let files = cx.new(|cx| crate::files::FilesPage::new(window, cx));
        let snippets = cx.new(|cx| SnippetsPage::new(window, cx));
        let fleet = cx.new(|cx| FleetPage::new(window, cx));
        let settings = cx.new(|cx| SettingsPage::new(window, cx));

        let subscriptions = vec![
            cx.observe_window_appearance(window, |_, window, cx| {
                SettingsModel::sync_system_appearance(window, cx);
            }),
            cx.observe(&HostStore::global(cx), |_, _, cx| cx.notify()),
            cx.observe(&crate::sync::SyncModel::global(cx), |_, _, cx| cx.notify()),
        ];

        // The first frame already resolved the theme without a window; use the
        // window's own appearance now that it exists.
        SettingsModel::sync_system_appearance(window, cx);

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let handle = WorkspaceHandle(cx.entity().downgrade());
        cx.set_global(handle);
        let workspace = cx.entity().downgrade();
        let sidebar = cx.new(|cx| Sidebar::new(workspace, cx));
        let sidebar_collapsed = SettingsModel::global(cx)
            .read(cx)
            .settings()
            .layout
            .sidebar_collapsed;

        Self {
            destination: Destination::Hosts,
            sidebar,
            sidebar_collapsed,
            sidebar_expanded_while_narrow: false,
            sidebar_compact: sidebar_collapsed,
            focus_handle,
            hosts: hosts_page,
            favorites,
            keys,
            files,
            snippets,
            fleet,
            settings,
            tabs: Vec::new(),
            active_tab: 0,
            saved_layout: None,
            restored: false,
            _save_layout: None,
            tab_subscriptions: HashMap::new(),
            _subscriptions: subscriptions,
        }
        .restoring(window, cx)
    }

    /// Brings back the saved tabs and splits, not connected.
    fn restoring(self, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let load = crate::core(cx).layouts().load();
        cx.spawn_in(window, async move |this, cx| {
            let layout = load.await.unwrap_or_else(|error| {
                tracing::warn!(%error, "couldn't load the saved layout");
                termon_core::Layout::default()
            });
            let _ = this.update_in(cx, |this, window, cx| this.restore(layout, window, cx));
        })
        .detach();
        self
    }

    pub(crate) fn restore(
        &mut self,
        layout: termon_core::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.saved_layout = Some(layout.to_json());
        let before = self.tabs.len();
        let mut restored = Vec::new();
        for node in layout.tabs {
            let panes = cx.new(|cx| TabPanes::restore(node, window, cx));
            self.watch_panes(&panes, window, cx);
            restored.push(Tab::Terminal(panes));
        }
        // Tabs opened meanwhile stay after the restored ones.
        let count = restored.len();
        self.tabs.splice(0..0, restored);
        self.restored = true;
        if before == 0 && layout.active > 0 && layout.active <= count {
            self.select_tab(layout.active, window, cx);
        } else if self.active_tab > 0 {
            self.active_tab += count;
        }
        self.save_layout(cx);
        cx.notify();
    }

    /// What's saved: terminal tabs only (editors need a live connection).
    fn layout(&self, cx: &gpui_kit::App) -> termon_core::Layout {
        let mut tabs = Vec::new();
        let mut active = 0;
        for (i, tab) in self.tabs.iter().enumerate() {
            if let Tab::Terminal(panes) = tab
                && let Some(node) = panes.read(cx).to_layout(cx)
            {
                tabs.push(node);
                if self.active_tab == i + 1 {
                    active = tabs.len();
                }
            }
        }
        termon_core::Layout { tabs, active }
    }

    /// Saves the layout shortly, once changes settle.
    fn save_layout(&mut self, cx: &mut Context<Self>) {
        if !self.restored {
            return;
        }
        let json = self.layout(cx).to_json();
        if self.saved_layout.as_deref() == Some(json.as_str()) {
            return;
        }
        self._save_layout = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LAYOUT_SAVE_DELAY).await;
            let Ok(save) = this.update(cx, |this, cx| {
                let layout = this.layout(cx);
                this.saved_layout = Some(layout.to_json());
                crate::core(cx).layouts().save(&layout)
            }) else {
                return;
            };
            if let Err(error) = save.await {
                tracing::warn!(%error, "couldn't save the layout");
            }
        }));
    }

    fn watch_panes(
        &mut self,
        panes: &Entity<TabPanes>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subscription = cx.subscribe_in(panes, window, |this, panes, event, window, cx| {
            match event {
                TabPanesEvent::Empty => this.close_tab(panes.entity_id(), window, cx),
                TabPanesEvent::Changed => {}
                TabPanesEvent::Adopt { tab, target, edge } => {
                    let (tab, target, edge) = (*tab, *target, *edge);
                    this.merge_tab(tab, panes.clone(), target, edge, window, cx);
                }
            }
            this.save_layout(cx);
            cx.notify();
        });
        self.tab_subscriptions
            .insert(panes.entity_id(), subscription);
    }

    /// Moves every pane of tab `from` into `into`, beside pane `target`.
    fn merge_tab(
        &mut self,
        from: gpui_kit::EntityId,
        into: Entity<TabPanes>,
        target: gpui_kit::EntityId,
        edge: crate::panes::Edge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from == into.entity_id() {
            return;
        }
        let Some(Tab::Terminal(source)) = self.tabs.iter().find(|t| t.entity_id() == from).cloned()
        else {
            return;
        };
        into.update(cx, |into, cx| into.adopt(&source, target, edge, window, cx));
        self.close_tab(from, window, cx);
        if let Some(at) = self
            .tabs
            .iter()
            .position(|t| t.entity_id() == into.entity_id())
        {
            self.select_tab(at + 1, window, cx);
        }
    }

    /// Moves tab `id` to where tab `before` is (dragging in the title bar).
    fn move_tab(
        &mut self,
        id: gpui_kit::EntityId,
        before: gpui_kit::EntityId,
        cx: &mut Context<Self>,
    ) {
        let (Some(from), Some(to)) = (
            self.tabs.iter().position(|t| t.entity_id() == id),
            self.tabs.iter().position(|t| t.entity_id() == before),
        ) else {
            return;
        };
        if from == to {
            return;
        }
        let active = self.active().map(Tab::entity_id);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if let Some(active) = active {
            self.active_tab = self
                .tabs
                .iter()
                .position(|t| t.entity_id() == active)
                .map_or(0, |i| i + 1);
        }
        self.save_layout(cx);
        cx.notify();
    }

    fn active(&self) -> Option<&Tab> {
        self.active_tab
            .checked_sub(1)
            .and_then(|i| self.tabs.get(i))
    }

    /// The focused pane of the active tab, if a terminal tab is active.
    pub(crate) fn active_session(&self, cx: &gpui_kit::App) -> Option<Entity<SessionView>> {
        match self.active() {
            Some(Tab::Terminal(panes)) => Some(panes.read(cx).active().clone()),
            _ => None,
        }
    }

    /// The active terminal tab's panes.
    pub(crate) fn active_panes(&self) -> Option<Entity<TabPanes>> {
        match self.active() {
            Some(Tab::Terminal(panes)) => Some(panes.clone()),
            _ => None,
        }
    }

    /// The editor in the active tab, if an editor tab is active.
    #[cfg(test)]
    pub(crate) fn active_editor(&self) -> Option<&Entity<FileEditor>> {
        match self.active() {
            Some(Tab::Editor(editor)) => Some(editor),
            _ => None,
        }
    }

    /// Every pane of every terminal tab, in order; indexes into this are
    /// "session indexes".
    pub(crate) fn sessions(&self, cx: &gpui_kit::App) -> Vec<Entity<SessionView>> {
        self.tabs
            .iter()
            .filter_map(|tab| match tab {
                Tab::Terminal(panes) => Some(panes.read(cx).panes()),
                Tab::Editor(_) => None,
            })
            .flatten()
            .collect()
    }

    /// Shows the tab holding pane `view` and focuses the pane.
    pub(crate) fn reveal_pane(
        &mut self,
        view: &Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = self.tabs.iter().enumerate().find_map(|(i, tab)| match tab {
            Tab::Terminal(panes) if panes.read(cx).panes().contains(view) => {
                Some((i, panes.clone()))
            }
            _ => None,
        });
        if let Some((i, panes)) = found {
            self.select_tab(i + 1, window, cx);
            panes.update(cx, |panes, cx| panes.focus_pane(view, window, cx));
        }
    }

    /// Opens `path` from the server of `source`'s session in an editor tab,
    /// or shows the tab already editing it.
    pub(crate) fn open_editor(
        &mut self,
        source: gpui_kit::WeakEntity<FilesPanel>,
        host: gpui_kit::SharedString,
        path: termon_core::RemotePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = self.tabs.iter().position(|tab| match tab {
            Tab::Editor(editor) => {
                let editor = editor.read(cx);
                editor.same_source(&source) && *editor.path() == path
            }
            Tab::Terminal(_) => false,
        });
        if let Some(position) = existing {
            self.select_tab(position + 1, window, cx);
            return;
        }
        let editor = cx.new(|cx| FileEditor::new(source.clone(), host, path, window, cx));
        let subscription = cx.subscribe_in(
            &editor,
            window,
            move |this, editor, event, window, cx| match event {
                FileEditorEvent::Close => {
                    this.close_tab(editor.entity_id(), window, cx);
                }
                // The Files panel it came from shows the new size and date.
                FileEditorEvent::Saved(dir) => {
                    if let Some(panel) = source.upgrade() {
                        panel.update(cx, |panel, cx| panel.saved_in(dir, cx));
                    }
                }
            },
        );
        self.tab_subscriptions
            .insert(editor.entity_id(), subscription);
        self.tabs.push(Tab::Editor(editor));
        self.select_tab(self.tabs.len(), window, cx);
    }

    /// Opens a new tab connected to `host` and shows it.
    pub(crate) fn open_session(
        &mut self,
        host: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = cx.new(|cx| SessionView::new(host, window, cx));
        let panes = cx.new(|cx| TabPanes::new(session, window, cx));
        self.watch_panes(&panes, window, cx);
        self.tabs.push(Tab::Terminal(panes));
        self.select_tab(self.tabs.len(), window, cx);
        self.save_layout(cx);
    }

    /// A new tab for `host` that shows its files across the whole tab; the
    /// terminal is a click away.
    pub(crate) fn open_files_tab(
        &mut self,
        host: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_session(host, window, cx);
        if let Some(session) = self.active_session(cx) {
            session.update(cx, |view, cx| view.show_files_only(window, cx));
        }
    }

    /// Switches to session tab `index` (0-based) showing only its files.
    pub(crate) fn show_files_in_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions(cx).get(index).cloned() else {
            return;
        };
        self.reveal_pane(&session, window, cx);
        session.update(cx, |view, cx| view.show_files_only(window, cx));
    }

    /// Shows the Files panel for `host`: in its connected tab if there is
    /// one, otherwise in a new tab that connects.
    pub(crate) fn open_files(&mut self, host: HostId, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self.sessions(cx).into_iter().find(|session| {
            let view = session.read(cx);
            view.host_id() == host && view.is_connected()
        });
        match existing {
            Some(view) => self.reveal_pane(&view, window, cx),
            None => self.open_session(host, window, cx),
        }
        let Some(session) = self.active_session(cx) else {
            return;
        };
        session.update(cx, |view, cx| view.show_files(window, cx));
    }

    /// Subscriptions held, so tests can see closed tabs release theirs.
    #[cfg(test)]
    pub(crate) fn subscription_count(&self) -> usize {
        self._subscriptions.len() + self.tab_subscriptions.len()
    }

    /// Closes the tab showing entity `id` (a session or an editor).
    fn close_tab(&mut self, id: gpui_kit::EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|t| t.entity_id() == id) else {
            return;
        };
        // Dropping a session view drops its connection.
        self.tabs.remove(index);
        self.tab_subscriptions.remove(&id);
        self.save_layout(cx);
        let tab = index + 1;
        let next = if self.active_tab > tab || (self.active_tab == tab && tab > self.tabs.len()) {
            self.active_tab - 1
        } else {
            self.active_tab
        };
        self.active_tab = usize::MAX;
        self.select_tab(next, window, cx);
    }

    fn select_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = tab.min(self.tabs.len());
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        match self.active().cloned() {
            Some(tab) => {
                if let Tab::Terminal(panes) = &tab {
                    for pane in panes.read(cx).panes() {
                        pane.update(cx, |view, cx| view.clear_bell(cx));
                    }
                }
                let focus = tab.focus_handle(cx);
                window.focus(&focus, cx);
            }
            None => window.focus(&self.focus_handle, cx),
        }
        cx.notify();
    }

    fn cycle_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len() as isize + 1;
        let next = (self.active_tab as isize + step).rem_euclid(count) as usize;
        self.select_tab(next, window, cx);
    }

    pub fn destination(&self) -> Destination {
        self.destination
    }

    #[cfg(test)]
    pub(crate) fn sidebar(&self) -> &Entity<Sidebar> {
        &self.sidebar
    }

    /// Whether the sidebar shows icons only this frame.
    pub(crate) fn sidebar_compact(&self) -> bool {
        self.sidebar_compact
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.viewport_size().width < COMPACT_BELOW {
            self.sidebar_expanded_while_narrow = !self.sidebar_expanded_while_narrow;
        } else {
            let collapsed = !self.sidebar_collapsed;
            self.sidebar_collapsed = collapsed;
            let task = SettingsModel::global(cx).update(cx, |model, cx| {
                model.update(|s| s.layout.sidebar_collapsed = collapsed, window, cx)
            });
            cx.spawn(async move |_, _| {
                if let Err(error) = task.await {
                    tracing::error!(%error, "saving the sidebar state failed");
                }
            })
            .detach();
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn fleet_page(&self) -> &Entity<FleetPage> {
        &self.fleet
    }

    #[cfg(test)]
    pub(crate) fn settings_page(&self) -> Entity<SettingsPage> {
        self.settings.clone()
    }

    /// Opens Settings on one of its pages.
    pub(crate) fn open_settings(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Destination::Settings, window, cx);
        self.settings.update(cx, |page, cx| page.show(section, cx));
    }

    pub(crate) fn navigate(
        &mut self,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_tab != 0 {
            self.select_tab(0, window, cx);
        }
        if self.destination != destination {
            self.destination = destination;
            // Keep keyboard commands working after the previous page's focus disappears.
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
        // The SFTP page is a picker: type to find a host, Enter to open it.
        if destination == Destination::Files {
            self.files
                .update(cx, |page, cx| page.focus_search(window, cx));
        }
    }

    fn render_title_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_dark = cx.theme().mode.is_dark();
        let (title, icon) = (self.destination.label(), self.destination.icon());
        let palette_hint = Kbd::binding_for_action(&OpenPalette, Some(WORKSPACE_CONTEXT), window)
            .map(|kbd| kbd.appearance(false));
        TitleBar::new().child(
            h_flex()
                // Fill what the traffic-light padding leaves; `w_full` would overflow by it.
                .flex_1()
                .min_w_0()
                .pr_2()
                .gap_2()
                .child(
                    SidebarToggleButton::new()
                        .collapsed(self.sidebar_compact)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)),
                        ),
                )
                // Tabs: the library first, then one per SSH session.
                .child({
                    let mut tabs = h_flex()
                        .id("session-tabs")
                        .test_support()
                        .min_w_0()
                        .gap_1()
                        .overflow_x_scroll()
                        .child(
                            tab("tab-library", self.active_tab == 0, cx)
                                .test_support()
                                .child(icon.size_4())
                                .child(title)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.select_tab(0, window, cx)
                                })),
                        );
                    for (i, tab_item) in self.tabs.iter().enumerate() {
                        let (panes, session) = match tab_item {
                            Tab::Terminal(panes) => {
                                (panes.clone(), panes.read(cx).active().clone())
                            }
                            Tab::Editor(editor) => {
                                tabs = tabs.child(self.render_editor_tab(i, editor, cx));
                                continue;
                            }
                        };
                        let count = panes.read(cx).panes().len();
                        let busy = panes.read(cx).panes().iter().any(|p| p.read(cx).is_busy());
                        let rang = panes.read(cx).panes().iter().any(|p| p.read(cx).rang());
                        let view = session.read(cx);
                        let prefix: AnyElement = if view.files_only() {
                            Icon::new(gpui_kit::assets::IconName::FolderOpen)
                                .small()
                                .into_any_element()
                        } else {
                            crate::os::os_icon(view.os(), cx).into_any_element()
                        };
                        // The program's title (OSC 0/2) as the tooltip; a dot
                        // when the bell rang in the background.
                        let tooltip = view.title().unwrap_or_else(|| view.name());
                        let muted = colors(cx).muted;
                        let index = i + 1;
                        let active = self.active_tab == index;
                        let status = TabStatus::of(busy, view.is_connected(), view.is_idle());
                        let connection = status.dot(i, cx);
                        let dragged = DraggedTab {
                            id: panes.entity_id(),
                            panes: true,
                            label: view.name(),
                        };
                        let fade_in = ("tab-fade-in", panes.entity_id().as_u64() as usize);
                        tabs = tabs.child(fading_in(
                            fade_in,
                            tab(("tab-session", i), active, cx)
                                .test_support()
                                .pr_1()
                                .child(prefix)
                                .child(connection)
                                .child(view.name())
                                .when(count > 1, |this| {
                                    this.child(
                                        div()
                                            .id(("tab-panes", i))
                                            .test_support()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(format!("{count}")),
                                    )
                                })
                                // Tabs drag, not the window under them.
                                .on_mouse_down(gpui_kit::MouseButton::Left, |_, window, _| {
                                    window.prevent_default()
                                })
                                .on_drag(dragged, |dragged, _, _, cx| {
                                    let label = dragged.label.clone();
                                    cx.new(|_| crate::files::DragChip(label))
                                })
                                .drag_over::<DraggedTab>(|style, _, _, cx| {
                                    style.bg(colors(cx).veil)
                                })
                                .on_drop(cx.listener({
                                    let before = panes.entity_id();
                                    move |this, dragged: &DraggedTab, _, cx| {
                                        this.move_tab(dragged.id, before, cx)
                                    }
                                }))
                                .when(rang, |this| {
                                    this.child(status_dot(muted).id(("tab-bell", i)).test_support())
                                })
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tooltip.clone()).build(window, cx)
                                })
                                .child(tab_close(
                                    active,
                                    Button::new(("close-tab", i))
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::new(gpui_kit::assets::IconName::X))
                                        .tooltip(if count > 1 {
                                            "Close all panes"
                                        } else {
                                            "Close session"
                                        })
                                        .on_click(cx.listener({
                                            let id = panes.entity_id();
                                            move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.close_tab(id, window, cx);
                                            }
                                        })),
                                ))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.select_tab(index, window, cx)
                                }))
                                .into_any_element(),
                        ));
                    }
                    tabs
                })
                .child(
                    Button::new("new-tab")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Plus)
                        .tooltip("Open a host or run a command…")
                        .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx))),
                )
                .child(div().flex_1())
                .child(self.render_palette_button(palette_hint, cx))
                .child(
                    Button::new("toggle-theme")
                        .ghost()
                        .small()
                        .icon(if is_dark {
                            IconName::Sun
                        } else {
                            IconName::Moon
                        })
                        .tooltip(if is_dark {
                            "Use light theme"
                        } else {
                            "Use dark theme"
                        })
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_theme(window, cx))),
                ),
        )
    }

    fn render_editor_tab(
        &self,
        i: usize,
        editor: &Entity<FileEditor>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = editor.read(cx);
        let tooltip: gpui_kit::SharedString = format!("{} on {}", view.path(), view.host()).into();
        let dirty = view.is_dirty();
        let fg = colors(cx).fg;
        let index = i + 1;
        let close = editor.downgrade();
        let dragged = DraggedTab {
            id: editor.entity_id(),
            panes: false,
            label: view.name(),
        };
        let before = editor.entity_id();
        let active = self.active_tab == index;
        let fade_in = ("tab-fade-in", editor.entity_id().as_u64() as usize);
        let tab = tab(("tab-editor", i), active, cx)
            .test_support()
            .pr_1()
            // Tabs drag, not the window under them.
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .on_drag(dragged, |dragged, _, _, cx| {
                let label = dragged.label.clone();
                cx.new(|_| crate::files::DragChip(label))
            })
            .drag_over::<DraggedTab>(|style, _, _, cx| style.bg(colors(cx).veil))
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                this.move_tab(dragged.id, before, cx)
            }))
            .child(Icon::new(gpui_kit::assets::IconName::FileText).small())
            .child(view.name())
            .when(dirty, |this| {
                this.child(status_dot(fg).id(("tab-edited", i)).test_support())
            })
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .child(tab_close(
                active,
                Button::new(("close-editor", i))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(gpui_kit::assets::IconName::X))
                    .tooltip("Close file")
                    .on_click(cx.listener(move |_, _, window, cx| {
                        cx.stop_propagation();
                        let _ = close.update(cx, |editor, cx| editor.request_close(window, cx));
                    })),
            ))
            .on_click(cx.listener(move |this, _, window, cx| this.select_tab(index, window, cx)));
        fading_in(fade_in, tab)
    }

    /// The command palette's button, dressed as a compact search field: a
    /// veil-filled pill (no border) with the search icon, a placeholder and
    /// the shortcut.
    fn render_palette_button(&self, hint: Option<Kbd>, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        // A button underneath, so it stays a keyboard stop.
        Button::new("open-palette")
            .ghost()
            .small()
            .icon(Icon::new(IconName::Search).xsmall())
            .label("Search or run…")
            .tooltip("Command palette")
            .h(px(26.))
            .pl(SPACE_2)
            .pr(SPACE_1)
            .gap(SPACE_2)
            .rounded(RADIUS_CONTROL)
            .bg(c.veil)
            .text_size(TEXT_LABEL)
            .text_color(c.muted)
            .when_some(hint, |this, hint| {
                this.child(div().pl(SPACE_4).child(key_cap(hint, cx)))
            })
            .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx)))
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let preference = if cx.theme().mode.is_dark() {
            ThemePreference::Light
        } else {
            ThemePreference::Dark
        };
        let model = SettingsModel::global(cx);
        let task = model.update(cx, |model, cx| {
            model.update(|s| s.appearance.theme = preference, window, cx)
        });
        cx.spawn(async move |_, _| {
            if let Err(error) = task.await {
                tracing::error!(%error, "saving theme preference failed");
            }
        })
        .detach();
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.active_session(cx);
        palette::open(cx.entity().downgrade(), session, window, cx);
    }

    /// Runs a command chosen in the palette.
    pub(crate) fn run(
        &mut self,
        choice: PaletteChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match choice {
            PaletteChoice::Command(command) => match command {
                PaletteCommand::NewHost => self.new_host(window, cx),
                PaletteCommand::NewGroup => hosts::open_group_dialog(window, cx),
                PaletteCommand::Go(destination) => self.navigate(destination, window, cx),
                PaletteCommand::NewSnippet => {
                    let host = self.active_session(cx).map(|s| s.read(cx).host_id());
                    snippets::open_snippet_sheet(None, host, window, cx);
                }
                PaletteCommand::RunSnippet => window.defer(cx, |window, cx| {
                    snippets::open_picker(Reach::Focused, window, cx)
                }),
                PaletteCommand::CopyKeyToServer => window.defer(cx, copy_key_to_server),
                PaletteCommand::ImportKey => keys::open_import_sheet(window, cx),
                PaletteCommand::ImportOpenSsh => hosts::open_openssh_import(window, cx),
                PaletteCommand::GenerateKey => keys::open_generate_dialog(window, cx),
                PaletteCommand::ToggleTheme => self.toggle_theme(window, cx),
                PaletteCommand::ShowCards => {
                    self.navigate(Destination::Hosts, window, cx);
                    HostsPage::set_layout(HostLayout::Grid, window, cx);
                }
                PaletteCommand::ShowList => {
                    self.navigate(Destination::Hosts, window, cx);
                    HostsPage::set_layout(HostLayout::List, window, cx);
                }
            },
            PaletteChoice::AddHost(target) => {
                self.navigate(Destination::Hosts, window, cx);
                let group = self.hosts.read(cx).open_group();
                hosts::open_host_sheet_with(
                    hosts::HostFormMode::Create(group),
                    Some(target),
                    window,
                    cx,
                );
            }
            PaletteChoice::Host(id) => self.open_session(id, window, cx),
            PaletteChoice::Snippet(id) => window.defer(cx, move |window, cx| {
                snippets::run(id, Reach::Focused, window, cx)
            }),
        }
    }

    fn new_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // From inside a group, a new host starts in that group.
        let group = match self.destination {
            Destination::Hosts => self.hosts.read(cx).open_group(),
            _ => None,
        };
        hosts::open_host_sheet(hosts::HostFormMode::Create(group), window, cx);
    }

    fn render_content(&self) -> AnyElement {
        match self.active() {
            Some(Tab::Terminal(panes)) => return panes.clone().into_any_element(),
            Some(Tab::Editor(editor)) => return editor.clone().into_any_element(),
            None => {}
        }
        match self.destination {
            Destination::Hosts => self.hosts.clone().into_any_element(),
            Destination::Favorites => self.favorites.clone().into_any_element(),
            Destination::Keys => self.keys.clone().into_any_element(),
            Destination::Files => self.files.clone().into_any_element(),
            Destination::Snippets => self.snippets.clone().into_any_element(),
            Destination::Fleet => self.fleet.clone().into_any_element(),
            Destination::Settings => self.settings.clone().into_any_element(),
        }
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = HostStore::global(cx);
        let store = store.read(cx);
        let left: AnyElement = match store.state() {
            LoadState::Loading => h_flex()
                .gap_1()
                .child(Spinner::new().xsmall())
                .child("Loading…")
                .into_any_element(),
            LoadState::Failed(_) => div()
                .text_color(cx.theme().danger)
                .child("Couldn’t load hosts")
                .into_any_element(),
            // The count belongs to the host list; elsewhere it's noise.
            LoadState::Ready
                if self.active_tab == 0
                    && matches!(
                        self.destination(),
                        Destination::Hosts | Destination::Favorites
                    ) =>
            {
                let count = store.hosts().len();
                format!("{count} {}", if count == 1 { "host" } else { "hosts" }).into_any_element()
            }
            LoadState::Ready => div().into_any_element(),
        };
        let c = colors(cx);
        StatusBar::new()
            .text_size(TEXT_MICRO)
            .text_color(c.muted)
            .left(left)
            .right({
                let (badge, label, tip) = crate::sync::badge(cx);
                let icon = match badge {
                    crate::sync::Badge::Local => gpui_kit::assets::IconName::HardDrive,
                    _ => gpui_kit::assets::IconName::Cloud,
                };
                h_flex()
                    .id("storage-status")
                    .test_support()
                    .gap_1()
                    .when(badge == crate::sync::Badge::Attention, |this| {
                        this.text_color(c.warn)
                    })
                    .cursor_pointer()
                    .hover(|this| this.text_color(c.fg))
                    .child(Icon::new(icon).xsmall())
                    .child(label)
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings(SettingsSection::Sync, window, cx)
                    }))
            })
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = window.viewport_size().width < COMPACT_BELOW;
        if !narrow {
            self.sidebar_expanded_while_narrow = false;
        }
        self.sidebar_compact = if narrow {
            !self.sidebar_expanded_while_narrow
        } else {
            self.sidebar_collapsed
        };
        let c = colors(cx);
        v_flex()
            .id("workspace")
            .key_context(WORKSPACE_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(c.bg)
            .text_color(c.fg)
            .on_action(cx.listener(|this, _: &NewHost, window, cx| this.new_host(window, cx)))
            .on_action(
                cx.listener(|this, _: &OpenPalette, window, cx| this.open_palette(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleTheme, window, cx| this.toggle_theme(window, cx)),
            )
            .on_action(
                cx.listener(|_, _: &NewGroup, window, cx| hosts::open_group_dialog(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowHosts, window, cx| {
                this.navigate(Destination::Hosts, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowFavorites, window, cx| {
                this.navigate(Destination::Favorites, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.navigate(Destination::Settings, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::actions::OpenAgentSettings, window, cx| {
                    this.open_settings(SettingsSection::Agent, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ShowKeys, window, cx| {
                this.navigate(Destination::Keys, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
                this.navigate(Destination::Files, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowSnippets, window, cx| {
                this.navigate(Destination::Snippets, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowFleet, window, cx| {
                this.navigate(Destination::Fleet, window, cx)
            }))
            .on_action(cx.listener(|this, _: &StopAll, _, cx| {
                this.fleet.update(cx, |page, cx| page.stop_all(cx))
            }))
            // Deferred: the picker reads the workspace, which is being updated here.
            .on_action(cx.listener(|_, _: &RunSnippet, window, cx| {
                window.defer(cx, |window, cx| {
                    snippets::open_picker(Reach::Focused, window, cx)
                })
            }))
            .on_action(
                cx.listener(|_, _: &crate::actions::CopyKeyToServer, window, cx| {
                    window.defer(cx, copy_key_to_server)
                }),
            )
            .on_action(cx.listener(|_, _: &RunSnippetOnAllPanes, window, cx| {
                window.defer(cx, |window, cx| {
                    snippets::open_picker(Reach::AllPanes, window, cx)
                })
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                let search = match this.destination {
                    Destination::Keys => Some(this.keys.read(cx).search_input().clone()),
                    Destination::Snippets => Some(this.snippets.read(cx).search_input().clone()),
                    _ => None,
                };
                if let Some(search) = search {
                    search.update(cx, |state, cx| state.focus(window, cx));
                    return;
                }
                if !matches!(
                    this.destination,
                    Destination::Hosts | Destination::Favorites
                ) {
                    this.navigate(Destination::Hosts, window, cx);
                }
                let page = match this.destination {
                    Destination::Favorites => this.favorites.clone(),
                    _ => this.hosts.clone(),
                };
                page.update(cx, |page, cx| page.focus_search(window, cx));
            }))
            .on_action(cx.listener(|this, _: &sessions::CloseTab, window, cx| {
                match this.active().cloned() {
                    // One pane at a time; the tab goes with the last.
                    Some(Tab::Terminal(panes)) => panes.update(cx, |panes, cx| {
                        let id = panes.active().entity_id();
                        panes.close_pane(id, window, cx)
                    }),
                    Some(Tab::Editor(editor)) => {
                        editor.update(cx, |editor, cx| editor.request_close(window, cx))
                    }
                    None => {}
                }
            }))
            .on_action(
                cx.listener(|this, _: &sessions::NextTab, window, cx| {
                    this.cycle_tab(1, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &sessions::PreviousTab, window, cx| {
                this.cycle_tab(-1, window, cx)
            }))
            .child(self.render_title_bar(window, cx))
            .child(
                h_flex()
                    .items_stretch()
                    .flex_1()
                    .min_h_0()
                    .when(self.active_tab == 0, |this| {
                        this.child(self.sidebar.clone())
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.render_content()),
                    ),
            )
            .child(self.render_status_bar(cx))
    }
}

/// Opens the key picker for the focused pane's server. Run deferred: it
/// reads the workspace.
fn copy_key_to_server(window: &mut Window, cx: &mut gpui_kit::App) {
    use gpui_kit::component::WindowExt as _;
    let pane = cx
        .try_global::<crate::sessions::WorkspaceHandle>()
        .and_then(|handle| handle.0.upgrade())
        .and_then(|workspace| workspace.read(cx).active_session(cx));
    match pane {
        Some(pane) => keys::open_authorize_picker(pane, window, cx),
        None => window.push_notification(
            gpui_kit::component::notification::Notification::warning(
                "Open a terminal on the server first, then copy a key to it.",
            ),
            cx,
        ),
    }
}
