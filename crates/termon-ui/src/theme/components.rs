//! Small styling helpers of the Warp Desktop design system. Each returns a
//! plain GPUI element to keep building on; behaviour (clicks, focus) stays
//! with the caller.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnimationExt as _, App, BoxShadow, Div, ElementId, Entity, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, SharedString, Stateful, Styled as _, div, point,
    prelude::FluentBuilder as _, px,
};

use super::colors::{DesignColors, colors, mix};
use super::motion::{self, Hover};
use super::tokens::*;

/// The box of a panel beside the terminal: `width` wide, or filling the tab
/// when `wide`. Panels lay out their root with it, and the session embeds
/// them as cached views at it; caching doesn't measure the contents, so the
/// two must agree.
pub(crate) fn side_panel_box(wide: bool, width: f32) -> gpui_kit::StyleRefinement {
    let style = gpui_kit::StyleRefinement::default().h_full().min_h_0();
    if wide {
        style.flex_1().w_full()
    } else {
        style.w(px(width)).flex_none()
    }
}

/// A 1px ring in the border colour: marks the selection on something that
/// has no border of its own (the selected group chip).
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

/// GPUI Kit's text field in the design's style: surface fill, the kit's
/// input hairline (a touch firmer than a card's), the control radius; focus
/// turns the border the theme's `ring`, with no glow.
pub(crate) fn text_input(
    state: &Entity<gpui_kit::component::input::InputState>,
    cx: &App,
) -> Input {
    use gpui_kit::component::FocusableExt as _;
    let c = colors(cx);
    Input::new(state)
        .focus_ring(false)
        .bg(c.surface)
        .border_color(cx.theme().input)
        .rounded(RADIUS_CONTROL)
}

/// Host and feature cards: surface fill, hairline border, no shadow, no
/// hover of their own. A clickable card adds [`ease_hover`].
pub(crate) fn card(cx: &App) -> Div {
    let c = colors(cx);
    div()
        .bg(c.surface)
        .border_1()
        .border_color(c.border)
        .rounded(RADIUS_CARD)
        .p(SPACE_4)
}

/// A card's hover: the veil over the fill and a firmer hairline, eased in
/// over [`motion::HOVER`] and out again after the mouse leaves. Add it as the
/// card's first child, so the content paints over it; it lies exactly over
/// the card's 1px border. `key` names the card uniquely. Nothing at rest.
pub(crate) fn hover_overlay(
    key: impl std::fmt::Display,
    phase: Hover,
    cx: &App,
) -> Option<gpui_kit::AnyElement> {
    let c = colors(cx);
    let (direction, entering) = match phase {
        Hover::Rest => return None,
        Hover::Entering => ("in", true),
        Hover::Leaving => ("out", false),
    };
    Some(
        div()
            .absolute()
            .top(px(-1.))
            .left(px(-1.))
            .right(px(-1.))
            .bottom(px(-1.))
            .rounded(RADIUS_CARD)
            .bg(c.veil)
            // Over the card's own hairline, this doubles it (about 22%).
            .border_1()
            .border_color(c.border)
            .with_animation(
                ElementId::Name(format!("{key}-hover-{direction}").into()),
                motion::ease_out_over(motion::HOVER),
                move |overlay, t| overlay.opacity(if entering { t } else { 1. - t }),
            )
            .into_any_element(),
    )
}

/// Group name every title-bar tab carries, so its parts can react to the
/// tab being hovered (the close button shows).
pub(crate) const TAB_GROUP: &str = "title-tab";

/// The fill of a raised element on the title bar: a step lighter than the
/// surface in dark themes, the page background (the lightest fill) in light
/// ones.
pub(crate) fn raised_fill(c: &DesignColors, cx: &App) -> Hsla {
    if cx.theme().mode.is_dark() {
        mix(c.surface, c.fg, 0.06)
    } else {
        c.bg
    }
}

/// The width each of `count` title-bar tabs gets out of `available`, with
/// `gap` between them: an equal share within [`TAB_MIN_WIDTH`] and
/// [`TAB_MAX_WIDTH`]. At the minimum the strip scrolls instead.
pub(crate) fn tab_width(available: Pixels, count: usize, gap: Pixels) -> Pixels {
    let count = count.max(1) as f32;
    let share = (available.as_f32() - gap.as_f32() * (count - 1.)) / count;
    px(share.floor()).clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH)
}

