//! The SFTP destination: pick an open session or a saved host to browse its
//! files.

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use termon_hosts::{Host, HostFilter, HostId};

use crate::hosts::HostStore;
use crate::sessions::WorkspaceHandle;

pub(crate) struct FilesPage {
    search: Entity<InputState>,
    query: String,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for FilesPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

/// An open session tab: its index among the sessions, host and name.
struct OpenSession {
    index: usize,
    host: HostId,
    name: SharedString,
    connected: bool,
}

impl FilesPage {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find a host"));
        let subscriptions = vec![
            cx.subscribe_in(
                &search,
                window,
                |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.query = input.read(cx).value().to_string();
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        if let Some(host) = this.hosts(cx).first() {
                            open_host(host.id, window, cx);
                        }
                    }
                    _ => {}
                },
            ),
            cx.observe(&HostStore::global(cx), |_, _, cx| cx.notify()),
        ];
        Self {
            search,
            query: String::new(),
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    fn hosts(&self, cx: &App) -> Vec<Host> {
        let store = HostStore::global(cx);
        let store = store.read(cx);
        let filter = HostFilter::new().with_query(self.query.clone());
        let mut hosts: Vec<Host> = store
            .hosts()
            .iter()
            .filter(|host| filter.matches(host, store.groups()))
            .cloned()
            .collect();
        hosts.sort_by_key(|h| h.name.to_lowercase());
        hosts
    }

    fn sessions(&self, cx: &App) -> Vec<OpenSession> {
        let Some(workspace) = cx
            .try_global::<WorkspaceHandle>()
            .and_then(|handle| handle.0.upgrade())
        else {
            return Vec::new();
        };
        workspace
            .read(cx)
            .sessions(cx)
            .iter()
            .enumerate()
            .map(|(index, session)| {
                let view = session.read(cx);
                OpenSession {
                    index,
                    host: view.host_id(),
                    name: view.name(),
                    connected: view.is_connected(),
                }
            })
            .collect()
    }

    fn section(title: &'static str, cx: &App) -> impl IntoElement {
        div()
            .pt_4()
            .pb_1()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(title.to_uppercase())
    }

    fn row(
        id: SharedString,
        tile: AnyElement,
        title: SharedString,
        detail: SharedString,
        trailing: Option<AnyElement>,
        on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .id(id)
            .test_support()
            .on_click(on_click)
            .h(px(52.))
            .px_3()
            .gap_3()
            .rounded(crate::theme::tokens::RADIUS_CONTROL)
            .cursor_pointer()
            .hover(|style| style.bg(theme.list_hover))
            .child(tile)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().truncate().child(title))
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    ),
            )
            .children(trailing)
            .child(
                Icon::new(IconName::ChevronRight)
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .into_any_element()
    }
}

/// A new tab showing `host`'s files.
fn open_host(host: HostId, window: &mut Window, cx: &mut App) {
    if let Some(workspace) = cx
        .try_global::<WorkspaceHandle>()
        .and_then(|handle| handle.0.upgrade())
    {
        workspace.update(cx, |workspace, cx| {
            workspace.open_files_tab(host, window, cx)
        });
    }
}

impl Render for FilesPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let store = HostStore::global(cx);
        let addresses: std::collections::HashMap<HostId, (termon_hosts::HostOs, String)> = store
            .read(cx)
            .hosts()
            .iter()
            .map(|h| (h.id, (h.os, h.address())))
            .collect();
        let sessions = self.sessions(cx);
        let hosts = self.hosts(cx);

        let session_rows: Vec<AnyElement> = sessions
            .into_iter()
            .map(|session| {
                let (os, address) = addresses
                    .get(&session.host)
                    .cloned()
                    .unwrap_or((termon_hosts::HostOs::Unknown, String::new()));
                let index = session.index;
                let state: AnyElement = div()
                    .text_xs()
                    .text_color(if session.connected {
                        theme.success
                    } else {
                        theme.muted_foreground
                    })
                    .child(if session.connected {
                        "Connected"
                    } else {
                        "Not connected"
                    })
                    .into_any_element();
                Self::row(
                    SharedString::from(format!("sftp-session-{index}")),
                    crate::os::host_tile(os, false, false, cx).into_any_element(),
                    session.name,
                    address.into(),
                    Some(state),
                    move |_, window, cx| {
                        if let Some(workspace) = cx
                            .try_global::<WorkspaceHandle>()
                            .and_then(|handle| handle.0.upgrade())
                        {
                            workspace.update(cx, |workspace, cx| {
                                workspace.show_files_in_tab(index, window, cx)
                            });
                        }
                    },
                    cx,
                )
            })
            .collect();

        let host_rows: Vec<AnyElement> = hosts
            .iter()
            .map(|host| {
                let id = host.id;
                Self::row(
                    SharedString::from(format!("sftp-host-{id}")),
                    crate::os::host_tile(host.os, false, false, cx).into_any_element(),
                    host.name.clone().into(),
                    host.address().into(),
                    None,
                    move |_, window, cx| open_host(id, window, cx),
                    cx,
                )
            })
            .collect();

        let no_hosts = store.read(cx).hosts().is_empty();
        v_flex()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                v_flex()
                    .flex_none()
                    .px_6()
                    .pt_6()
                    .gap_1()
                    .child(div().text_lg().font_weight(gpui_kit::FontWeight::SEMIBOLD).child("SFTP"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Browse a server’s files and move files to and from it. Pick an open session to use its connection, or a host to open a new one."),
                    )
                    .child(
                        div().pt_4().child(
                            crate::theme::components::text_input(&self.search, cx)
                                .id("sftp-search")
                                .prefix(Icon::new(IconName::Search).text_color(theme.muted_foreground)),
                        ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        v_flex()
                            .id("sftp-scroll")
                            .size_full()
                            .px_6()
                            .pb_6()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .when(!session_rows.is_empty() && self.query.is_empty(), |this| {
                                this.child(Self::section("Open sessions", cx))
                                    .children(session_rows)
                            })
                            .child(Self::section("Hosts", cx))
                            .children(host_rows)
                            .when(hosts.is_empty(), |this| {
                                this.child(
                                    v_flex()
                                        .items_start()
                                        .gap_3()
                                        .py_4()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(if no_hosts {
                                            "No hosts yet. Add one to browse its files."
                                        } else {
                                            "No host matches."
                                        })
                                        .when(no_hosts, |this| {
                                            this.child(
                                                Button::new("sftp-new-host")
                                                    .small()
                                                    .primary()
                                                    .label("New host…")
                                                    .on_click(|_, window, cx| {
                                                        window.dispatch_action(
                                                            Box::new(crate::actions::NewHost),
                                                            cx,
                                                        )
                                                    }),
                                            )
                                        }),
                                )
                            }),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }
}
