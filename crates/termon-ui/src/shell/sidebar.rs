//! The navigation sidebar: Hosts, Favorites, Keys, SFTP and Snippets at the top, Settings
//! pinned at the bottom (where data lives is in the status bar). Compact mode shows
//! icons only, with labels as tooltips.

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    App, Context, FocusHandle, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _,
};

use super::{Destination, Workspace};
use crate::hosts::HostStore;
use crate::keys::KeyStore;
use crate::snippets::SnippetStore;
use crate::store::LoadState;
use crate::theme::colors::colors;
use crate::theme::components::{divider, shadow_focus, shadow_ring};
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
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let c = colors(cx);
        let destination = Destination::ALL[index];
        let id = row_id(destination);
        let label = destination.label();
        div()
            .id(id)
            .test_support()
            .track_focus(&self.rows[index])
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
            .text_color(if active { c.fg } else { c.fg_2 })
            .when(active, |this| this.bg(c.veil).shadow(shadow_ring(&c)))
            .hover(move |s| s.bg(c.veil).text_color(c.fg))
            .focus_visible(move |s| s.shadow(shadow_focus(&c)))
            .child(destination.icon().size(SIDEBAR_ICON))
            .when(!compact, |this| {
                this.child(div().text_size(TEXT_NAV).child(label))
                    // An empty section shows nothing rather than a 0.
                    .when_some(count.filter(|n| *n > 0), |this, count| {
                        this.child(
                            div()
                                .id(SharedString::from(format!("{id}-count")))
                                .test_support()
                                .ml_auto()
                                .text_size(TEXT_MICRO)
                                .text_color(c.muted)
                                .child(SharedString::from(count.to_string())),
                        )
                    })
            })
            .when(compact, |this| {
                this.tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| this.open(destination, window, cx)))
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (active, compact) = self
            .workspace
            .upgrade()
            .map(|w| {
                let w = w.read(cx);
                (w.destination(), w.sidebar_compact())
            })
            .unwrap_or((Destination::Hosts, false));
        let c = colors(cx);
        let rows: Vec<_> = Destination::ALL
            .into_iter()
            .enumerate()
            .map(|(i, destination)| {
                let count = Self::count(destination, cx);
                self.row(i, destination == active, compact, count, cx)
                    .into_any_element()
            })
            .collect();
        let mut rows = rows.into_iter();
        let top: Vec<_> = rows.by_ref().take(Destination::ALL.len() - 1).collect();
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
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .w(if compact {
                SIDEBAR_COMPACT_WIDTH
            } else {
                SIDEBAR_WIDTH
            })
            .bg(c.surface)
            .border_r_1()
            .border_color(c.border)
            .py(SPACE_4)
            .px(SPACE_3)
            .gap(SPACE_1)
            .children(top)
            .child(div().flex_1())
            .child(divider(cx))
            .children(rows)
    }
}