/// A title-bar tab, `width` wide. Active: a lighter fill, primary text and
/// a 2px underline in the theme's accent; no outline. Inactive: flat,
/// secondary text, the veil on hover. Narrow tabs (under
/// [`TAB_ICON_ONLY_BELOW`]) centre their one icon.
pub(crate) fn tab(
    id: impl Into<ElementId>,
    active: bool,
    width: Pixels,
    cx: &App,
) -> Stateful<Div> {
    let c = colors(cx);
    let raised = raised_fill(&c, cx);
    let narrow = width < TAB_ICON_ONLY_BELOW;
    div()
        .id(id)
        .group(TAB_GROUP)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .w(width)
        .h(px(28.))
        .overflow_hidden()
        .map(|this| {
            if narrow {
                this.justify_center()
            } else {
                this.gap(px(6.)).px(SPACE_2)
            }
        })
        .rounded(RADIUS_CONTROL)
        .text_size(TEXT_CAPTION)
        .cursor_pointer()
        .map(|this| {
            if active {
                this.bg(raised).text_color(c.fg).child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left(SPACE_2)
                        .right(SPACE_2)
                        .h(TAB_UNDERLINE)
                        .rounded_full()
                        .bg(c.highlight),
                )
            } else {
                this.text_color(c.fg_2)
                    .hover(move |s| s.bg(c.veil).text_color(c.fg))
            }
        })
        .focus_visible(move |s| s.shadow(shadow_focus(&c)))
}

/// A tab's title: takes the room left and ends in an ellipsis.
pub(crate) fn tab_title(title: impl IntoElement) -> Div {
    div().flex_1().min_w_0().truncate().child(title)
}

/// A tab's close button: always shown on the active tab, otherwise only
/// while the tab is hovered. Hidden by opacity, so it keeps its place and
/// stays hit-testable.
pub(crate) fn tab_close(active: bool, button: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_none()
        .when(!active, |this| {
            this.opacity(0.).group_hover(TAB_GROUP, |s| s.opacity(1.))
        })
        .child(button)
}

/// A narrow tab's one content: its icon, which the close button takes the
/// place of while the tab is hovered.
pub(crate) fn tab_icon_or_close(icon: impl IntoElement, close: impl IntoElement) -> Div {
    let centred = || div().flex().items_center().justify_center();
    centred()
        .relative()
        .flex_none()
        .size(px(20.))
        .child(
            centred()
                .group_hover(TAB_GROUP, |s| s.opacity(0.))
                .child(icon),
        )
        .child(
            centred()
                .absolute()
                .inset_0()
                .opacity(0.)
                .group_hover(TAB_GROUP, |s| s.opacity(1.))
                .child(close),
        )
}

/// A key cap for a shortcut hint: a veil fill, no border, small muted text.
pub(crate) fn key_cap(text: impl IntoElement, cx: &App) -> Div {
    let c = colors(cx);
    div()
        .flex_none()
        .px(px(5.))
        .rounded(RADIUS_XS)
        .bg(c.veil)
        .text_size(TEXT_MICRO)
        .text_color(c.muted)
        .child(text)
}

/// Floating layers (menus, the palette, popovers): the only real shadow,
/// which does the lifting; the edge is the faintest hairline.
pub(crate) fn menu_surface(cx: &App) -> Div {
    let c = colors(cx);
    div()
        .bg(c.surface)
        .border_1()
        .border_color(c.divider)
        .rounded(RADIUS_POPOVER)
        .shadow(shadow_raised(&c))
}

/// A 6px dot in `color`: a live connection, a terminal bell, unsaved changes.
pub(crate) fn status_dot(color: Hsla) -> Div {
    div().flex_none().size(px(6.)).rounded_full().bg(color)
}

/// A horizontal hairline in the soft divider colour, 8px above and below.
pub(crate) fn divider(cx: &App) -> Div {
    div()
        .flex_none()
        .h(px(1.))
        .my(SPACE_2)
        .bg(colors(cx).divider)
}
