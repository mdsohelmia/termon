//! The navigation sidebar: Hosts, Favorites, Keys, SFTP and Snippets at the top, Settings
//! pinned at the bottom (where data lives is in the status bar). Compact mode is a
//! rail of icons, with labels as tooltips. The right edge drags the width.
//!
//! Motion: hover fills ease in and out, and toggling compact mode eases the
//! width (the title bar above eases with it).

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{kbd::Kbd, tooltip::Tooltip};
use gpui_kit::{
    AnimationExt as _, App, AppContext as _, BoxShadow, Context, DragMoveEvent, FocusHandle,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div, point,
    prelude::FluentBuilder as _, px,
};

use super::{Destination, Workspace};
use crate::actions::WORKSPACE_CONTEXT;
use crate::hosts::HostStore;
use crate::keys::KeyStore;
use crate::snippets::SnippetStore;
use crate::store::LoadState;
use crate::theme::colors::colors;
use crate::theme::components::{divider, shadow_focus};
use crate::theme::motion;
use crate::theme::tokens::*;

/// Key context of the sidebar, for moving between rows.
const SIDEBAR_CONTEXT: &str = "Sidebar";

gpui_kit::actions!(
    sidebar,
    [
        /// Focus the next sidebar row.
        NextRow,
        /// Focus the previous sidebar row.
        PreviousRow,
        /// Open the focused row's destination.
        OpenRow,
    ]
);

pub(crate) fn init(cx: &mut App) {
    let context = Some(SIDEBAR_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("down", NextRow, context),
        KeyBinding::new("up", PreviousRow, context),
        KeyBinding::new("enter", OpenRow, context),
        KeyBinding::new("space", OpenRow, context),
    ]);
}

/// Element id of a destination's row.
fn row_id(destination: Destination) -> &'static str {
    match destination {
        Destination::Hosts => "nav-hosts",
        Destination::Favorites => "nav-favorites",
        Destination::Keys => "nav-keys",
        Destination::Files => "nav-sftp",
        Destination::Snippets => "nav-snippets",
        Destination::Fleet => "nav-fleet",
        Destination::Settings => "nav-settings",
    }
}

/// What dragging the sidebar's edge carries; it draws nothing.
#[derive(Clone)]
pub(crate) struct SidebarEdge;

