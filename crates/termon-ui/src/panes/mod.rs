//! A terminal tab's panes: one session, or several split side by side and
//! above one another. Splits of a pane open another shell on the same
//! connection (`SessionGroup`). Resizing is by dragging the dividers;
//! `⌘⌥` + arrows moves between panes; `⌘⇧↩` zooms one to fill the tab.

use std::collections::HashMap;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ResizablePanelEvent, ResizableState, h_resizable, resizable_panel, v_resizable,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render,
    Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use termon_core::{LayoutNode, SessionGroup, SplitAxis, normalized};
use termon_hosts::HostId;

use crate::sessions::{SessionView, SessionViewEvent};
use crate::theme::colors::colors;

/// Pixels per share handed to new dividers: the group scales them to fit,
/// so only the ratios matter.
const SHARE_PIXELS: f32 = 1000.0;
/// Panes per tab; splitting beyond does nothing.
const MAX_PANES: usize = termon_core::MAX_PANES_PER_TAB;

gpui_kit::actions!(
    panes,
    [
        /// Split the focused pane: a new shell on the same server to its right.
        SplitRight,
        /// Split the focused pane: a new shell below it.
        SplitDown,
        /// Focus the pane to the left.
        FocusLeft,
        /// Focus the pane to the right.
        FocusRight,
        /// Focus the pane above.
        FocusUp,
        /// Focus the pane below.
        FocusDown,
        /// Fill the tab with the focused pane, or bring the others back.
        ZoomPane,
        /// Give every pane in each split the same size.
        EqualizePanes,
    ]
);

pub(crate) const PANES_CONTEXT: &str = "Panes";

pub(crate) fn init(cx: &mut App) {
    let context = Some(PANES_CONTEXT);
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-d", SplitRight, context),
            KeyBinding::new("cmd-shift-d", SplitDown, context),
            KeyBinding::new("cmd-alt-left", FocusLeft, context),
            KeyBinding::new("cmd-alt-right", FocusRight, context),
            KeyBinding::new("cmd-alt-up", FocusUp, context),
            KeyBinding::new("cmd-alt-down", FocusDown, context),
            KeyBinding::new("cmd-shift-enter", ZoomPane, context),
            KeyBinding::new("cmd-ctrl-=", EqualizePanes, context),
        ]);
    } else {
        cx.bind_keys([
            KeyBinding::new("ctrl-shift-d", SplitRight, context),
            KeyBinding::new("ctrl-alt-shift-d", SplitDown, context),
            KeyBinding::new("ctrl-alt-shift-left", FocusLeft, context),
            KeyBinding::new("ctrl-alt-shift-right", FocusRight, context),
            KeyBinding::new("ctrl-alt-shift-up", FocusUp, context),
            KeyBinding::new("ctrl-alt-shift-down", FocusDown, context),
            KeyBinding::new("ctrl-shift-enter", ZoomPane, context),
            KeyBinding::new("ctrl-alt-shift-=", EqualizePanes, context),
        ]);
    }
}

/// Which side of a pane something lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    fn axis(self) -> SplitAxis {
        match self {
            Edge::Left | Edge::Right => SplitAxis::Horizontal,
            Edge::Top | Edge::Bottom => SplitAxis::Vertical,
        }
    }

    fn before(self) -> bool {
        matches!(self, Edge::Left | Edge::Top)
    }
}

pub(crate) enum Node {
    Pane(Entity<SessionView>),
    Split(Split),
}

pub(crate) struct Split {
    axis: SplitAxis,
    children: Vec<Node>,
    /// Each child's share, summing to 1.
    shares: Vec<f32>,
    /// The dividers' state; rebuilt (from `shares`) when children change.
    state: Option<Entity<ResizableState>>,
    _resized: Option<Subscription>,
}

impl Split {
    fn new(axis: SplitAxis, children: Vec<Node>, shares: Vec<f32>) -> Self {
        let shares = if shares.len() == children.len() {
            normalized(&shares)
        } else {
            normalized(&vec![1.0; children.len()])
        };
        Self {
            axis,
            children,
            shares,
            state: None,
            _resized: None,
        }
    }

    fn rebuild(&mut self) {
        self.state = None;
        self._resized = None;
    }
}

impl Node {
    fn panes(&self, out: &mut Vec<Entity<SessionView>>) {
        match self {
            Node::Pane(view) => out.push(view.clone()),
            Node::Split(split) => split.children.iter().for_each(|c| c.panes(out)),
        }
    }

    fn contains(&self, pane: EntityId) -> bool {
        match self {
            Node::Pane(view) => view.entity_id() == pane,
            Node::Split(split) => split.children.iter().any(|c| c.contains(pane)),
        }
    }

