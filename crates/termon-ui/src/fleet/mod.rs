//! The Fleet agent page: one thread with Claude over many servers, beside a
//! grid of the hosts in scope showing what each is doing, and a column of
//! past jobs (see [`jobs`]).

mod jobs;
mod scope;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::InputState,
    popover::Popover,
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Task, Window,
    div, px,
};
use termon_agent::HostRun;
use termon_fleet::{HostGroupInfo, HostInfo, Level, Target};

use self::jobs::{JobView, JobViewEvent, JobsEvent, JobsList};
use self::scope::{Catalog, ScopeMenu};
use crate::agent::{AgentPanel, AgentPanelEvent};
use crate::hosts::HostStore;
use crate::settings::SettingsModel;
use crate::theme::colors::colors;
use crate::theme::tokens::RADIUS_SM;

/// The grid's width beside the thread.
const GRID_WIDTH: f32 = 300.;

/// How long after a thread ends its job is listed again, by when it has
/// been marked ended.
const ENDED_RELOAD: std::time::Duration = std::time::Duration::from_secs(1);

pub(crate) struct FleetPage {
    /// The scope as text; the picker writes it, the panel reads it.
    scope: Entity<InputState>,
    scope_menu: Entity<ScopeMenu>,
    menu_open: bool,
    panel: Entity<AgentPanel>,
    jobs: Entity<JobsList>,
    /// The past job on show instead of the thread and grid.
    viewing: Option<Entity<JobView>>,
    /// The thread's job, as last seen.
    thread_job: Option<termon_core::JobId>,
    _reload_later: Option<Task<()>>,
    _viewing: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

/// What a host in scope shows in the grid.
struct Card {
    id: String,
    name: String,
    level: Level,
    run: Option<HostRun>,
}

fn level_label(level: Level) -> &'static str {
    match level {
        Level::Off => "Off",
        Level::ReadOnly => "Read-only",
        Level::Ask => "Ask",
        Level::Autonomous => "Autonomous",
    }
}

/// The grid's header: the scope it shows, and whose it is.
fn scope_label(scope: &str, of_thread: bool, cx: &App) -> String {
    if scope.is_empty() {
        return "Scope: no hosts".into();
    }
    let names = catalog(cx).names(scope);
    if of_thread {
        format!("Thread scope: {names}")
    } else {
        format!("Scope: {names}")
    }
}