impl Render for SidebarEdge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub(crate) struct Sidebar {
    workspace: WeakEntity<Workspace>,
    rows: [FocusHandle; Destination::ALL.len()],
    /// The row under the mouse: its fill eases in and its shortcut shows.
    hovered: Option<usize>,
    /// The row the mouse last left, whose fill eases out.
    unhovered: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl Sidebar {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&HostStore::global(cx), |_, _, cx| cx.notify()),
            cx.observe(&KeyStore::global(cx), |_, _, cx| cx.notify()),
            cx.observe(&SnippetStore::global(cx), |_, _, cx| cx.notify()),
        ];
        Self {
            workspace,
            rows: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            hovered: None,
            unhovered: None,
            _subscriptions: subscriptions,
        }
    }

    fn open(&mut self, destination: Destination, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.navigate(destination, window, cx)
            })
            .ok();
    }

    fn hover_row(&mut self, index: usize, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if let Some(previous) = self.hovered.filter(|row| *row != index) {
                self.unhovered = Some(previous);
            }
            self.hovered = Some(index);
        } else if self.hovered == Some(index) {
            self.hovered = None;
            self.unhovered = Some(index);
        } else {
            return;
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn row_focus(&self, index: usize) -> FocusHandle {
        self.rows[index].clone()
    }

    fn focused_row(&self, window: &Window) -> Option<usize> {
        self.rows.iter().position(|row| row.is_focused(window))
    }

    fn step(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.rows.len() as isize;
        let next = match self.focused_row(window) {
            Some(i) => (i as isize + step).rem_euclid(count) as usize,
            None => 0,
        };
        window.focus(&self.rows[next], cx);
        cx.notify();
    }

    /// How many hosts, favourites, keys or snippets a row leads to, once
    /// they've loaded.
    fn count(destination: Destination, cx: &App) -> Option<usize> {
        let ready = |state: &LoadState| *state == LoadState::Ready;
        match destination {
            Destination::Hosts | Destination::Favorites => {
                let hosts = HostStore::global(cx);
                let hosts = hosts.read(cx);
                let favorites = destination == Destination::Favorites;
                ready(hosts.state()).then(|| {
                    hosts
                        .hosts()
                        .iter()
                        .filter(|h| !favorites || h.favorite)
                        .count()
                })
            }
            Destination::Keys => {
                let keys = KeyStore::global(cx).read(cx);
                ready(keys.state()).then(|| keys.keys().len())
            }
            Destination::Snippets => {
                let snippets = SnippetStore::global(cx).read(cx);
                ready(snippets.state()).then(|| snippets.snippets().len())
            }
            Destination::Files | Destination::Fleet | Destination::Settings => None,
        }
    }

    fn row(
        &self,
        index: usize,
        active: bool,
        compact: bool,
        count: Option<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = colors(cx);
        let destination = Destination::ALL[index];
        let id = row_id(destination);
        let label = destination.label();
        let hovered = self.hovered == Some(index);
        let fading = !hovered && self.unhovered == Some(index);
        // On hover the shortcut takes the count's place (⌘1 on macOS, Ctrl+1
        // elsewhere, as Kbd prints it).
        let shortcut = (hovered && !compact)
            .then(|| {
                Kbd::binding_for_action(
                    destination.action().as_ref(),
                    Some(WORKSPACE_CONTEXT),
                    window,
                )
            })
            .flatten();
        div()
            .id(id)
            .aria_label(label)
            .test_support()
            .track_focus(&self.rows[index])
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .cursor_pointer()
            .map(|this| {
                if compact {
                    this.size(SIDEBAR_COMPACT_ROW)
                        .justify_center()
                        .rounded(SIDEBAR_RAIL_RADIUS)
                } else {
                    this.h(SIDEBAR_ROW_HEIGHT)
                        .px(SPACE_3)
                        .gap(SIDEBAR_ICON_GAP)
                        .rounded(RADIUS_SM)
                }
            })
            .text_color(if active || hovered { c.fg } else { c.fg_2 })
            // The active row: a soft fill, or on the rail an accent ring.
            .when(active, |this| {
                if compact {
                    this.shadow(rail_ring(c.highlight))
                } else {
                    this.bg(c.fg.opacity(SIDEBAR_ACTIVE_ALPHA))
                }
            })
            // The fill eases in under the mouse and out after it; the active
            // row already has one.
            .when(!(active && !compact) && (hovered || fading), |this| {
                let radius = if compact {
                    SIDEBAR_RAIL_RADIUS
                } else {
                    RADIUS_SM
                };
                this.child(hover_fill(
                    index,
                    hovered,
                    radius,
                    c.fg.opacity(SIDEBAR_HOVER_ALPHA),
                ))
            })
            .focus_visible(move |s| s.shadow(shadow_focus(&c)))
            .on_hover(
                cx.listener(move |this, hovered: &bool, _, cx| this.hover_row(index, *hovered, cx)),
            )
            .child(destination.icon().size(SIDEBAR_ICON))
            .when(!compact, |this| {
                this.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .text_size(TEXT_NAV)
                        .child(label),
                )
                .map(|this| match shortcut {
                    Some(shortcut) => this.child(
                        div()
                            .id(SharedString::from(format!("{id}-shortcut")))
                            .test_support()
                            .flex_none()
                            .text_size(TEXT_MICRO)
                            .text_color(c.muted)
                            .child(shortcut.appearance(false)),
                    ),
                    // An empty section shows nothing rather than a 0.
                    None => this.when_some(count.filter(|n| *n > 0), |this, count| {
                        this.child(
                            div()
                                .id(SharedString::from(format!("{id}-count")))
                                .test_support()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .h(px(18.))
                                .min_w(px(18.))
                                .px(px(6.))
                                .rounded_full()
                                .bg(c.muted.opacity(0.14))
                                .text_size(TEXT_MICRO)
                                .text_color(c.fg_2)
                                .child(SharedString::from(count.to_string())),
                        )
                    }),
                })
            })
            .when(compact, |this| {
                let tooltip_id = SharedString::from(format!("{id}-tooltip"));
                this.tooltip(move |window, cx| {
                    let tooltip_id = tooltip_id.clone();
                    Tooltip::element(move |_, _| {
                        div().id(tooltip_id.clone()).test_support().child(label)
                    })
                    .action(destination.action().as_ref(), Some(WORKSPACE_CONTEXT))
                    .build(window, cx)
                })
            })
            .on_click(cx.listener(move |this, _, window, cx| this.open(destination, window, cx)))
    }
}