    /// Puts `new` beside pane `target`: into its split when that runs the
    /// same way, otherwise in a new split of the two. Returns `new` back if
    /// `target` isn't here.
    fn insert(&mut self, target: EntityId, new: Node, edge: Edge) -> Result<(), Node> {
        match self {
            Node::Pane(view) if view.entity_id() == target => {
                let old =
                    std::mem::replace(self, Node::Split(Split::new(edge.axis(), vec![], vec![])));
                let children = if edge.before() {
                    vec![new, old]
                } else {
                    vec![old, new]
                };
                *self = Node::Split(Split::new(edge.axis(), children, vec![0.5, 0.5]));
                Ok(())
            }
            Node::Pane(_) => Err(new),
            Node::Split(split) => {
                let direct = split
                    .children
                    .iter()
                    .position(|c| matches!(c, Node::Pane(v) if v.entity_id() == target));
                if let (Some(at), true) = (direct, split.axis == edge.axis()) {
                    // Halve the target's share between it and the new pane.
                    let half = split.shares[at] / 2.0;
                    split.shares[at] = half;
                    let at = if edge.before() { at } else { at + 1 };
                    split.children.insert(at, new);
                    split.shares.insert(at, half);
                    split.rebuild();
                    return Ok(());
                }
                let mut new = new;
                for child in &mut split.children {
                    match child.insert(target, new, edge) {
                        Ok(()) => {
                            split.rebuild();
                            return Ok(());
                        }
                        Err(back) => new = back,
                    }
                }
                Err(new)
            }
        }
    }

    /// Takes pane `target` out. `None` when this whole node was it; a split
    /// left with one child becomes that child.
    fn remove(self, target: EntityId) -> Option<Node> {
        match self {
            Node::Pane(view) if view.entity_id() == target => None,
            Node::Pane(view) => Some(Node::Pane(view)),
            Node::Split(mut split) => {
                if !split.children.iter().any(|c| c.contains(target)) {
                    return Some(Node::Split(split));
                }
                let mut children = Vec::new();
                let mut shares = Vec::new();
                for (child, share) in split.children.drain(..).zip(split.shares.drain(..)) {
                    if let Some(kept) = child.remove(target) {
                        children.push(kept);
                        shares.push(share);
                    }
                }
                match children.len() {
                    0 => None,
                    1 => children.pop(),
                    _ => Some(Node::Split(Split::new(split.axis, children, shares))),
                }
            }
        }
    }

    /// Forgets divider states (and their subscriptions), before the node
    /// moves to another tab.
    fn detach(&mut self) {
        if let Node::Split(split) = self {
            split.rebuild();
            split.children.iter_mut().for_each(Node::detach);
        }
    }

    fn equalize(&mut self) {
        if let Node::Split(split) = self {
            split.shares = normalized(&vec![1.0; split.children.len()]);
            split.rebuild();
            split.children.iter_mut().for_each(Node::equalize);
        }
    }

    fn update_shares(&mut self, state: &Entity<ResizableState>, cx: &App) -> bool {
        match self {
            Node::Pane(_) => false,
            Node::Split(split) => {
                if split.state.as_ref() == Some(state) {
                    let sizes: Vec<f32> = state
                        .read(cx)
                        .sizes()
                        .iter()
                        .map(|s| f32::from(*s))
                        .collect();
                    if sizes.len() == split.children.len() {
                        split.shares = normalized(&sizes);
                    }
                    return true;
                }
                split
                    .children
                    .iter_mut()
                    .any(|c| c.update_shares(state, cx))
            }
        }
    }

    fn to_layout(&self, cx: &App) -> LayoutNode {
        match self {
            Node::Pane(view) => {
                let view = view.read(cx);
                LayoutNode::Pane {
                    host: view.host_id(),
                    files_only: view.files_only(),
                }
            }
            Node::Split(split) => LayoutNode::Split {
                axis: split.axis,
                children: split.children.iter().map(|c| c.to_layout(cx)).collect(),
                sizes: split.shares.clone(),
            },
        }
    }

    /// The pane `from` moves to going `edge`-wards: through the nearest split
    /// that runs that way and has a neighbour on that side.
    fn neighbour(&self, from: EntityId, edge: Edge) -> Option<Entity<SessionView>> {
        let Node::Split(split) = self else {
            return None;
        };
        let at = split.children.iter().position(|c| c.contains(from))?;
        if let Some(found) = split.children[at].neighbour(from, edge) {
            return Some(found);
        }
        if split.axis != edge.axis() {
            return None;
        }
        let next = if edge.before() {
            at.checked_sub(1)?
        } else {
            at + 1
        };
        let sibling = split.children.get(next)?;
        // Enter the sibling on the near side.
        let mut panes = Vec::new();
        sibling.panes(&mut panes);
        if edge.before() {
            panes.pop()
        } else {
            panes.into_iter().next()
        }
    }
}

