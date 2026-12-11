//! Small styling helpers of the Warp Desktop design system. Each returns a
//! plain GPUI element to keep building on; behaviour (clicks, focus) stays
//! with the caller.

#![allow(dead_code)] // The kit is the contract; not every helper is used yet.

use gpui_kit::component::{Icon, input::Input};
use gpui_kit::{
    App, BoxShadow, Div, ElementId, Entity, InteractiveElement as _, ParentElement as _,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, div, point, px,
};

use super::colors::{DesignColors, colors, mix};
use super::tokens::*;

/// No shadow: the default for sidebar, cards, inputs and panels.
pub(crate) fn shadow_none() -> Vec<BoxShadow> {
    Vec::new()
}

/// A 1px ring in the border colour, for the active sidebar row and anything
/// that can't take a border.
pub(crate) fn shadow_ring(c: &DesignColors) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: c.border,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.),
        inset: false,
    }]
}

/// Only for floating layers: menus, the palette, popovers, tooltips.
pub(crate) fn shadow_raised(c: &DesignColors) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: c.shadow_color,
        offset: point(px(0.), px(5.)),
        blur_radius: px(15.),
        spread_radius: px(0.),
        inset: false,
    }]
}

/// Keyboard focus for buttons, sidebar rows and tabs.
pub(crate) fn shadow_focus(c: &DesignColors) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: c.focus_ring,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: false,
    }]
}

/// `top` (translucent) painted over `base`, as one opaque colour.
pub(crate) fn layer(base: gpui_kit::Hsla, top: gpui_kit::Hsla) -> gpui_kit::Hsla {
    mix(base, top.opacity(1.), top.a)
}

/// 12px uppercase muted label. (This GPUI has no letter-spacing, so the
/// design's 2.4px tracking is left out.)
pub(crate) fn section_label(text: impl Into<SharedString>, cx: &App) -> Div {
    let text: SharedString = text.into();
    div()
        .text_size(TEXT_LABEL)
        .text_color(colors(cx).muted)
        .child(SharedString::from(text.to_uppercase()))
}

/// The primary call to action: accent fill, pill shape, no border.
pub(crate) fn pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let c = colors(cx);
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap(SPACE_2)
        .py(px(10.))
        .px(SPACE_5)
        .rounded(RADIUS_CTA)
        .bg(c.accent)
        .text_color(c.accent_on)
        .text_size(TEXT_BUTTON)
        .font_weight(WEIGHT_MEDIUM)
        .cursor_pointer()
        .hover(move |s| s.bg(c.accent_hover).text_color(c.fg))
        .active(move |s| s.bg(c.accent_active))
        .focus_visible(move |s| s.shadow(shadow_focus(&c)))
        .child(label.into())
}

/// Text-only button: secondary text that brightens on hover.
pub(crate) fn ghost_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let c = colors(cx);
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_color(c.fg_2)
        .cursor_pointer()
        .hover(move |s| s.text_color(c.fg))
        .focus_visible(move |s| s.shadow(shadow_focus(&c)))
        .child(label.into())
}

/// A 32px square icon button.
pub(crate) fn icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    cx: &App,
) -> Stateful<Div> {
    let c = colors(cx);
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(32.))
        .rounded(RADIUS_SM)
        .text_color(c.fg_2)
        .cursor_pointer()
        .hover(move |s| s.bg(c.veil).text_color(c.fg))
        .focus_visible(move |s| s.shadow(shadow_focus(&c)))
        .child(icon.into())
}

/// GPUI Kit's text field in the design's style: surface fill, hairline
/// border, 6px radius; focus turns the border secondary-text coloured (the
/// theme's `ring`), with no glow.
pub(crate) fn text_input(
    state: &Entity<gpui_kit::component::input::InputState>,
    cx: &App,
) -> Input {
    use gpui_kit::component::FocusableExt as _;
    let c = colors(cx);
    Input::new(state)
        .focus_ring(false)
        .bg(c.surface)
        .border_color(c.border)
        .rounded(RADIUS_SM)
}

/// Host and feature cards: surface fill, hairline border, no shadow. Hover
/// lays the veil over the fill and lifts the border.
pub(crate) fn card(cx: &App) -> Div {
    let c = colors(cx);
    let hover_fill = layer(c.surface, c.veil);
    let hover_border = c.fg_2.opacity(0.5);
    div()
        .bg(c.surface)
        .border_1()
        .border_color(c.border)
        .rounded(RADIUS_MD)
        .p(SPACE_4)
        .hover(move |s| s.bg(hover_fill).border_color(hover_border))
}

/// A title-bar tab. Active: veil fill and primary text; no hue, no border.
pub(crate) fn tab(id: impl Into<ElementId>, active: bool, cx: &App) -> Stateful<Div> {
    let c = colors(cx);
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .px(SPACE_2)
        .rounded(RADIUS_SM)
        .text_size(TEXT_CAPTION)
        .cursor_pointer()
        .text_color(if active { c.fg } else { c.fg_2 })
        .when_active(active, c.veil)
        .hover(move |s| s.bg(c.veil).text_color(c.fg))
        .focus_visible(move |s| s.shadow(shadow_focus(&c)))
}

/// Floating layers (menus, the palette, popovers): the only real shadow.
pub(crate) fn menu_surface(cx: &App) -> Div {
    let c = colors(cx);
    div()
        .bg(c.surface)
        .border_1()
        .border_color(c.border)
        .rounded(RADIUS_LG)
        .shadow(shadow_raised(&c))
}

/// A horizontal hairline with 8px above and below.
pub(crate) fn divider(cx: &App) -> Div {
    div()
        .flex_none()
        .h(px(1.))
        .my(SPACE_2)
        .bg(colors(cx).border)
}

trait WhenActive {
    fn when_active(self, active: bool, fill: gpui_kit::Hsla) -> Self;
}

impl WhenActive for Stateful<Div> {
    fn when_active(self, active: bool, fill: gpui_kit::Hsla) -> Self {
        if active { self.bg(fill) } else { self }
    }
}