/// The active rail cell's accent ring, inside its edge.
fn rail_ring(color: gpui_kit::Hsla) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: SIDEBAR_RAIL_RING,
        inset: true,
    }]
}

/// A row's hover fill, easing in (`entering`) or out. Each direction has its
/// own name, so a change of direction starts a fresh run.
fn hover_fill(
    index: usize,
    entering: bool,
    radius: gpui_kit::Pixels,
    fill: gpui_kit::Hsla,
) -> impl IntoElement {
    let name = if entering {
        "nav-hover-in"
    } else {
        "nav-hover-out"
    };
    div()
        .absolute()
        .inset_0()
        .rounded(radius)
        .bg(fill)
        .with_animation(
            (name, index),
            motion::ease_out_over(motion::HOVER),
            move |fill, t| fill.opacity(if entering { t } else { 1. - t }),
        )
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (active, compact, (from, target, run), resizing) = self
            .workspace
            .upgrade()
            .map(|w| {
                let w = w.read(cx);
                (
                    w.destination(),
                    w.sidebar_compact(),
                    w.sidebar_frame(),
                    w.sidebar_resizing(),
                )
            })
            .unwrap_or((
                Destination::Hosts,
                false,
                (SIDEBAR_WIDTH, SIDEBAR_WIDTH, 0),
                false,
            ));
        let c = colors(cx);
        let rows: Vec<_> = Destination::ALL
            .into_iter()
            .enumerate()
            .map(|(i, destination)| {
                let count = Self::count(destination, cx);
                self.row(i, destination == active, compact, count, window, cx)
                    .into_any_element()
            })
            .collect();
        let mut rows = rows.into_iter();
        let top: Vec<_> = rows.by_ref().take(Destination::ALL.len() - 1).collect();
        // The rail centres its cells.
        let inset_x = if compact {
            (SIDEBAR_COMPACT_WIDTH - SIDEBAR_COMPACT_ROW) / 2.
        } else {
            SIDEBAR_INSET_X
        };
        // The rows are laid out at the final width at once; the frame around
        // them eases to it and clips what doesn't fit yet.
        let content = div()
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .w(target)
            .py(SIDEBAR_INSET_Y)
            .px(inset_x)
            .gap(SPACE_1)
            .children(top)
            .child(div().flex_1())
            .child(divider(cx))
            .children(rows);
        let workspace = self.workspace.clone();
        div()
            .id("sidebar")
            .test_support()
            .key_context(SIDEBAR_CONTEXT)
            .on_action(cx.listener(|this, _: &NextRow, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousRow, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &OpenRow, window, cx| {
                if let Some(i) = this.focused_row(window) {
                    this.open(Destination::ALL[i], window, cx);
                    // Opening a page focuses it; from the keyboard, stay on the row.
                    window.focus(&this.rows[i], cx);
                }
            }))
            .relative()
            .flex_none()
            .h_full()
            .overflow_hidden()
            // The surface fill against the page is the edge; no line.
            .bg(c.surface)
            .child(content)
            // The rail keeps its width; the expanded sidebar drags to its own.
            .when(!compact, |this| {
                this.on_drag_move(move |event: &DragMoveEvent<SidebarEdge>, _, cx| {
                    let width = event.event.position.x - event.bounds.left();
                    let _ = workspace.update(cx, |w, cx| w.drag_sidebar_edge(width, cx));
                })
                .child(resize_edge(resizing, c.border))
            })
            .with_animation(
                ("sidebar-resize", run),
                motion::ease_in_out_over(motion::RESIZE),
                move |sidebar, t| sidebar.w(from + (target - from) * t),
            )
    }
}

/// The band on the sidebar's right edge that drags its width: invisible,
/// with a faint line while hovered or dragged.
fn resize_edge(dragging: bool, line: gpui_kit::Hsla) -> impl IntoElement {
    const GROUP: &str = "sidebar-edge";
    div()
        .id(GROUP)
        .test_support()
        .group(GROUP)
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(SIDEBAR_RESIZE_HANDLE)
        .cursor_col_resize()
        .on_drag(SidebarEdge, |_, _, _, cx| cx.new(|_| SidebarEdge))
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(2.))
                .when(dragging, |this| this.bg(line))
                .group_hover(GROUP, move |s| s.bg(line)),
        )
}