pub(crate) enum TabPanesEvent {
    /// The last pane closed.
    Empty,
    /// A pane changed what its tab shows (title, state, files only), or
    /// the panes or focus changed.
    Changed,
    /// A tab was dropped on `target`'s `edge`: move its panes here.
    Adopt {
        tab: EntityId,
        target: EntityId,
        edge: Edge,
    },
}

/// What a dragged title-bar tab carries.
#[derive(Debug, Clone)]
pub(crate) struct DraggedTab {
    /// The tab's content entity (`TabPanes` or editor).
    pub(crate) id: EntityId,
    /// Only terminal tabs can become a split.
    pub(crate) panes: bool,
    pub(crate) label: gpui_kit::SharedString,
}

/// One terminal tab.
pub(crate) struct TabPanes {
    root: Option<Node>,
    active: Entity<SessionView>,
    zoomed: bool,
    pane_subscriptions: HashMap<EntityId, Vec<Subscription>>,
}

impl EventEmitter<TabPanesEvent> for TabPanes {}

impl Focusable for TabPanes {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.active.read(cx).focus_handle(cx)
    }
}

impl TabPanes {
    pub(crate) fn new(
        view: Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut tab = Self {
            root: Some(Node::Pane(view.clone())),
            active: view.clone(),
            zoomed: false,
            pane_subscriptions: HashMap::new(),
        };
        tab.watch(&view, window, cx);
        tab
    }

    /// A restored tab: its panes are shown, not connected. Panes for the same
    /// host share a connection, as the splits they were.
    pub(crate) fn restore(layout: LayoutNode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut groups: HashMap<HostId, SessionGroup> = HashMap::new();
        let root = Self::build(layout, &mut groups, window, cx);
        let mut panes = Vec::new();
        root.panes(&mut panes);
        let mut tab = Self {
            active: panes[0].clone(),
            root: Some(root),
            zoomed: false,
            pane_subscriptions: HashMap::new(),
        };
        for pane in &panes {
            tab.watch(pane, window, cx);
        }
        tab.sync_stats(cx);
        tab
    }

