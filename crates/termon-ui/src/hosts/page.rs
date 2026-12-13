use std::{cell::Cell, rc::Rc};

use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _,
    breadcrumb::{Breadcrumb, BreadcrumbItem},
    button::{
        Button, ButtonVariants as _, DropdownButton, Toggle, ToggleGroup, ToggleVariants as _,
    },
    empty::{
        Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant,
        EmptyTitle,
    },
    h_flex,
    input::{InputEvent, InputState},
    menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement as _,
    spinner::Spinner,
    tag::Tag,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, ElementId, Entity,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px, rems,
};
use termon_hosts::{GroupId, Host, HostFilter, HostGroup, HostId, SshTarget};
use termon_settings::HostLayout;

use super::{
    BackToSearch, DeleteSelected, EditSelected, HOST_LIST_CONTEXT, HostFormMode, HostScope,
    OpenSelected, SelectDown, SelectLeft, SelectRight, SelectUp, confirm_delete_group,
    confirm_delete_host, duplicate_host, edit_host, open_host_sheet, open_host_sheet_with,
    store::{HostStore, HostStoreEvent},
    toggle_favorite,
};
use crate::actions::NewGroup;
use crate::settings::SettingsModel;
use crate::store::LoadState;
use crate::theme::colors::colors;
use crate::theme::components::status_dot;

/// Narrowest a card may get before the grid drops a column.
const CARD_MIN_WIDTH_REMS: f32 = 16.;
/// Gap between cards, matching `gap_3`.
const CARD_GAP_REMS: f32 = 0.75;
/// Left and right padding of the host list; its measured width leaves both out.
const LIST_PADDING_X_REMS: f32 = 1.5;

pub(crate) fn host_element_id(prefix: &'static str, id: HostId) -> ElementId {
    ElementId::Name(SharedString::from(format!("{prefix}-{id}")))
}

fn group_element_id(prefix: &'static str, id: GroupId) -> ElementId {
    ElementId::Name(SharedString::from(format!("{prefix}-{id}")))
}

/// A selectable item, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Group(GroupId),
    Host(HostId),
}

/// What the page shows for the current scope, query and open group.
struct View {
    groups: Vec<(HostGroup, usize)>,
    hosts: Vec<Host>,
}

/// The Hosts (or Favorites) destination: a search bar, group cards, and the
/// hosts as cards or dense rows. Adding and editing happen in a side sheet.
pub(crate) struct HostsPage {
    scope: HostScope,
    store: Entity<HostStore>,
    search: Entity<InputState>,
    query: String,
    open_group: Option<GroupId>,
    selected: Option<HostId>,
    /// The selected group chip (exclusive with `selected`).
    selected_group: Option<GroupId>,
    /// The card or row under the pointer (only it and the selection lay out
    /// Connect/Edit, so hidden buttons don't take room from the address),
    /// and the one just left, whose hover look is still easing out.
    hover: crate::theme::motion::HoverFade<HostId>,
    /// Focus of the card area, where arrow keys move the selection.
    list_focus: gpui_kit::FocusHandle,
    scroll: gpui_kit::ScrollHandle,
    /// The selection moved by keyboard: scroll it into view when painted.
    reveal: Rc<Cell<bool>>,
    /// Width of the host area, measured after layout to pick the column count.
    content_width: Rc<Cell<Pixels>>,
    _subscriptions: Vec<Subscription>,
}

