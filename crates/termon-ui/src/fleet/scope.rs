//! The Fleet page's scope picker: groups, tags and hosts with checkboxes,
//! and "All hosts". The choice is kept as scope text (`group:…, tag:…,
//! host:…`) in the page's scope box, which sessions, jobs and the audit
//! already take; nothing chosen is no hosts.

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    Icon, IconName, Sizable as _, h_flex,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px, rems,
};
use termon_fleet::{HostInfo, Levels, Target};
#[cfg(test)]
use termon_hosts::GroupId;
use termon_hosts::HostGroup;

use crate::theme::colors::colors;
use crate::theme::tokens::RADIUS_SM;

/// One thing the picker can tick, by the target text it stores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Item {
    All,
    Group(String),
    Tag(String),
    Host(String),
}

impl Item {
    /// The item as scope text, e.g. `group:Prod`.
    pub(crate) fn target(&self) -> String {
        match self {
            Item::All => "all".into(),
            Item::Group(group) => format!("group:{group}"),
            Item::Tag(tag) => format!("tag:{tag}"),
            Item::Host(host) => format!("host:{host}"),
        }
    }
}

/// What is ticked, in the order it was ticked within each kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Selection {
    all: bool,
    groups: Vec<String>,
    tags: Vec<String>,
    hosts: Vec<String>,
}

impl Selection {
    /// Reads scope text. Parts naming nothing known are kept, so they can
    /// show as missing.
    pub(crate) fn parse(scope: &str) -> Selection {
        let mut selection = Selection::default();
        for part in scope.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let item = if part.eq_ignore_ascii_case("all") {
                Item::All
            } else if let Some(group) = after(part, "group:") {
                Item::Group(group.to_owned())
            } else if let Some(tag) = after(part, "tag:") {
                Item::Tag(tag.to_lowercase())
            } else if let Some(host) = after(part, "host:") {
                Item::Host(host.to_owned())
            } else {
                Item::Host(part.to_owned())
            };
            if !selection.contains(&item) {
                selection.add(item);
            }
        }
        selection
    }

    /// The selection as scope text: `all`, or groups, tags and hosts;
    /// empty when nothing is ticked.
    pub(crate) fn to_scope(&self) -> String {
        if self.all {
            return "all".into();
        }
        self.items()
            .iter()
            .map(Item::target)
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub(crate) fn is_empty(&self) -> bool {
        !self.all && self.groups.is_empty() && self.tags.is_empty() && self.hosts.is_empty()
    }

    /// Everything ticked, `All` first.
    pub(crate) fn items(&self) -> Vec<Item> {
        let mut items = Vec::new();
        if self.all {
            items.push(Item::All);
        }
        items.extend(self.groups.iter().cloned().map(Item::Group));
        items.extend(self.tags.iter().cloned().map(Item::Tag));
        items.extend(self.hosts.iter().cloned().map(Item::Host));
        items
    }

    /// Whether `item` is ticked; names compare in any case.
    pub(crate) fn contains(&self, item: &Item) -> bool {
        match item {
            Item::All => self.all,
            _ => self.list(item).is_some_and(|(list, name)| {
                list.iter().any(|n| n.to_lowercase() == name.to_lowercase())
            }),
        }
    }

    /// Ticks or unticks `item`. All clears the rest; anything else clears All.
    pub(crate) fn toggle(&mut self, item: Item) {
        if item == Item::All {
            let on = !self.all;
            *self = Selection::default();
            self.all = on;
        } else if self.contains(&item) {
            if let Some((list, name)) = self.list_mut(&item) {
                let name = name.to_lowercase();
                list.retain(|n| n.to_lowercase() != name);
            }
        } else {
            self.all = false;
            self.add(item);
        }
    }

    fn add(&mut self, item: Item) {
        match item {
            Item::All => self.all = true,
            Item::Group(name) => self.groups.push(name),
            Item::Tag(name) => self.tags.push(name),
            Item::Host(name) => self.hosts.push(name),
        }
    }

    fn list<'a>(&'a self, item: &'a Item) -> Option<(&'a Vec<String>, &'a str)> {
        match item {
            Item::All => None,
            Item::Group(name) => Some((&self.groups, name)),
            Item::Tag(name) => Some((&self.tags, name)),
            Item::Host(name) => Some((&self.hosts, name)),
        }
    }

    fn list_mut<'a>(&'a mut self, item: &'a Item) -> Option<(&'a mut Vec<String>, &'a str)> {
        match item {
            Item::All => None,
            Item::Group(name) => Some((&mut self.groups, name)),
            Item::Tag(name) => Some((&mut self.tags, name)),
            Item::Host(name) => Some((&mut self.hosts, name)),
        }
    }
}