impl FleetPage {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The last scope chosen; none (not all) until the user picks.
        let saved = SettingsModel::global(cx)
            .read(cx)
            .settings()
            .agent
            .fleet_scope
            .clone();
        let scope = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Scope: all, tag:web, group:NAME, or host names")
                .default_value(saved)
        });
        let panel = cx.new(|cx| AgentPanel::fleet(scope.clone(), window, cx));
        let scope_menu = cx.new(|cx| ScopeMenu::new(scope.clone(), catalog, window, cx));
        let jobs = cx.new(JobsList::new);
        let subscriptions = vec![
            cx.observe(&panel, |this, panel, cx| {
                let job = panel.read(cx).job();
                if job != this.thread_job {
                    this.thread_changed(job, cx);
                }
                cx.notify();
            }),
            cx.subscribe(&panel, |this, _, event: &AgentPanelEvent, cx| {
                if let AgentPanelEvent::JobChanged = event {
                    this.reload_jobs(cx);
                }
            }),
            cx.subscribe(&jobs, |this, _, event: &JobsEvent, cx| match event {
                JobsEvent::Open(id) => this.open_job(*id, cx),
                JobsEvent::Thread => this.close_job(cx),
            }),
            cx.observe(&HostStore::global(cx), |_, _, cx| cx.notify()),
            // Levels decide who is in scope.
            cx.observe(&SettingsModel::global(cx), |_, _, cx| cx.notify()),
            cx.observe(&scope, |_, _, cx| cx.notify()),
        ];
        Self {
            scope,
            scope_menu,
            menu_open: false,
            panel,
            jobs,
            viewing: None,
            thread_job: None,
            _reload_later: None,
            _viewing: None,
            _subscriptions: subscriptions,
        }
    }

    /// The thread's job changed: listed first, and the one before (if
    /// any) listed again once it's marked ended.
    fn thread_changed(&mut self, job: Option<termon_core::JobId>, cx: &mut Context<Self>) {
        let ended = self.thread_job.is_some();
        self.thread_job = job;
        self.jobs.update(cx, |jobs, cx| jobs.set_current(job, cx));
        self.reload_jobs(cx);
        if ended {
            self._reload_later = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ENDED_RELOAD).await;
                let _ = this.update(cx, |this, cx| this.reload_jobs(cx));
            }));
        }
    }

    /// Lists the jobs again.
    pub(crate) fn reload_jobs(&mut self, cx: &mut Context<Self>) {
        self.jobs.update(cx, |jobs, cx| jobs.reload(cx));
    }

    /// Shows a past job instead of the thread and grid.
    fn open_job(&mut self, id: termon_core::JobId, cx: &mut Context<Self>) {
        let view = cx.new(|cx| JobView::new(id, cx));
        self._viewing = Some(cx.subscribe(&view, |this, _, event: &JobViewEvent, cx| {
            if let JobViewEvent::Deleted = event {
                this.reload_jobs(cx);
            }
            this.close_job(cx);
        }));
        self.viewing = Some(view);
        self.jobs
            .update(cx, |jobs, cx| jobs.set_selected(Some(id), cx));
        cx.notify();
    }

    /// Back to the thread.
    fn close_job(&mut self, cx: &mut Context<Self>) {
        self.viewing = None;
        self._viewing = None;
        self.jobs.update(cx, |jobs, cx| jobs.set_selected(None, cx));
        cx.notify();
    }

    /// The jobs the column lists, in order.
    #[cfg(test)]
    pub(crate) fn listed_jobs(&self, cx: &App) -> Vec<termon_core::JobId> {
        self.jobs.read(cx).listed()
    }

    /// The past job on show, once loaded.
    #[cfg(test)]
    pub(crate) fn viewing_job(&self, cx: &App) -> Option<termon_core::JobId> {
        self.viewing
            .as_ref()
            .and_then(|view| view.read(cx).loaded_id())
    }

    #[cfg(test)]
    pub(crate) fn host_runs(&self, cx: &App) -> Vec<(String, String, HostRun)> {
        self.panel.read(cx).host_runs().to_vec()
    }

    pub(crate) fn busy(&self, cx: &App) -> bool {
        self.panel.read(cx).is_busy()
    }

    /// Whether Stop all has anything to stop: a turn, a fleet command, or
    /// a plan still rolling out after its turn ended.
    fn can_stop(&self, cx: &App) -> bool {
        let panel = self.panel.read(cx);
        panel.is_busy()
            || panel.plan_running()
            || panel
                .host_runs()
                .iter()
                .any(|(_, _, run)| *run == HostRun::Running)
    }

    /// Stops every running fleet command and the turn.
    pub(crate) fn stop_all(&mut self, cx: &mut Context<Self>) {
        self.panel.update(cx, |panel, cx| panel.stop_all(cx));
    }

    #[cfg(test)]
    pub(crate) fn panel(&self) -> &Entity<AgentPanel> {
        &self.panel
    }

    #[cfg(test)]
    pub(crate) fn set_scope(&mut self, scope: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.scope.update(cx, |input, cx| {
            input.set_value(scope.to_owned(), window, cx)
        });
        cx.notify();
    }

    /// The plan the grid's header says is rolling out.
    #[cfg(test)]
    pub(crate) fn grid_rollout(&self, cx: &App) -> Option<SharedString> {
        self.panel.read(cx).rollout_title()
    }

    /// What the grid's header says.
    #[cfg(test)]
    pub(crate) fn grid_scope(&self, cx: &App) -> String {
        let (scope, of_thread) = self.shown_scope(cx);
        scope_label(&scope, of_thread, cx)
    }

    #[cfg(test)]
    pub(crate) fn ask(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.panel
            .update(cx, |panel, cx| panel.ask_about(text.to_owned(), window, cx));
    }

    /// The scope button and its menu. A thread's scope is fixed while it
    /// works, so the button is off then.
    fn render_scope_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = self.scope_button_label(cx);
        let menu = self.scope_menu.clone();
        let page = cx.entity().downgrade();
        Popover::new("fleet-scope-popover")
            .anchor(gpui_kit::Anchor::TopLeft)
            .open(self.menu_open)
            .track_focus(&menu.focus_handle(cx))
            .on_open_change(move |open, window, cx| {
                let _ = page.update(cx, |page, cx| page.set_menu_open(*open, window, cx));
            })
            .trigger(
                Button::new("fleet-scope-button")
                    .ghost()
                    .small()
                    .label(label)
                    .dropdown_caret(true)
                    .tooltip("Which hosts the agent works on")
                    .disabled(self.busy(cx) || self.panel.read(cx).plan_running()),
            )
            .content(move |_, _, _| menu.clone())
    }

    /// Opens or closes the scope menu; closing saves the choice.
    fn set_menu_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if open == self.menu_open {
            return;
        }
        self.menu_open = open;
        if open {
            self.scope_menu
                .update(cx, |menu, cx| menu.reset(window, cx));
        } else {
            let scope = self.scope_text(cx);
            if SettingsModel::global(cx)
                .read(cx)
                .settings()
                .agent
                .fleet_scope
                != scope
            {
                crate::settings::change(move |s| s.agent.fleet_scope = scope, window, cx);
            }
        }
        cx.notify();
    }

    /// The scope box's text, trimmed.
    pub(crate) fn scope_text(&self, cx: &App) -> String {
        self.scope.read(cx).value().trim().to_owned()
    }

    /// What the scope button says.
    pub(crate) fn scope_button_label(&self, cx: &App) -> String {
        catalog(cx).label(&self.scope_text(cx))
    }

    #[cfg(test)]
    pub(crate) fn search_scope_for_test(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.scope_menu
            .update(cx, |menu, cx| menu.search_for_test(text, window, cx));
    }

    /// The scope the grid shows: the open thread's, else the box's; and
    /// whether it's the thread's.
    fn shown_scope(&self, cx: &App) -> (String, bool) {
        if let Some(scope) = self.panel.read(cx).session_scope() {
            return (scope.to_owned(), true);
        }
        (self.scope.read(cx).value().trim().to_owned(), false)
    }

    /// The hosts the scope names, with their levels and runs; or why the
    /// scope doesn't parse. Off hosts are left out, as the session does.
    fn cards(&self, scope: &str, cx: &App) -> Result<Vec<Card>, String> {
        let target = Target::parse(scope)?;
        let settings = &SettingsModel::global(cx).read(cx).settings().agent;
        let levels = termon_core::fleet_levels(settings);
        let hosts = host_infos(cx);
        let runs = self.panel.read(cx).host_runs();
        Ok(termon_fleet::resolve(&target, &hosts, &levels)
            .into_iter()
            .map(|(host, level)| Card {
                id: host.id.clone(),
                name: host.name.clone(),
                level,
                run: runs
                    .iter()
                    .find(|(id, ..)| *id == host.id)
                    .map(|(_, _, run)| run.clone()),
            })
            .collect())
    }

    fn render_grid(&self, cx: &App) -> impl IntoElement {
        let c = colors(cx);
        let (scope, of_thread) = self.shown_scope(cx);
        let body = match self.cards(&scope, cx) {
            _ if scope.is_empty() => vec![
                div()
                    .id("fleet-scope-empty")
                    .test_support()
                    .text_xs()
                    .text_color(c.muted)
                    .child("Choose which hosts the agent works on.")
                    .into_any_element(),
            ],
            Err(why) => vec![
                div()
                    .id("fleet-scope-error")
                    .test_support()
                    .text_xs()
                    .text_color(c.danger)
                    .child(why)
                    .into_any_element(),
            ],
            Ok(cards) if cards.is_empty() => vec![
                div()
                    .id("fleet-no-hosts")
                    .test_support()
                    .text_xs()
                    .text_color(c.muted)
                    .child("No hosts in this scope.")
                    .into_any_element(),
            ],
            Ok(cards) => cards
                .into_iter()
                .map(|card| {
                    let (color, status): (Hsla, SharedString) = match &card.run {
                        None => (c.muted, "idle".into()),
                        Some(HostRun::Running) => (c.warn, "checking…".into()),
                        Some(HostRun::Done { ok: true }) => (c.success, "ok".into()),
                        Some(HostRun::Done { ok: false }) => (c.danger, "errors".into()),
                        Some(HostRun::Failed(why)) => (c.danger, why.clone().into()),
                    };
                    v_flex()
                        .id(SharedString::from(format!("fleet-host-{}", card.id)))
                        .test_support()
                        .p_2()
                        .gap_0p5()
                        .rounded(RADIUS_SM)
                        .border_1()
                        .border_color(c.border)
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_sm()
                                        .text_color(c.fg)
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .child(card.name),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(c.muted)
                                        .child(level_label(card.level)),
                                ),
                        )
                        .child(div().text_xs().text_color(color).child(status))
                        .into_any_element()
                })
                .collect(),
        };
        v_flex()
            .id("fleet-grid")
            .test_support()
            .w(px(GRID_WIDTH))
            .flex_none()
            .h_full()
            .p_3()
            .gap_2()
            .border_l_1()
            .border_color(c.divider)
            .overflow_y_scrollbar()
            .child(
                div()
                    .id("fleet-grid-scope")
                    .test_support()
                    .text_xs()
                    .text_color(c.muted)
                    .child(scope_label(&scope, of_thread, cx)),
            )
            .children(self.panel.read(cx).rollout_title().map(|title| {
                div()
                    .id("fleet-grid-rollout")
                    .test_support()
                    .text_xs()
                    .text_color(c.warn)
                    .child(format!("Rolling out: {title}"))
            }))
            .children(body)
    }
}

