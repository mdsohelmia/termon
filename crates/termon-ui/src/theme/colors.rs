//! The Warp Desktop palette: warm near-black, cream text, almost no colour.
//!
//! GPUI Kit's `ThemeColor` stays the one theme model; this maps the design
//! system's roles onto it. With Warm Dark (the house theme) every role is the
//! exact design value. Other themes derive the same roles from their own
//! background and foreground, so the chrome stays hue-free in all of them.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Hsla, Rgba, rgb, rgba};

/// Strength of hairlines, as alpha of the foreground over the background.
const BORDER_ALPHA: f32 = 0.12;
const DIVIDER_ALPHA: f32 = 0.07;
/// GPUI Kit's input and button outlines: a touch firmer than a card's edge,
/// so a field still reads as a field.
pub(crate) const INPUT_BORDER_ALPHA: f32 = 0.16;

/// Least contrast each text role keeps, over both the background and the
/// surface (cards, sidebar), whatever the theme: secondary text 7:1, muted
/// text 4.5:1 (WCAG AA for body text), decoration 3:1.
pub(crate) const MIN_FG_2_CONTRAST: f32 = 7.0;
pub(crate) const MIN_MUTED_CONTRAST: f32 = 4.5;
pub(crate) const MIN_META_CONTRAST: f32 = 3.0;

/// The theme the design values belong to.
pub(crate) const HOUSE_DARK: &str = "Warm Dark";

/// Design roles, resolved for the active theme.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // Every role is part of the palette, used or not yet.
pub(crate) struct DesignColors {
    /// App and window background.
    pub bg: Hsla,
    /// Sidebar, cards, inputs, panels.
    pub surface: Hsla,
    /// Primary text (never pure white).
    pub fg: Hsla,
    /// Secondary text; sidebar rows at rest.
    pub fg_2: Hsla,
    /// Labels, counts, placeholders, status.
    pub muted: Hsla,
    /// Decoration only: fails contrast for small text.
    pub meta: Hsla,
    /// Every hairline edge: about 12% of the foreground over the background,
    /// so it's felt more than seen. Cards, inputs, popovers, the active tab.
    pub border: Hsla,
    /// Softer still (about 7%): structural separators between regions that
    /// share a background. Where the background already changes, use no line.
    pub divider: Hsla,
    /// Hover and selected fill.
    pub veil: Hsla,
    /// Pill button fill and its states.
    pub accent: Hsla,
    pub accent_on: Hsla,
    pub accent_hover: Hsla,
    pub accent_active: Hsla,
    pub focus_ring: Hsla,
    /// The one coloured mark of the chrome: the active tab's underline and
    /// the active rail cell's ring. Cream in the house themes, the theme's
    /// accent (its focus ring, opaque) elsewhere.
    pub highlight: Hsla,
    pub shadow_color: Hsla,
    /// States only.
    pub success: Hsla,
    pub warn: Hsla,
    pub danger: Hsla,
}

impl DesignColors {
    /// The design values, exactly.
    pub(crate) fn warm_dark() -> Self {
        Self {
            bg: rgb(0x161412).into(),
            surface: rgb(0x1f1d1b).into(),
            fg: rgb(0xfaf9f6).into(),
            fg_2: rgb(0xafaeac).into(),
            muted: rgb(0x868584).into(),
            meta: rgb(0x666469).into(),
            border: rgba(0xe2e2e21f).into(),
            divider: rgba(0xe2e2e212).into(),
            veil: rgba(0xffffff0a).into(),
            accent: rgb(0x353534).into(),
            accent_on: rgb(0xafaeac).into(),
            accent_hover: rgb(0x454545).into(),
            accent_active: rgb(0x2c2c2b).into(),
            focus_ring: rgba(0xfaf9f680).into(),
            highlight: rgb(0xfaf9f6).into(),
            shadow_color: rgba(0x00000033).into(),
            success: rgb(0x16a34a).into(),
            warn: rgb(0xeab308).into(),
            danger: rgb(0xdc2626).into(),
        }
    }

    /// The same roles for any theme, as mixes of its background and
    /// foreground. The mix amounts come within a few steps of the design values
    /// when applied to Warm Dark's background and foreground; text roles then
    /// lean further toward the foreground where a softer theme (a dim
    /// foreground, a light background) would leave them too faint to read.
    fn derived(cx: &App) -> Self {
        let theme = cx.theme();
        let (bg, fg) = (theme.background, theme.foreground);
        let toward_fg = |amount: f32| mix(bg, fg, amount);
        let surface = toward_fg(0.04);
        let text = |amount: f32, min: f32| legible_text(bg, surface, fg, amount, min);
        Self {
            bg,
            surface,
            fg,
            fg_2: text(0.68, MIN_FG_2_CONTRAST),
            muted: text(0.49, MIN_MUTED_CONTRAST),
            meta: text(0.35, MIN_META_CONTRAST),
            border: fg.opacity(BORDER_ALPHA),
            divider: fg.opacity(DIVIDER_ALPHA),
            veil: fg.opacity(0.04),
            accent: toward_fg(0.13),
            accent_on: toward_fg(0.68),
            accent_hover: toward_fg(0.21),
            accent_active: toward_fg(0.10),
            focus_ring: fg.opacity(0.5),
            highlight: theme.ring.alpha(1.),
            shadow_color: rgba(0x00000033).into(),
            success: theme.success,
            warn: theme.warning,
            danger: theme.danger,
        }
    }
}

/// The design roles for the active theme.
pub(crate) fn colors(cx: &App) -> DesignColors {
    if cx.theme().theme_name().as_ref() == HOUSE_DARK {
        DesignColors::warm_dark()
    } else {
        DesignColors::derived(cx)
    }
}

/// `bg` with `amount` of `fg` mixed in, raised in steps until it keeps
/// `min` contrast over both `bg` and `surface`, or reaches `fg`.
fn legible_text(bg: Hsla, surface: Hsla, fg: Hsla, mut amount: f32, min: f32) -> Hsla {
    let readable = |color: Hsla| {
        super::contrast_over(color, bg) >= min && super::contrast_over(color, surface) >= min
    };
    let mut color = mix(bg, fg, amount);
    while !readable(color) && amount < 1. {
        amount = (amount + 0.02).min(1.);
        color = mix(bg, fg, amount);
    }
    color
}

/// `a` with `amount` (0–1) of `b` mixed in, in sRGB.
pub(crate) fn mix(a: Hsla, b: Hsla, amount: f32) -> Hsla {
    let (a, b): (Rgba, Rgba) = (a.into(), b.into());
    let t = amount.clamp(0., 1.);
    let lerp = |x: f32, y: f32| x + (y - x) * t;
    Rgba {
        r: lerp(a.r, b.r),
        g: lerp(a.g, b.g),
        b: lerp(a.b, b.b),
        a: lerp(a.a, b.a),
    }
    .into()
}