/// `text` after `prefix`, matched in any ASCII case, trimmed.
fn after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|head| text[head.len()..].trim())
        .filter(|rest| !rest.is_empty())
}

/// Whether a scope part names this host or group: by id, or by name in
/// any case (as targets match).
fn matches_name(id: &str, name: &str, part: &str) -> bool {
    id == part || name.to_lowercase() == part.to_lowercase()
}

/// What the picker lists and how it reads the scope, from the saved hosts.
#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) hosts: Vec<HostInfo>,
    pub(crate) groups: Vec<HostGroup>,
    pub(crate) levels: Levels,
    /// Each host's address (`user@host:port`), by id, to tell apart hosts
    /// that share a name.
    pub(crate) addresses: std::collections::HashMap<String, String>,
}

/// A row of the menu.
#[derive(Debug, Clone)]
struct Row {
    item: Item,
    label: String,
    /// The host's address, when another host has the same name.
    detail: Option<String>,
    count: usize,
    checked: bool,
    /// Ticked, but names nothing that exists any more.
    missing: bool,
}

impl Catalog {
    /// How the picker names a group: its name, or its id when the name has
    /// a comma (commas separate targets) or another group's name is the
    /// same in any case (the name would match both).
    pub(crate) fn group_target(&self, group: &HostGroup) -> String {
        let lower = group.name.to_lowercase();
        let shared = self
            .groups
            .iter()
            .any(|g| g.id != group.id && g.name.to_lowercase() == lower);
        if shared || group.name.contains(',') {
            group.id.to_string()
        } else {
            group.name.clone()
        }
    }

    /// Whether another host has this host's name, in any case.
    fn name_is_shared(&self, host: &HostInfo) -> bool {
        let lower = host.name.to_lowercase();
        self.hosts
            .iter()
            .any(|h| h.id != host.id && h.name.to_lowercase() == lower)
    }

    /// How the picker names a host, as [`Self::group_target`] a group:
    /// host names needn't be unique.
    fn host_target(&self, host: &HostInfo) -> String {
        if self.name_is_shared(host) || host.name.contains(',') {
            host.id.clone()
        } else {
            host.name.clone()
        }
    }

    /// How many hosts `scope` reaches, at their levels (Off is out).
    pub(crate) fn count(&self, scope: &str) -> usize {
        Target::parse(scope)
            .map(|target| termon_fleet::resolve(&target, &self.hosts, &self.levels).len())
            .unwrap_or(0)
    }

    /// `selection` with each part that names something written the way
    /// its rows are, so rows show ticked whichever way the scope was typed.
    /// A name that matches several shows them all ticked.
    pub(crate) fn canonical(&self, selection: &Selection) -> Selection {
        let mut out = Selection::default();
        for item in selection.items() {
            let matched: Vec<Item> = match &item {
                Item::Group(name) => self
                    .groups
                    .iter()
                    .filter(|g| matches_name(&g.id.to_string(), &g.name, name))
                    .map(|g| Item::Group(self.group_target(g)))
                    .collect(),
                Item::Host(name) => self
                    .hosts
                    .iter()
                    .filter(|h| matches_name(&h.id, &h.name, name))
                    .map(|h| Item::Host(self.host_target(h)))
                    .collect(),
                _ => vec![],
            };
            let items = if matched.is_empty() {
                vec![item]
            } else {
                matched
            };
            for item in items {
                if !out.contains(&item) {
                    out.add(item);
                }
            }
        }
        out
    }