impl HostsPage {
    pub(crate) fn new(scope: HostScope, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = HostStore::global(cx);
        let placeholder = match scope {
            HostScope::All => "Find a host, or type user@hostname to add one",
            HostScope::Favorites => "Search favorites",
        };
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));

        let subscriptions = vec![
            cx.observe(&store, |this, _, cx| {
                // Leave a group that no longer exists.
                if let Some(group) = this.open_group
                    && this.store.read(cx).group(group).is_none()
                {
                    this.open_group = None;
                }
                cx.notify();
            }),
            cx.observe(&SettingsModel::global(cx), |_, _, cx| cx.notify()),
            // Live CPU, memory and disk of connected hosts.
            cx.observe(&crate::sessions::LiveStats::global(cx), |_, _, cx| {
                cx.notify()
            }),
            cx.subscribe(&store, |this, _, event: &HostStoreEvent, cx| {
                match event {
                    // Follow the saved host so a new or edited host stands out.
                    HostStoreEvent::Saved(id) => this.selected = Some(*id),
                    HostStoreEvent::Deleted(id) if this.selected == Some(*id) => {
                        this.selected = None
                    }
                    HostStoreEvent::Deleted(_)
                    | HostStoreEvent::GroupDeleted(_)
                    | HostStoreEvent::Reloaded => {}
                }
                cx.notify();
            }),
            cx.subscribe_in(
                &search,
                window,
                |this, search, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.query = search.read(cx).value().to_string();
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.submit_search(window, cx),
                    _ => {}
                },
            ),
        ];

        Self {
            scope,
            store,
            search,
            query: String::new(),
            open_group: None,
            selected: None,
            selected_group: None,
            hover: Default::default(),
            list_focus: cx.focus_handle(),
            scroll: gpui_kit::ScrollHandle::new(),
            reveal: Rc::new(Cell::new(false)),
            content_width: Rc::new(Cell::new(px(0.))),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    /// The group new hosts are added to from this page.
    pub(crate) fn open_group(&self) -> Option<GroupId> {
        self.open_group
    }

    fn layout(cx: &App) -> HostLayout {
        SettingsModel::global(cx).read(cx).settings().hosts.layout
    }

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    fn view(&self, store: &HostStore) -> View {
        let filter = HostFilter::new()
            .with_query(self.query.clone())
            .with_favorites_only(self.scope == HostScope::Favorites);
        let matched = filter.apply(store.hosts(), store.groups());

        // Favorites and search results are flat; browsing shows groups first.
        if self.scope == HostScope::Favorites || self.searching() {
            let hosts = match self.open_group {
                Some(group) if self.scope == HostScope::All => matched
                    .into_iter()
                    .filter(|host| host.group_id == Some(group))
                    .collect(),
                _ => matched,
            };
            return View {
                groups: Vec::new(),
                hosts: hosts.into_iter().cloned().collect(),
            };
        }
        let hosts = matched
            .into_iter()
            .filter(|host| host.group_id == self.open_group)
            .cloned()
            .collect();
        let groups = if self.open_group.is_some() {
            Vec::new()
        } else {
            store
                .groups()
                .iter()
                .map(|group| {
                    let count = store
                        .hosts()
                        .iter()
                        .filter(|host| host.group_id == Some(group.id))
                        .count();
                    (group.clone(), count)
                })
                .collect()
        };
        View { groups, hosts }
    }

    fn columns(&self, window: &Window) -> u16 {
        let rem = window.rem_size();
        let width = self.content_width.get();
        if width <= px(0.) {
            return 1;
        }
        let gap = rem * CARD_GAP_REMS;
        let columns = ((width + gap) / (rem * CARD_MIN_WIDTH_REMS + gap)).floor();
        columns.clamp(1., 8.) as u16
    }

    pub(crate) fn set_layout(layout: HostLayout, window: &mut Window, cx: &mut App) {
        let task = SettingsModel::global(cx).update(cx, |model, cx| {
            model.update(|s| s.hosts.layout = layout, window, cx)
        });
        cx.background_spawn(async move {
            if let Err(error) = task.await {
                tracing::error!(%error, "saving host layout failed");
            }
        })
        .detach();
    }

    fn new_host(&self, window: &mut Window, cx: &mut App) {
        open_host_sheet(HostFormMode::Create(self.open_group), window, cx);
    }

    fn on_host_click(
        &mut self,
        id: HostId,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(Some(Item::Host(id)), false, cx);
        window.focus(&self.list_focus, cx);
        // Double-click connects, in a new session tab.
        if event.click_count() >= 2 {
            crate::sessions::connect(id, window, cx);
        }
    }

    fn select(&mut self, item: Option<Item>, reveal: bool, cx: &mut Context<Self>) {
        (self.selected, self.selected_group) = match item {
            Some(Item::Host(id)) => (Some(id), None),
            Some(Item::Group(id)) => (None, Some(id)),
            None => (None, None),
        };
        if reveal && matches!(item, Some(Item::Group(_))) {
            // Chips sit at the top: show them with their heading.
            self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        } else {
            self.reveal.set(reveal);
        }
        cx.notify();
    }

    fn selection(&self) -> Option<Item> {
        self.selected
            .map(Item::Host)
            .or(self.selected_group.map(Item::Group))
    }

    /// Groups, then hosts, as shown.
    fn items(&self, cx: &App) -> (Vec<Item>, usize) {
        let view = self.view(self.store.read(cx));
        let groups = view.groups.len();
        let items = view
            .groups
            .iter()
            .map(|(group, _)| Item::Group(group.id))
            .chain(view.hosts.iter().map(|host| Item::Host(host.id)))
            .collect();
        (items, groups)
    }

    /// Moves the selection. `step` is ±1 along the order; `rows` moves by a
    /// whole row of cards (one in the list layout), and from the first row
    /// of hosts up to the groups.
    fn step(&mut self, step: isize, rows: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (items, groups) = self.items(cx);
        if items.is_empty() {
            return;
        }
        let current = self
            .selection()
            .and_then(|s| items.iter().position(|i| *i == s));
        let Some(current) = current else {
            self.select(items.first().copied(), true, cx);
            return;
        };
        let columns = match Self::layout(cx) {
            HostLayout::Grid => self.columns(window) as isize,
            HostLayout::List => 1,
        };
        let last = items.len() as isize - 1;
        let current = current as isize;
        let next = if !rows {
            current + step
        } else if current < groups as isize {
            // Group chips wrap freely: up/down jumps between them and the hosts.
            if step > 0 { groups as isize } else { -1 }
        } else {
            let in_hosts = current - groups as isize;
            let target = in_hosts + step * columns;
            if target < 0 {
                if groups > 0 { groups as isize - 1 } else { -1 }
            } else {
                (groups as isize + target).min(last)
            }
        };
        if (0..=last).contains(&next) {
            self.select(Some(items[next as usize]), true, cx);
        }
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.selection() {
            Some(Item::Host(id)) => crate::sessions::connect(id, window, cx),
            Some(Item::Group(id)) => {
                self.open_group = Some(id);
                self.select(None, false, cx);
            }
            None => {}
        }
    }

    fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.selection() {
            Some(Item::Host(id)) => confirm_delete_host(id, window, cx),
            Some(Item::Group(id)) => {
                if let Some(group) = self.store.read(cx).group(id) {
                    let name = SharedString::from(group.name.clone());
                    confirm_delete_group(id, name, window, cx);
                }
            }
            None => {}
        }
    }

    /// Hosts with a live session tab.
    fn connected_hosts(cx: &App) -> std::collections::HashSet<HostId> {
        cx.try_global::<crate::sessions::WorkspaceHandle>()
            .and_then(|handle| handle.0.upgrade())
            .map(|workspace| {
                workspace
                    .read(cx)
                    .sessions(cx)
                    .iter()
                    .map(|session| session.read(cx))
                    .filter(|view| view.is_connected())
                    .map(|view| view.host_id())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Keeps the selected card in view after a keyboard move.
    fn reveal_on_paint(
        &self,
    ) -> impl Fn(gpui_kit::Bounds<Pixels>, &mut Window, &mut App) + 'static {
        let reveal = self.reveal.clone();
        let scroll = self.scroll.clone();
        move |bounds, window, _| {
            if !reveal.replace(false) {
                return;
            }
            let view = scroll.bounds();
            let margin = px(12.);
            let mut offset = scroll.offset();
            if bounds.bottom() + margin > view.bottom() {
                offset.y -= bounds.bottom() + margin - view.bottom();
            } else if bounds.top() - margin < view.top() {
                offset.y += view.top() - (bounds.top() - margin);
            } else {
                return;
            }
            offset.y = offset.y.min(px(0.));
            scroll.set_offset(offset);
            window.refresh();
        }
    }

    /// The typed `user@host` destination, when the search holds one.
    fn typed_target(&self) -> Option<SshTarget> {
        SshTarget::parse(&self.query)
    }

    /// Enter in the search: connects to the selected host or the first
    /// match; with no match, a typed `user@host` opens the new host sheet.
    fn submit_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.trim().is_empty() {
            return;
        }
        let shown: Vec<HostId> = self
            .view(self.store.read(cx))
            .hosts
            .iter()
            .map(|h| h.id)
            .collect();
        let chosen = self
            .selected
            .filter(|id| shown.contains(id))
            .or(shown.first().copied());
        match chosen {
            Some(id) => crate::sessions::connect(id, window, cx),
            None => self.add_typed_target(window, cx),
        }
    }

    fn add_typed_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.typed_target() {
            open_host_sheet_with(
                HostFormMode::Create(self.open_group),
                Some(target),
                window,
                cx,
            );
        }
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let target = self.typed_target();
        let layout = Self::layout(cx);
        // One aligned row: search, then the create split button, then the layout switch.
        h_flex()
            .px_6()
            .py_3()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    // ↓ from the search field moves into the cards.
                    .capture_key_down(cx.listener(
                        |this, event: &gpui_kit::KeyDownEvent, window, cx| {
                            let m = event.keystroke.modifiers;
                            if event.keystroke.key == "down" && !m.modified() {
                                cx.stop_propagation();
                                window.focus(&this.list_focus, cx);
                                if this.selection().is_none() {
                                    this.step(1, false, window, cx);
                                }
                            }
                        },
                    ))
                    .child(
                        crate::theme::components::text_input(&self.search, cx)
                            .id("host-search")
                            .prefix(
                                Icon::new(IconName::Search).text_color(cx.theme().muted_foreground),
                            )
                            .when_some(target, |this, target| {
                                let label = match &target.username {
                                    Some(user) => format!("Add {user}@{}…", target.hostname),
                                    None => format!("Add {}…", target.hostname),
                                };
                                this.suffix(
                                    Button::new("add-typed-host")
                                        .small()
                                        .primary()
                                        .label(label)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.add_typed_target(window, cx)
                                        })),
                                )
                            })
                            .cleanable(true),
                    ),
            )
            .child(
                DropdownButton::new("new-host-menu")
                    .button(
                        Button::new("new-host")
                            .icon(IconName::Plus)
                            .label("New host…")
                            .on_click(cx.listener(|this, _, window, cx| this.new_host(window, cx))),
                    )
                    .menu_accessibility_label("More ways to add")
                    .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, |menu, _, _| {
                        menu.item(
                            PopupMenuItem::new("New group…")
                                .icon(Icon::new(gpui_kit::assets::IconName::FolderPlus))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(NewGroup), cx)
                                }),
                        )
                        .item(
                            PopupMenuItem::new("Import from OpenSSH…")
                                .icon(Icon::new(IconName::FolderOpen))
                                .on_click(|_, window, cx| super::open_openssh_import(window, cx)),
                        )
                    }),
            )
            .child(
                ToggleGroup::new("host-layout")
                    .segmented()
                    .single()
                    .outline()
                    .child(
                        Toggle::new("layout-grid")
                            .icon(IconName::LayoutDashboard)
                            .tooltip("Show as cards")
                            .checked(layout == HostLayout::Grid),
                    )
                    .child(
                        Toggle::new("layout-list")
                            .icon(IconName::Menu)
                            .tooltip("Show as list")
                            .checked(layout == HostLayout::List),
                    )
                    .on_click(|checked: &Vec<bool>, window, cx| {
                        // Clicking the current choice clears it in a single group; keep it.
                        let layout = match checked.as_slice() {
                            [_, true] => HostLayout::List,
                            [true, _] => HostLayout::Grid,
                            _ => return,
                        };
                        Self::set_layout(layout, window, cx);
                    }),
            )
    }

    /// A small uppercase section label in muted text.
    fn section_title(&self, title: SharedString, cx: &App) -> impl IntoElement {
        crate::theme::components::section_label(title, cx)
    }

    fn render_breadcrumb(&self, group: &HostGroup, cx: &mut Context<Self>) -> impl IntoElement {
        Breadcrumb::new()
            .child(
                BreadcrumbItem::new("Hosts").on_click(cx.listener(|this, _, _, cx| {
                    this.open_group = None;
                    cx.notify();
                })),
            )
            .child(BreadcrumbItem::new(SharedString::from(group.name.clone())))
    }

    /// Connect and Edit, shown while the pointer is over the card or row, or
    /// while it's selected.
    fn hover_actions(host: &Host, visible: bool) -> impl IntoElement {
        let id = host.id;
        h_flex().flex_none().gap_0p5().when(visible, |this| {
            this.child(
                Button::new(host_element_id("connect", id))
                    .ghost()
                    .small()
                    .icon(Icon::new(gpui_kit::assets::IconName::SquareTerminal))
                    .tooltip("Connect (Enter)")
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        crate::sessions::connect(id, window, cx)
                    }),
            )
            .child(
                Button::new(host_element_id("edit", id))
                    .ghost()
                    .small()
                    .icon(Icon::new(gpui_kit::assets::IconName::SquarePen))
                    .tooltip("Edit…")
                    .on_click(move |_, window, cx| edit_host(id, window, cx)),
            )
        })
    }

    /// Tracks the pointer for [`Self::hover_actions`].
    fn on_hover_host(&mut self, id: HostId, hovered: bool, cx: &mut Context<Self>) {
        if self.hover.set(id, hovered) {
            cx.notify();
        }
    }

    /// A dot for a host with an open, connected session tab: green, or
    /// amber and red when its live figures need attention.
    fn connected_dot(id: HostId, connected: bool, cx: &App) -> impl IntoElement {
        let live = crate::sessions::LiveStats::global(cx);
        let stats = live.read(cx).get(id).cloned();
        let level = stats
            .as_ref()
            .map_or(crate::sessions::Level::Calm, crate::sessions::health);
        let color = crate::sessions::level_color(level, cx);
        let tooltip: SharedString = match &stats {
            Some(stats) if !crate::sessions::summary(stats).is_empty() => {
                format!("Connected · {}", crate::sessions::summary(stats)).into()
            }
            _ => "Connected".into(),
        };
        div().when(connected, move |this| {
            this.child(
                status_dot(color)
                    .id(host_element_id("connected", id))
                    .test_support()
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx)),
            )
        })
    }

    /// "CPU 12% · RAM 40% · Disk 30%" under a connected host's address.
    fn live_figures(id: HostId, connected: bool, cx: &App) -> Option<impl IntoElement> {
        let live = crate::sessions::LiveStats::global(cx);
        let summary = live
            .read(cx)
            .get(id)
            .map(crate::sessions::summary)
            .filter(|s| connected && !s.is_empty())?;
        Some(
            div()
                .id(host_element_id("host-health", id))
                .test_support()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .truncate()
                .child(summary),
        )
    }

    /// A fixed lane keeps names aligned whether or not a host is a favorite.
    fn favorite_lane(host: &Host, cx: &App) -> impl IntoElement {
        div().size_4().flex_none().when(host.favorite, |this| {
            this.child(
                Icon::new(IconName::StarFill)
                    .small()
                    .text_color(cx.theme().muted_foreground),
            )
        })
    }

    fn host_card(&self, host: &Host, connected: bool, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected == Some(host.id);
        let theme = cx.theme();
        let (active, active_border) = (theme.list_active, theme.list_active_border);
        let id = host.id;
        let menu_host = host.clone();
        let mono = cx.theme().mono_font_family.clone();
        let card =
            crate::theme::components::card(cx)
                .id(host_element_id("host-card", id))
                .group("host-card")
                .flex()
                .items_center()
                .relative()
                .min_w_0()
                .gap_3()
                // Selection: the active fill and border; no extra ring.
                .when(selected, |this| this.bg(active).border_color(active_border))
                .cursor_pointer()
                .when(selected, |this| this.on_prepaint(self.reveal_on_paint()))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.on_hover_host(id, *hovered, cx)
                }))
                .on_click(cx.listener(move |this, event, window, cx| {
                    this.on_host_click(id, event, window, cx)
                }))
                // The hover look eases in and out; the selection has its own.
                .children(crate::theme::components::hover_overlay(
                    format!("host-card-{id}"),
                    if selected {
                        crate::theme::motion::Hover::Rest
                    } else {
                        self.hover.phase(&id)
                    },
                    cx,
                ))
                .child(crate::os::host_tile(host.os, selected, true, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_medium()
                                        .truncate()
                                        .child(host.name.clone()),
                                )
                                .child(Self::connected_dot(id, connected, cx)),
                        )
                        // The address itself, as typed into ssh.
                        .child(
                            div()
                                .text_xs()
                                .font_family(mono)
                                .text_color(cx.theme().muted_foreground)
                                .truncate()
                                .child(host.address()),
                        )
                        .children(Self::live_figures(id, connected, cx)),
                )
                .when(host.favorite, |this| {
                    this.child(
                        Icon::new(IconName::StarFill)
                            .small()
                            .text_color(cx.theme().muted_foreground),
                    )
                })
                .child(Self::hover_actions(
                    host,
                    selected || self.hover.hovered() == Some(&id),
                ))
                .test_support();
        // The wrapper owns the context menu; the observed card stays findable in tests.
        div()
            .min_w_0()
            .child(card)
            .context_menu(move |menu, _, _| host_menu(menu, &menu_host))
            .into_any_element()
    }

    fn host_row(
        &self,
        host: &Host,
        show_group: bool,
        connected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected == Some(host.id);
        let store = self.store.read(cx);
        let group = host
            .group_id
            .filter(|_| show_group)
            .and_then(|id| store.group(id))
            .map(|group| SharedString::from(group.name.clone()));
        let theme = cx.theme();
        let (hover, active) = (theme.list_hover, theme.list_active);
        let id = host.id;
        let menu_host = host.clone();
        let card =
            h_flex()
                .id(host_element_id("host-row", id))
                .group("host-row")
                .min_w_0()
                .gap_3()
                .px_2()
                .py_1p5()
                .rounded(crate::theme::tokens::RADIUS_CONTROL)
                .when(selected, |this| this.bg(active))
                .when(!selected, |this| this.hover(move |style| style.bg(hover)))
                .when(selected, |this| this.on_prepaint(self.reveal_on_paint()))
                .cursor_pointer()
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    this.on_hover_host(id, *hovered, cx)
                }))
                .on_click(cx.listener(move |this, event, window, cx| {
                    this.on_host_click(id, event, window, cx)
                }))
                .child(crate::os::host_tile(host.os, selected, false, cx))
                .child(
                    h_flex()
                        .w(rems(14.))
                        .flex_none()
                        .gap_1p5()
                        .child(
                            div()
                                .min_w_0()
                                .text_sm()
                                .font_medium()
                                .truncate()
                                .child(host.name.clone()),
                        )
                        .child(Self::connected_dot(id, connected, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(cx.theme().muted_foreground)
                        .truncate()
                        .child(host.address()),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_1()
                        .when_some(group, |this, group| {
                            this.child(
                                Tag::secondary().small().child(
                                    h_flex()
                                        .gap_1()
                                        .child(Icon::new(IconName::Folder).xsmall())
                                        .child(group),
                                ),
                            )
                        })
                        .children(
                            host.tags
                                .iter()
                                .take(3)
                                .map(|tag| Tag::secondary().small().child(tag.clone())),
                        ),
                )
                .child(Self::favorite_lane(host, cx))
                .child(Self::hover_actions(
                    host,
                    selected || self.hover.hovered() == Some(&id),
                ))
                .test_support();
        // The wrapper owns the context menu; the observed card stays findable in tests.
        div()
            .min_w_0()
            .child(card)
            .context_menu(move |menu, _, _| host_menu(menu, &menu_host))
            .into_any_element()
    }

    /// A group as a compact chip: folder, name and count. Click (or Enter)
    /// opens it; right-click deletes. Empty groups are dimmed.
    fn group_card(&self, group: &HostGroup, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let id = group.id;
        let selected = self.selected_group == Some(id);
        let name = SharedString::from(group.name.clone());
        let menu = {
            let name = name.clone();
            move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                let name = name.clone();
                menu.item(
                    PopupMenuItem::new("Delete group…")
                        .icon(IconName::Delete)
                        .danger()
                        .on_click(move |_, window, cx| {
                            confirm_delete_group(id, name.clone(), window, cx)
                        }),
                )
            }
        };
        let c = colors(cx);
        let chip = h_flex()
            .id(group_element_id("group-card", id))
            .h(px(32.))
            .px(crate::theme::tokens::SPACE_3)
            .gap_2()
            .flex_none()
            .rounded(crate::theme::tokens::RADIUS_CONTROL)
            .bg(c.surface)
            .text_sm()
            .cursor_pointer()
            .when(count == 0 && !selected, |this| this.opacity(0.6))
            .when(selected, |this| {
                this.bg(crate::theme::components::layer(c.surface, c.veil))
                    .shadow(crate::theme::components::shadow_ring(&c))
                    .on_prepaint(self.reveal_on_paint())
            })
            .hover(move |s| s.bg(crate::theme::components::layer(c.surface, c.veil)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_group = Some(id);
                this.select(None, false, cx);
            }))
            .child(Icon::new(IconName::Folder).small().text_color(c.fg_2))
            .child(div().text_color(c.fg).child(name))
            .child(div().text_xs().text_color(c.muted).child(count.to_string()))
            .test_support();
        div()
            .flex_none()
            .child(chip)
            .context_menu(menu)
            .into_any_element()
    }

    fn grid(&self, columns: u16, items: Vec<AnyElement>) -> impl IntoElement {
        div()
            .grid()
            .grid_cols(columns)
            .gap_3()
            .w_full()
            .children(items)
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let (icon, title, description, show_new): (Icon, &str, String, bool) = if self.searching() {
            (
                Icon::new(IconName::Search),
                "No matching hosts",
                format!("Nothing matches “{}”.", self.query.trim()),
                false,
            )
        } else if self.scope == HostScope::Favorites {
            (
                Icon::new(IconName::Star),
                "No favorites",
                "Mark a host as a favorite to keep it here.".into(),
                false,
            )
        } else if self.open_group.is_some() {
            (
                Icon::new(IconName::Folder),
                "This group is empty",
                "Add a host to this group, or move one here from its edit panel.".into(),
                true,
            )
        } else {
            (
                Icon::new(gpui_kit::assets::IconName::Server),
                "No hosts",
                "Add a host to connect to it from Termon.".into(),
                true,
            )
        };
        Empty::new()
            .py_12()
            .header(
                EmptyHeader::new()
                    .media(
                        EmptyMedia::new()
                            .with_variant(EmptyMediaVariant::Icon)
                            .child(icon),
                    )
                    .title(EmptyTitle::new().child(title))
                    .description(EmptyDescription::new().child(description)),
            )
            .when(show_new, |this| {
                this.content(
                    EmptyContent::new().child(
                        Button::new("empty-new-host")
                            .label("New host…")
                            .icon(IconName::Plus)
                            .on_click(cx.listener(|this, _, window, cx| this.new_host(window, cx))),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.store.read(cx).state() {
            LoadState::Loading => {
                return h_flex()
                    .size_full()
                    .justify_center()
                    .gap_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(Spinner::new().small())
                    .child("Loading hosts…")
                    .into_any_element();
            }
            LoadState::Failed(error) => {
                return Empty::new()
                    .size_full()
                    .header(
                        EmptyHeader::new()
                            .title(EmptyTitle::new().child("Couldn’t load hosts"))
                            .description(EmptyDescription::new().child(error.clone())),
                    )
                    .child(
                        Button::new("reload-hosts")
                            .label("Try again")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |store, cx| store.reload(cx));
                            })),
                    )
                    .into_any_element();
            }
            LoadState::Ready => {}
        }

        let store = self.store.read(cx);
        let view = self.view(store);
        let open_group = self.open_group.and_then(|id| store.group(id)).cloned();
        let layout = Self::layout(cx);
        let columns = self.columns(window);
        let searching = self.searching();

        let connected = Self::connected_hosts(cx);
        let group_cards: Vec<AnyElement> = view
            .groups
            .iter()
            .map(|(group, count)| self.group_card(group, *count, cx))
            .collect();
        let hosts: Vec<AnyElement> = match layout {
            HostLayout::Grid => view
                .hosts
                .iter()
                .map(|host| self.host_card(host, connected.contains(&host.id), cx))
                .collect(),
            HostLayout::List => view
                .hosts
                .iter()
                .map(|host| {
                    self.host_row(
                        host,
                        searching || self.scope == HostScope::Favorites,
                        connected.contains(&host.id),
                        cx,
                    )
                })
                .collect(),
        };
        let host_count = hosts.len();
        let nothing = group_cards.is_empty() && hosts.is_empty();
        let hosts_title: SharedString = match (self.scope, searching, &open_group) {
            (HostScope::Favorites, _, _) => "Favorites".into(),
            (_, true, _) => "Results".into(),
            (_, false, Some(group)) => group.name.clone().into(),
            _ => "Hosts".into(),
        };

        // Measure the host area after layout; re-render when the column count changes.
        let width = self.content_width.clone();
        let page = cx.entity().downgrade();

        let content = v_flex()
            .id(match self.scope {
                HostScope::All => "hosts-scroll",
                HostScope::Favorites => "favorites-scroll",
            })
            .size_full()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            // Arrow keys move between cards while the card area has focus.
            .track_focus(&self.list_focus)
            .key_context(HOST_LIST_CONTEXT)
            .on_action(
                cx.listener(|this, _: &SelectLeft, window, cx| this.step(-1, false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectRight, window, cx| this.step(1, false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectUp, window, cx| this.step(-1, true, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SelectDown, window, cx| this.step(1, true, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenSelected, window, cx| this.open_selected(window, cx)),
            )
            .on_action(cx.listener(|this, _: &EditSelected, window, cx| {
                if let Some(id) = this.selected {
                    edit_host(id, window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &DeleteSelected, window, cx| {
                    this.delete_selected(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &BackToSearch, window, cx| this.focus_search(window, cx)),
            )
            .child(
                v_flex()
                    .relative()
                    .w_full()
                    .px(rems(LIST_PADDING_X_REMS))
                    .py_5()
                    .gap_6()
                    .on_prepaint(move |bounds, window, _| {
                        let content = bounds.size.width
                            - rems(2. * LIST_PADDING_X_REMS).to_pixels(window.rem_size());
                        if (width.get() - content).abs() > px(1.) {
                            width.set(content);
                            window.on_next_frame(move |_, cx| {
                                page.update(cx, |_, cx| cx.notify()).ok();
                            });
                        }
                    })
                    .when_some(
                        open_group.filter(|_| self.scope == HostScope::All),
                        |this, group| this.child(self.render_breadcrumb(&group, cx)),
                    )
                    .when(!group_cards.is_empty(), |this| {
                        this.child(
                            v_flex()
                                .gap_3()
                                .child(self.section_title("Groups".into(), cx))
                                .child(h_flex().flex_wrap().gap_2().children(group_cards)),
                        )
                    })
                    .when(nothing, |this| this.child(self.render_empty(cx)))
                    .when(host_count > 0, |this| {
                        this.child(
                            v_flex()
                                .gap_3()
                                .child(self.section_title(hosts_title, cx))
                                .child(match layout {
                                    HostLayout::Grid => {
                                        self.grid(columns, hosts).into_any_element()
                                    }
                                    HostLayout::List => {
                                        v_flex().gap_0p5().children(hosts).into_any_element()
                                    }
                                }),
                        )
                    }),
            );
        div()
            .size_full()
            .relative()
            .child(content)
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }
}

/// Commands for one host. Shared by the context menu and the “More” menu.
fn host_menu(menu: PopupMenu, host: &Host) -> PopupMenu {
    let id = host.id;
    let favorite = host.favorite;
    menu.item(
        PopupMenuItem::new("Connect")
            .icon(Icon::new(gpui_kit::assets::IconName::SquareTerminal))
            .on_click(move |_, window, cx| crate::sessions::connect(id, window, cx)),
    )
    .item(
        PopupMenuItem::new("Open Files")
            .icon(Icon::new(gpui_kit::assets::IconName::FolderOpen))
            .on_click(move |_, window, cx| crate::sessions::open_files(id, window, cx)),
    )
    .separator()
    .item(
        PopupMenuItem::new("Edit…")
            .icon(Icon::new(gpui_kit::assets::IconName::SquarePen))
            .on_click(move |_, window, cx| edit_host(id, window, cx)),
    )
    .item(
        PopupMenuItem::new("Duplicate")
            .icon(IconName::Copy)
            .on_click(move |_, window, cx| duplicate_host(id, window, cx)),
    )
    .item(
        PopupMenuItem::new(if favorite {
            "Remove from favorites"
        } else {
            "Add to favorites"
        })
        .icon(if favorite {
            IconName::StarOff
        } else {
            IconName::Star
        })
        .on_click(move |_, window, cx| toggle_favorite(id, window, cx)),
    )
    .separator()
    .item(
        PopupMenuItem::new("Delete…")
            .icon(IconName::Delete)
            .danger()
            .on_click(move |_, window, cx| confirm_delete_host(id, window, cx)),
    )
}

impl Render for HostsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.render_body(window, cx);
        // Every level is capped at the space it's given (`min_h_0`,
        // `overflow_hidden`), so the scroll area stays the window's height
        // instead of growing to fit all the cards.
        v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(self.render_search(cx))
            .child(div().flex_1().min_h_0().overflow_hidden().child(body))
    }
}