impl Render for FleetPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        v_flex()
            .id("fleet-page")
            .test_support()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .p_2()
                    .border_b_1()
                    .border_color(c.divider)
                    // A thread's scope is fixed while it works.
                    .child(div().min_w_0().child(self.render_scope_button(cx)))
                    .child(div().flex_1())
                    .child(
                        Button::new("fleet-report")
                            .label("Write report")
                            .disabled(!self.panel.read(cx).can_write_report())
                            .tooltip("Ask Claude for this job's report and save it with the job")
                            .on_click(cx.listener(|this, _, _, cx| {
                                // The report is written in the thread: show it.
                                this.close_job(cx);
                                this.panel.update(cx, |panel, cx| panel.write_report(cx));
                            })),
                    )
                    .child(
                        Button::new("fleet-health")
                            .label("Check all servers")
                            .disabled(!self.panel.read(cx).can_check_all(cx))
                            .tooltip(if self.panel.read(cx).plan_running() {
                                "A plan is still running"
                            } else {
                                "A read-only health check of every host in scope, ending in a \
                                 saved report"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_job(cx);
                                this.panel
                                    .update(cx, |panel, cx| panel.check_all_servers(cx));
                            })),
                    )
                    .child(
                        Button::new("fleet-stop-all")
                            .danger()
                            .label("Stop all")
                            .disabled(!self.can_stop(cx))
                            .tooltip(crate::actions::with_keys(
                                "Stop every command and the turn",
                                "⌘⇧Esc",
                                "Ctrl+Alt+Shift+Esc",
                            ))
                            .on_click(cx.listener(|this, _, _, cx| this.stop_all(cx))),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .child(self.jobs.clone())
                    .map(|this| match &self.viewing {
                        Some(view) => this.child(view.clone()),
                        None => this
                            .child(div().flex_1().min_w_0().h_full().child(self.panel.clone()))
                            .child(self.render_grid(cx)),
                    }),
            )
    }
}

/// Every saved host, as targets see it, with its group.
pub(crate) fn host_infos(cx: &App) -> Vec<HostInfo> {
    let store = HostStore::global(cx).read(cx);
    store
        .hosts()
        .iter()
        .map(|host| HostInfo {
            id: host.id.to_string(),
            name: host.name.clone(),
            tags: host.tags.clone(),
            group: host
                .group_id
                .and_then(|id| store.group(id))
                .map(|group| HostGroupInfo {
                    id: group.id.to_string(),
                    name: group.name.clone(),
                }),
        })
        .collect()
}

/// The saved hosts and groups at the current levels, for the picker.
fn catalog(cx: &App) -> Catalog {
    let settings = &SettingsModel::global(cx).read(cx).settings().agent;
    Catalog {
        hosts: host_infos(cx),
        groups: HostStore::global(cx).read(cx).groups().to_vec(),
        levels: termon_core::fleet_levels(settings),
        addresses: HostStore::global(cx)
            .read(cx)
            .hosts()
            .iter()
            .map(|host| (host.id.to_string(), host.address()))
            .collect(),
    }
}