    fn build(
        layout: LayoutNode,
        groups: &mut HashMap<HostId, SessionGroup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Node {
        match layout {
            LayoutNode::Pane { host, files_only } => {
                let group = groups.entry(host).or_default().clone();
                let view = cx.new(|cx| SessionView::new_in(host, group, false, window, cx));
                if files_only {
                    view.update(cx, |view, cx| view.show_files_only(window, cx));
                }
                Node::Pane(view)
            }
            LayoutNode::Split {
                axis,
                children,
                sizes,
            } => {
                let children = children
                    .into_iter()
                    .map(|child| Self::build(child, groups, window, cx))
                    .collect();
                Node::Split(Split::new(axis, children, sizes))
            }
        }
    }

    fn watch(&mut self, view: &Entity<SessionView>, window: &mut Window, cx: &mut Context<Self>) {
        let id = view.entity_id();
        let focus = view.read(cx).focus_handle_ref().clone();
        let subscriptions = vec![
            cx.subscribe_in(
                view,
                window,
                move |this, view, event, window, cx| match event {
                    SessionViewEvent::Close => this.close_pane(view.entity_id(), window, cx),
                    // Connecting one restored pane connects the tab.
                    SessionViewEvent::Started => {
                        for pane in this.panes() {
                            pane.update(cx, |pane, cx| pane.start(window, cx));
                        }
                    }
                    // Not on every redraw of the pane: output would rebuild
                    // the tab strip and the saved layout.
                    SessionViewEvent::TabChanged => cx.emit(TabPanesEvent::Changed),
                },
            ),
            cx.on_focus_in(&focus, window, {
                let view = view.downgrade();
                move |this, _, cx| {
                    if let Some(view) = view.upgrade()
                        && this.active != view
                    {
                        this.active = view;
                        cx.emit(TabPanesEvent::Changed);
                        cx.notify();
                    }
                }
            }),
        ];
        self.pane_subscriptions.insert(id, subscriptions);
    }

    /// The focused pane (the last one focused).
    pub(crate) fn active(&self) -> &Entity<SessionView> {
        &self.active
    }

    /// Every pane, in order.
    pub(crate) fn panes(&self) -> Vec<Entity<SessionView>> {
        let mut panes = Vec::new();
        if let Some(root) = &self.root {
            root.panes(&mut panes);
        }
        panes
    }

    #[cfg(test)]
    pub(crate) fn is_zoomed(&self) -> bool {
        self.zoomed
    }

    pub(crate) fn to_layout(&self, cx: &App) -> Option<LayoutNode> {
        self.root.as_ref().map(|root| root.to_layout(cx))
    }

    pub(crate) fn focus_pane(
        &mut self,
        pane: &Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active = pane.clone();
        let focus = pane.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// One pane per connection shows (and reads) server stats.
    fn sync_stats(&self, cx: &mut Context<Self>) {
        let mut seen: Vec<SessionGroup> = Vec::new();
        for pane in self.panes() {
            let group = pane.read(cx).group().clone();
            let first = !seen.iter().any(|g| g.same(&group));
            if first {
                seen.push(group);
            }
            pane.update(cx, |view, cx| view.set_stats_shown(first, cx));
        }
    }

    /// A new shell on the focused pane's server and connection, beside it.
    pub(crate) fn split(&mut self, edge: Edge, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes().len() >= MAX_PANES {
            return;
        }
        let source = self.active.read(cx);
        let (host, group, connect) = (source.host_id(), source.group().clone(), !source.is_idle());
        let view = cx.new(|cx| SessionView::new_in(host, group, connect, window, cx));
        self.add(
            Node::Pane(view.clone()),
            self.active.entity_id(),
            edge,
            window,
            cx,
        );
        self.focus_pane(&view, window, cx);
    }

    fn add(
        &mut self,
        mut node: Node,
        target: EntityId,
        edge: Edge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut panes = Vec::new();
        node.panes(&mut panes);
        node.detach();
        let Some(root) = self.root.as_mut() else {
            return;
        };
        if root.insert(target, node, edge).is_err() {
            return;
        }
        for pane in &panes {
            self.watch(pane, window, cx);
        }
        self.zoomed = false;
        self.sync_stats(cx);
        cx.emit(TabPanesEvent::Changed);
        cx.notify();
    }

    /// Moves `other`'s panes (a whole tab) beside `target`.
    pub(crate) fn adopt(
        &mut self,
        other: &Entity<TabPanes>,
        target: EntityId,
        edge: Edge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = other.update(cx, |other, _| {
            other.pane_subscriptions.clear();
            other.root.take()
        }) else {
            return;
        };
        let mut moved = Vec::new();
        node.panes(&mut moved);
        self.add(node, target, edge, window, cx);
        if let Some(first) = moved.first() {
            self.focus_pane(first, window, cx);
        }
    }

    /// Closes pane `id`; its shell ends (the connection stays while other
    /// panes use it).
    pub(crate) fn close_pane(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.take() else {
            return;
        };
        let order = {
            let mut panes = Vec::new();
            root.panes(&mut panes);
            panes
        };
        self.pane_subscriptions.remove(&id);
        self.root = root.remove(id);
        self.zoomed = false;
        let left: Vec<_> = self.panes();
        if left.is_empty() {
            cx.emit(TabPanesEvent::Empty);
            return;
        }
        if self.active.entity_id() == id {
            // The pane before it, or the new first.
            let at = order.iter().position(|p| p.entity_id() == id).unwrap_or(0);
            let next = order[..at]
                .iter()
                .rev()
                .find(|p| left.contains(p))
                .cloned()
                .unwrap_or_else(|| left[0].clone());
            self.focus_pane(&next, window, cx);
        }
        self.sync_stats(cx);
        cx.emit(TabPanesEvent::Changed);
        cx.notify();
    }

    fn move_focus(&mut self, edge: Edge, window: &mut Window, cx: &mut Context<Self>) {
        let target = self
            .root
            .as_ref()
            .and_then(|root| root.neighbour(self.active.entity_id(), edge));
        if let Some(pane) = target {
            self.zoomed = false;
            self.focus_pane(&pane, window, cx);
        }
    }

    fn toggle_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.zoomed = !self.zoomed && self.panes().len() > 1;
        let active = self.active.clone();
        self.focus_pane(&active, window, cx);
    }

    fn equalize(&mut self, cx: &mut Context<Self>) {
        if let Some(root) = self.root.as_mut() {
            root.equalize();
        }
        cx.emit(TabPanesEvent::Changed);
        cx.notify();
    }

    fn render_node(
        &mut self,
        node_path: &mut Vec<usize>,
        many: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Borrow the node at `node_path` mutably for state creation.
        let mut node = self.root.as_mut().expect("rendered with a root");
        for &i in node_path.iter() {
            let Node::Split(split) = node else {
                unreachable!()
            };
            node = &mut split.children[i];
        }
        match node {
            Node::Pane(view) => {
                let view = view.clone();
                self.render_pane(view, many, cx)
            }
            Node::Split(split) => {
                let state = match &split.state {
                    Some(state) => state.clone(),
                    None => {
                        let state = cx.new(|_| ResizableState::default());
                        split._resized = Some(cx.subscribe(
                            &state,
                            |this, state, _: &ResizablePanelEvent, cx| {
                                if let Some(root) = this.root.as_mut() {
                                    root.update_shares(&state, cx);
                                }
                                cx.emit(TabPanesEvent::Changed);
                            },
                        ));
                        split.state = Some(state.clone());
                        state
                    }
                };
                let axis = split.axis;
                let shares = split.shares.clone();
                let id = ("pane-split", state.entity_id().as_u64() as usize);
                let mut group = match axis {
                    SplitAxis::Horizontal => h_resizable(id),
                    SplitAxis::Vertical => v_resizable(id),
                }
                .with_state(&state);
                for (i, share) in shares.iter().enumerate() {
                    node_path.push(i);
                    let child = self.render_node(node_path, many, cx);
                    node_path.pop();
                    group = group.child(
                        resizable_panel()
                            .size(px(share * SHARE_PIXELS))
                            .child(child),
                    );
                }
                group.into_any_element()
            }
        }
    }

    fn render_pane(
        &self,
        view: Entity<SessionView>,
        many: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = colors(cx);
        let id = view.entity_id();
        let active = self.active.entity_id() == id;
        let dragging_tab = cx.has_active_drag();
        div()
            .id(("pane", id.as_u64() as usize))
            .test_support()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .when(many, |this| {
                this.border_1()
                    .border_color(if active { c.accent } else { c.divider })
            })
            .child(view)
            .when(dragging_tab, |this| {
                this.children(
                    [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom]
                        .map(|edge| self.drop_zone(id, edge, cx)),
                )
            })
            .into_any_element()
    }

    /// While a tab is dragged: the four edges of a pane, to drop it as a split.
    fn drop_zone(&self, target: EntityId, edge: Edge, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let name = match edge {
            Edge::Left => "left",
            Edge::Right => "right",
            Edge::Top => "top",
            Edge::Bottom => "bottom",
        };
        let zone = div()
            .id(gpui_kit::SharedString::from(format!(
                "pane-drop-{name}-{}",
                target.as_u64()
            )))
            .test_support()
            .absolute();
        let zone = match edge {
            Edge::Left => zone.left_0().top_0().bottom_0().w_1_4(),
            Edge::Right => zone.right_0().top_0().bottom_0().w_1_4(),
            Edge::Top => zone.top_0().left_1_4().right_1_4().h_1_2(),
            Edge::Bottom => zone.bottom_0().left_1_4().right_1_4().h_1_2(),
        };
        zone.drag_over::<DraggedTab>(move |style, tab, _, _| {
            if tab.panes {
                style.bg(c.accent.opacity(0.25))
            } else {
                style
            }
        })
        .on_drop(cx.listener(move |_, tab: &DraggedTab, _, cx| {
            if tab.panes {
                cx.emit(TabPanesEvent::Adopt {
                    tab: tab.id,
                    target,
                    edge,
                });
            }
        }))
        .into_any_element()
    }
}

impl Render for TabPanes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panes = self.panes();
        let many = panes.len() > 1;
        let content = if self.root.is_none() {
            div().into_any_element()
        } else if self.zoomed {
            self.render_pane(self.active.clone(), false, cx)
        } else {
            self.render_node(&mut Vec::new(), many, cx)
        };
        div()
            .id("tab-panes")
            .test_support()
            .key_context(PANES_CONTEXT)
            .size_full()
            .on_action(
                cx.listener(|this, _: &SplitRight, window, cx| this.split(Edge::Right, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SplitDown, window, cx| this.split(Edge::Bottom, window, cx)),
            )
            .on_action(cx.listener(|this, _: &FocusLeft, window, cx| {
                this.move_focus(Edge::Left, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FocusRight, window, cx| {
                this.move_focus(Edge::Right, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &FocusUp, window, cx| this.move_focus(Edge::Top, window, cx)),
            )
            .on_action(cx.listener(|this, _: &FocusDown, window, cx| {
                this.move_focus(Edge::Bottom, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ZoomPane, window, cx| this.toggle_zoom(window, cx)))
            .on_action(cx.listener(|this, _: &EqualizePanes, _, cx| this.equalize(cx)))
            .child(content)
    }
}
