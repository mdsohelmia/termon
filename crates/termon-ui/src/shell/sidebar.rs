//! The navigation sidebar: Hosts, Favorites, Keys, SFTP and Snippets at the top, Settings
//! pinned at the bottom with the storage status under it. Compact mode shows
//! icons only, with labels as tooltips.

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{Icon, IconName, tooltip::Tooltip};
use gpui_kit::{
    App, Context, FocusHandle, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};

use super::{Destination, Workspace};
use crate::hosts::{HostStore, LoadState};
use crate::keys::KeyStore;
use crate::snippets::SnippetStore;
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

struct Row {
    destination: Destination,
    id: &'static str,
    label: &'static str,
    icon: fn() -> Icon,
}

/// Top to bottom; the last row (Settings) is pinned to the bottom.
const ROWS: [Row; 6] = [
    Row {
        destination: Destination::Hosts,
        id: "nav-hosts",
        label: "Hosts",
        icon: || Icon::new(gpui_kit::assets::IconName::Server),
    },
    Row {
        destination: Destination::Favorites,
        id: "nav-favorites",
        label: "Favorites",
        icon: || Icon::new(IconName::Star),
    },
    Row {
        destination: Destination::Keys,
        id: "nav-keys",
        label: "Keys",
        icon: || Icon::new(gpui_kit::assets::IconName::KeyRound),
    },
    Row {
        destination: Destination::Files,
        id: "nav-sftp",
        label: "SFTP",
        icon: || Icon::new(gpui_kit::assets::IconName::FolderOpen),
    },
    Row {
        destination: Destination::Snippets,
        id: "nav-snippets",
        label: "Snippets",
        icon: || Icon::new(gpui_kit::assets::IconName::SquareTerminal),
    },
    Row {
        destination: Destination::Settings,
        id: "nav-settings",
        label: "Settings",
        icon: || Icon::new(IconName::Settings),
    },
];

pub(crate) struct Sidebar {
    workspace: WeakEntity<Workspace>,
    rows: [FocusHandle; 6],
    _subscriptions: Vec<Subscription>,
}

impl Sidebar {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&HostStore::global(cx), |_, _, cx| cx.notify()),
            cx.observe(&KeyStore::global(cx), |_, _, cx| cx.notify()),
            cx.observe(&SnippetStore::global(cx), |_, _, cx| cx.notify()),
            cx.observe(&crate::sync::SyncModel::global(cx), |_, _, cx| cx.notify()),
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

    /// Hosts, favourites and keys, once they've loaded.
    fn counts(&self, cx: &App) -> [Option<usize>; 6] {
        let hosts = HostStore::global(cx);
        let hosts = hosts.read(cx);
        let (all, favorites) = match hosts.state() {
            LoadState::Ready => (
                Some(hosts.hosts().len()),
                Some(hosts.hosts().iter().filter(|h| h.favorite).count()),
            ),
            _ => (None, None),
        };
        let keys = KeyStore::global(cx);
        let keys = keys.read(cx);
        let keys = matches!(keys.state(), LoadState::Ready).then(|| keys.keys().len());
        let snippets = SnippetStore::global(cx);
        let snippets = snippets.read(cx);
        let snippets =
            matches!(snippets.state(), LoadState::Ready).then(|| snippets.snippets().len());
        [all, favorites, keys, None, snippets, None]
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
        let row = &ROWS[index];
        let destination = row.destination;
        let label = row.label;
        div()
            .id(row.id)
            .test_support()
            .track_focus(&self.rows[index])
            .flex()
            .flex_none()
            .items_center()
            .rounded(RADIUS_SM)
            .cursor_pointer()
            .map(|this| {
                if compact {
                    this.size(px(40.)).justify_center()
                } else {
                    this.h(px(36.)).px(SPACE_3).gap(SPACE_3)
                }
            })
            .text_color(if active { c.fg } else { c.fg_2 })
            .when(active, |this| this.bg(c.veil).shadow(shadow_ring(&c)))
            .hover(move |s| s.bg(c.veil).text_color(c.fg))
            .focus_visible(move |s| s.shadow(shadow_focus(&c)))
            .child((row.icon)().size(px(18.)))
            .when(!compact, |this| {
                this.child(div().text_size(TEXT_NAV).child(label))
                    .when_some(count, |this, count| {
                        this.child(
                            div()
                                .id(SharedString::from(format!("{}-count", row.id)))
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

    /// Where the data lives: this computer only, or synced.
    fn status(&self, compact: bool, cx: &App) -> impl IntoElement {
        let c = colors(cx);
        let (badge, label, tip) = crate::sync::badge(cx);
        let dot = match badge {
            crate::sync::Badge::Local => c.muted,
            crate::sync::Badge::Syncing | crate::sync::Badge::Synced => c.success,
            crate::sync::Badge::Attention => c.warn,
        };
        div()
            .id("sidebar-storage")
            .test_support()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .h(px(24.))
            .map(|this| {
                if compact {
                    this.justify_center()
                } else {
                    this.px(SPACE_3)
                }
            })
            .child(div().flex_none().size(px(6.)).rounded(RADIUS_FULL).bg(dot))
            .when(!compact, |this| {
                this.child(div().text_size(TEXT_MICRO).text_color(c.muted).child(label))
            })
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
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
        let counts = self.counts(cx);
        let rows: Vec<_> = (0..ROWS.len())
            .map(|i| {
                self.row(i, ROWS[i].destination == active, compact, counts[i], cx)
                    .into_any_element()
            })
            .collect();
        let mut rows = rows.into_iter();
        let top: Vec<_> = rows.by_ref().take(ROWS.len() - 1).collect();
        div()
            .id("sidebar")
            .key_context(SIDEBAR_CONTEXT)
            .on_action(cx.listener(|this, _: &NextRow, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousRow, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &OpenRow, window, cx| {
                if let Some(i) = this.focused_row(window) {
                    this.open(ROWS[i].destination, window, cx);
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
            .child(self.status(compact, cx))
    }
}