    fn find_group(&self, name: &str) -> Option<&HostGroup> {
        self.groups
            .iter()
            .find(|g| matches_name(&g.id.to_string(), &g.name, name))
    }

    fn find_host(&self, name: &str) -> Option<&HostInfo> {
        self.hosts
            .iter()
            .find(|h| matches_name(&h.id, &h.name, name))
    }

    /// Every tag on a saved host, lower-cased, sorted.
    fn tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = self
            .hosts
            .iter()
            .flat_map(|h| h.tags.iter().map(|t| t.to_lowercase()))
            .collect();
        tags.sort();
        tags.dedup();
        tags
    }

    /// The menu's rows by section (groups, tags, hosts), each with what is
    /// ticked but gone; then All hosts. `query` narrows by name.
    fn rows(&self, selection: &Selection, query: &str) -> Vec<(&'static str, Vec<Row>)> {
        let query = query.trim().to_lowercase();
        let shown = |row: &Row| {
            query.is_empty()
                || row.label.to_lowercase().contains(&query)
                || row
                    .detail
                    .as_ref()
                    .is_some_and(|d| d.to_lowercase().contains(&query))
        };
        let row = |item: Item, label: String, missing: bool| Row {
            detail: None,
            count: if missing {
                0
            } else {
                self.count(&item.target())
            },
            checked: selection.contains(&item),
            item,
            label,
            missing,
        };
        let mut groups = self.groups.clone();
        groups.sort_by_key(|g| g.name.to_lowercase());
        let mut group_rows: Vec<Row> = groups
            .iter()
            .map(|g| row(Item::Group(self.group_target(g)), g.name.clone(), false))
            .collect();
        let tags = self.tags();
        let mut tag_rows: Vec<Row> = tags
            .iter()
            .map(|t| row(Item::Tag(t.clone()), t.clone(), false))
            .collect();
        let mut hosts = self.hosts.clone();
        hosts.sort_by_key(|h| h.name.to_lowercase());
        let mut host_rows: Vec<Row> = hosts
            .iter()
            .map(|h| Row {
                detail: self
                    .name_is_shared(h)
                    .then(|| self.addresses.get(&h.id).cloned())
                    .flatten(),
                ..row(Item::Host(self.host_target(h)), h.name.clone(), false)
            })
            .collect();
        for item in selection.items() {
            match &item {
                Item::Group(name) if self.find_group(name).is_none() => {
                    group_rows.push(row(item.clone(), name.clone(), true))
                }
                Item::Tag(name) if !tags.contains(name) => {
                    tag_rows.push(row(item.clone(), name.clone(), true))
                }
                Item::Host(name) if self.find_host(name).is_none() => {
                    host_rows.push(row(item.clone(), name.clone(), true))
                }
                _ => {}
            }
        }
        let mut sections = Vec::new();
        for (title, rows) in [
            ("Groups", group_rows),
            ("Tags", tag_rows),
            ("Hosts", host_rows),
        ] {
            let rows: Vec<Row> = rows.into_iter().filter(|r| shown(r)).collect();
            if !rows.is_empty() {
                sections.push((title, rows));
            }
        }
        sections.push(("", vec![row(Item::All, "All hosts".into(), false)]));
        sections
    }

    /// The button's text: "Choose hosts", or what is ticked and how many
    /// hosts that reaches.
    pub(crate) fn label(&self, scope: &str) -> String {
        if Selection::parse(scope).is_empty() {
            return "Choose hosts".into();
        }
        let count = self.count(scope);
        format!(
            "Scope: {} · {count} host{}",
            self.names(scope),
            if count == 1 { "" } else { "s" }
        )
    }

    /// What `scope` ticks, by name: "Prod, tag:web, db-01" or "All hosts".
    pub(crate) fn names(&self, scope: &str) -> String {
        Selection::parse(scope)
            .items()
            .into_iter()
            .map(|item| match item {
                Item::All => "All hosts".to_owned(),
                Item::Group(name) => self
                    .find_group(&name)
                    .map(|g| g.name.clone())
                    .unwrap_or(name),
                Item::Tag(name) => format!("tag:{name}"),
                Item::Host(name) => self
                    .find_host(&name)
                    .map(|h| h.name.clone())
                    .unwrap_or(name),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The picker's menu. It reads and writes the page's scope box.
pub(crate) struct ScopeMenu {
    scope: Entity<InputState>,
    search: Entity<InputState>,
    /// The row arrows have moved to, counted over every row shown.
    highlight: usize,
    focus: FocusHandle,
    catalog: Box<dyn Fn(&App) -> Catalog>,
    _subscriptions: Vec<Subscription>,
}

impl ScopeMenu {
    pub(crate) fn new(
        scope: Entity<InputState>,
        catalog: impl Fn(&App) -> Catalog + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let subscriptions = vec![
            cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    this.highlight = 0;
                    cx.notify();
                }
            }),
            cx.observe(&scope, |_, _, cx| cx.notify()),
        ];
        Self {
            scope,
            search,
            highlight: 0,
            focus: cx.focus_handle(),
            catalog: Box::new(catalog),
            _subscriptions: subscriptions,
        }
    }

    /// The menu just opened: from the top, with no search.
    pub(crate) fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.highlight = 0;
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
    }

    #[cfg(test)]
    pub(crate) fn search_for_test(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search.update(cx, |search, cx| {
            search.set_value(text.to_owned(), window, cx)
        });
        cx.notify();
    }

    fn selection(&self, catalog: &Catalog, cx: &App) -> Selection {
        catalog.canonical(&Selection::parse(self.scope.read(cx).value().as_ref()))
    }

    fn toggle(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let catalog = (self.catalog)(cx);
        let mut selection = self.selection(&catalog, cx);
        selection.toggle(item);
        let text = selection.to_scope();
        self.scope
            .update(cx, |scope, cx| scope.set_value(text.clone(), window, cx));
        // Saved with each tick, so quitting with the menu open keeps it.
        crate::settings::change(move |s| s.agent.fleet_scope = text, window, cx);
        cx.notify();
    }

    fn flat_rows(&self, cx: &App) -> Vec<(&'static str, Vec<Row>)> {
        let catalog = (self.catalog)(cx);
        let selection = self.selection(&catalog, cx);
        catalog.rows(&selection, self.search.read(cx).value().as_ref())
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let rows: Vec<Item> = self
            .flat_rows(cx)
            .into_iter()
            .flat_map(|(_, rows)| rows.into_iter().map(|r| r.item))
            .collect();
        let last = rows.len().saturating_sub(1);
        match event.keystroke.key.as_str() {
            "down" => self.highlight = (self.highlight + 1).min(last),
            "up" => self.highlight = self.highlight.saturating_sub(1),
            // Space types in the search box; elsewhere it ticks.
            "space" if self.focus.is_focused(window) => {
                if let Some(item) = rows.get(self.highlight.min(last)).cloned() {
                    self.toggle(item, window, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Focusable for ScopeMenu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ScopeMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        let sections = self.flat_rows(cx);
        let mut index = 0;
        let highlight = self.highlight;
        // Sections scroll; All hosts (the untitled one) stays in view below.
        let (mut scrolled, mut pinned): (Vec<AnyElement>, Vec<AnyElement>) = (vec![], vec![]);
        for (title, rows) in sections {
            let into = if title.is_empty() {
                &mut pinned
            } else {
                &mut scrolled
            };
            into.push(if title.is_empty() {
                div().h(px(1.)).my_1().bg(c.divider).into_any_element()
            } else {
                div()
                    .px_2()
                    .pt_1()
                    .text_xs()
                    .text_color(c.muted)
                    .child(title)
                    .into_any_element()
            });
            for row in rows {
                let target = row.item.target();
                let id = match row.item {
                    Item::All => "fleet-scope-all".to_owned(),
                    _ => format!("fleet-scope-item-{target}"),
                };
                let active = index == highlight;
                index += 1;
                let item = row.item.clone();
                into.push(
                    h_flex()
                        .id(SharedString::from(id))
                        .test_support()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(RADIUS_SM)
                        .text_sm()
                        .cursor_pointer()
                        .when(active, |this| this.bg(c.veil))
                        .hover(|this| this.bg(c.veil))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle(item.clone(), window, cx)
                        }))
                        .child(
                            div()
                                .flex_none()
                                .size(px(14.))
                                .rounded(px(3.))
                                .border_1()
                                .border_color(c.border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(row.checked, |this| {
                                    this.child(Icon::new(IconName::Check).xsmall().text_color(c.fg))
                                }),
                        )
                        .child({
                            let label = div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_color(if row.missing { c.muted } else { c.fg })
                                .child(row.label)
                                .when_some(row.detail, |this, detail| {
                                    this.child(
                                        div().ml_2().text_xs().text_color(c.muted).child(detail),
                                    )
                                });
                            if row.missing {
                                label
                                    .line_through()
                                    .id(SharedString::from(format!("fleet-scope-missing-{target}")))
                                    .test_support()
                                    .into_any_element()
                            } else {
                                label.into_any_element()
                            }
                        })
                        .child(div().flex_none().text_xs().text_color(c.muted).child(
                            if row.missing {
                                "missing".to_owned()
                            } else {
                                row.count.to_string()
                            },
                        ))
                        .into_any_element(),
                );
            }
        }
        v_flex()
            .id("fleet-scope-menu")
            .test_support()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .w(px(280.))
            .gap_1()
            .child(Input::new(&self.search).small())
            .child(
                div()
                    .id("fleet-scope-rows")
                    .max_h(rems(28.))
                    .overflow_y_scrollbar()
                    .child(v_flex().gap_0p5().children(scrolled)),
            )
            .children(pinned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_round_trips() {
        let text = "group:Prod, tag:web, host:db";
        assert_eq!(Selection::parse(text).to_scope(), text);
        assert_eq!(Selection::parse("all").to_scope(), "all");
        let empty = Selection::parse("");
        assert!(empty.is_empty());
        assert_eq!(empty.to_scope(), "");
        // Bare names are hosts; prefixes in any case.
        assert_eq!(
            Selection::parse("db-01, GROUP:Prod").to_scope(),
            "group:Prod, host:db-01"
        );
    }

    #[test]
    fn ticking_all_clears_the_rest_and_back() {
        let mut selection = Selection::parse("group:Prod, tag:web");
        selection.toggle(Item::All);
        assert_eq!(selection.to_scope(), "all");
        selection.toggle(Item::Host("db".into()));
        assert_eq!(selection.to_scope(), "host:db");
        selection.toggle(Item::Host("db".into()));
        assert!(selection.is_empty());
        assert!(!selection.contains(&Item::All));
    }

    fn info(id: &str, name: &str, group: Option<&HostGroup>) -> HostInfo {
        HostInfo {
            id: id.into(),
            name: name.into(),
            tags: vec![],
            group: group.map(|g| termon_fleet::HostGroupInfo {
                id: g.id.to_string(),
                name: g.name.clone(),
            }),
        }
    }

    #[test]
    fn ticking_one_of_two_same_named_hosts_scopes_only_it() {
        let catalog = Catalog {
            hosts: vec![
                info("h1", "web", None),
                info("h2", "WEB", None),
                info("h3", "db", None),
            ],
            groups: vec![],
            ..Catalog::default()
        };
        let rows = catalog.rows(&Selection::default(), "");
        let hosts: Vec<Item> = rows
            .iter()
            .find(|(title, _)| *title == "Hosts")
            .unwrap()
            .1
            .iter()
            .map(|r| r.item.clone())
            .collect();
        assert!(hosts.contains(&Item::Host("h1".into())), "{hosts:?}");
        assert!(hosts.contains(&Item::Host("h2".into())));
        assert!(
            hosts.contains(&Item::Host("db".into())),
            "unique names stay readable"
        );
        let mut selection = Selection::default();
        selection.toggle(Item::Host("h1".into()));
        assert_eq!(catalog.count(&selection.to_scope()), 1);
        // A typed name that means both shows both ticked, so either can go.
        let typed = catalog.canonical(&Selection::parse("host:web"));
        assert!(typed.contains(&Item::Host("h1".into())));
        assert!(typed.contains(&Item::Host("h2".into())));
    }

    #[test]
    fn same_named_hosts_show_their_addresses() {
        let catalog = Catalog {
            hosts: vec![
                info("h1", "web", None),
                info("h2", "web", None),
                info("h3", "db", None),
            ],
            addresses: [
                ("h1", "a.example.com"),
                ("h2", "b.example.com"),
                ("h3", "c.example.com"),
            ]
            .into_iter()
            .map(|(id, address)| (id.to_owned(), address.to_owned()))
            .collect(),
            ..Catalog::default()
        };
        let rows = catalog.rows(&Selection::default(), "");
        let hosts: Vec<(String, Option<String>)> = rows
            .iter()
            .find(|(title, _)| *title == "Hosts")
            .unwrap()
            .1
            .iter()
            .map(|r| (r.label.clone(), r.detail.clone()))
            .collect();
        assert!(
            hosts.contains(&("web".into(), Some("a.example.com".into()))),
            "{hosts:?}"
        );
        assert!(hosts.contains(&("web".into(), Some("b.example.com".into()))));
        assert!(
            hosts.contains(&("db".into(), None)),
            "a unique name needs no address"
        );
        // Search finds a host by its address too.
        let found = catalog.rows(&Selection::default(), "b.example");
        assert_eq!(found[0].1.len(), 1);
    }

    #[test]
    fn groups_differing_only_in_case_are_stored_by_id() {
        let upper = HostGroup {
            id: GroupId::new(),
            name: "Ünits".into(),
        };
        let lower = HostGroup {
            id: GroupId::new(),
            name: "ünits".into(),
        };
        let catalog = Catalog {
            hosts: vec![info("h1", "a", Some(&upper)), info("h2", "b", Some(&lower))],
            groups: vec![upper.clone(), lower.clone()],
            ..Catalog::default()
        };
        assert_eq!(catalog.group_target(&upper), upper.id.to_string());
        let mut selection = Selection::default();
        selection.toggle(Item::Group(catalog.group_target(&upper)));
        assert_eq!(catalog.count(&selection.to_scope()), 1);
        assert_eq!(
            catalog.label(&selection.to_scope()),
            "Scope: Ünits · 1 host"
        );
    }

    #[test]
    fn a_group_with_a_comma_is_stored_by_id() {
        let plain = HostGroup {
            id: GroupId::new(),
            name: "Prod".into(),
        };
        let catalog = Catalog {
            hosts: vec![],
            groups: vec![],
            ..Catalog::default()
        };
        assert_eq!(catalog.group_target(&plain), "Prod");
        let comma = HostGroup {
            id: GroupId::new(),
            name: "a,b".into(),
        };
        assert_eq!(catalog.group_target(&comma), comma.id.to_string());
        let mut selection = Selection::default();
        selection.toggle(Item::Group(catalog.group_target(&comma)));
        assert_eq!(
            Selection::parse(&selection.to_scope()),
            selection,
            "round-trips through scope text"
        );
    }
}
