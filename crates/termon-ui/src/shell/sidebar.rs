//! The navigation sidebar: Hosts, Favorites, Keys, SFTP and Snippets at the top, Settings
//! pinned at the bottom (where data lives is in the status bar). Compact mode shows
//! icons only, with labels as tooltips.
//!
//! Motion: the active row's bar grows in when the page changes, hover fills
//! ease in and out, and toggling compact mode eases the width.

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{kbd::Kbd, tooltip::Tooltip};
use gpui_kit::{
    AnimationExt as _, App, Context, FocusHandle, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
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

pub(crate) struct Sidebar {
    workspace: WeakEntity<Workspace>,
    rows: [FocusHandle; Destination::ALL.len()],
    /// The row under the mouse: its fill eases in and its shortcut shows.
    hovered: Option<usize>,
    /// The row the mouse last left, whose fill eases out.
    unhovered: Option<usize>,
    /// Whether the last frame was compact, to see a toggle.
    shown_compact: Option<bool>,
    /// Where the width animation starts, and a count of toggles that names
    /// each run of it (a new name restarts it).
    width_from: Pixels,
    resizes: usize,
    _subscriptions: Vec<Subscription>,
}

/// The sidebar's width, compact or not.
fn width(compact: bool) -> Pixels {
    if compact {
        SIDEBAR_COMPACT_WIDTH
    } else {
        SIDEBAR_WIDTH
    }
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
            shown_compact: None,
            width_from: SIDEBAR_WIDTH,
            resizes: 0,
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
            .rounded(RADIUS_SM)
            .cursor_pointer()
            .map(|this| {
                if compact {
                    this.size(SIDEBAR_COMPACT_ROW).justify_center()
                } else {
                    this.h(SIDEBAR_ROW_HEIGHT).px(SPACE_3).gap(SIDEBAR_ICON_GAP)
                }
            })
            .text_color(if active || hovered { c.fg } else { c.fg_2 })
            .when(active, |this| {
                // Fill and bar mark it; a ring as well would be one mark too many.
                this.bg(c.veil).child(active_bar(index, c.highlight))
            })
            // The fill eases in under the mouse and out after it; the active
            // row already has it.
            .when(!active && (hovered || fading), |this| {
                this.child(hover_fill(index, hovered, c.veil))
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

/// The active row's 3px bar on the sidebar's left edge. A newly active row
/// grows it from the middle while fading it in.
fn active_bar(index: usize, color: gpui_kit::Hsla) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        // From the row out to the sidebar's edge.
        .left(-SIDEBAR_INSET_X)
        .flex()
        .items_center()
        .child(
            div()
                .w(SIDEBAR_BAR_WIDTH)
                .rounded_r(px(2.))
                .bg(color)
                .with_animation(
                    ("nav-active-bar", index),
                    motion::ease_out_over(motion::APPEAR),
                    |bar, t| bar.opacity(t).h(SIDEBAR_BAR_HEIGHT * (0.5 + 0.5 * t)),
                ),
        )
}

/// A row's hover fill, easing in (`entering`) or out. Each direction has its
/// own name, so a change of direction starts a fresh run.
fn hover_fill(index: usize, entering: bool, fill: gpui_kit::Hsla) -> impl IntoElement {
    let name = if entering {
        "nav-hover-in"
    } else {
        "nav-hover-out"
    };
    div()
        .absolute()
        .inset_0()
        .rounded(RADIUS_SM)
        .bg(fill)
        .with_animation(
            (name, index),
            motion::ease_out_over(motion::HOVER),
            move |fill, t| fill.opacity(if entering { t } else { 1. - t }),
        )
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (active, compact) = self
            .workspace
            .upgrade()
            .map(|w| {
                let w = w.read(cx);
                (w.destination(), w.sidebar_compact())
            })
            .unwrap_or((Destination::Hosts, false));
        let target = width(compact);
        if self.shown_compact != Some(compact) {
            // The first frame starts where it ends; a toggle starts a new run.
            self.width_from = match self.shown_compact {
                Some(was) => width(was),
                None => target,
            };
            if self.shown_compact.is_some() {
                self.resizes += 1;
            }
            self.shown_compact = Some(compact);
        }
        let from = self.width_from;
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
        // The rows are laid out at the final width at once; the frame around
        // them eases to it and clips what doesn't fit yet.
        let content = div()
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .w(target)
            .py(SIDEBAR_INSET_Y)
            .px(SIDEBAR_INSET_X)
            .gap(SPACE_1)
            .children(top)
            .child(div().flex_1())
            .child(divider(cx))
            .children(rows);
        div()
            .id("sidebar")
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
            .flex_none()
            .h_full()
            .overflow_hidden()
            // The surface fill against the page is the edge; no line.
            .bg(c.surface)
            .child(content)
            .with_animation(
                ("sidebar-resize", self.resizes),
                motion::ease_in_out_over(motion::RESIZE),
                move |sidebar, t| sidebar.w(from + (target - from) * t),
            )
    }
}
