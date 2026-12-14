//! The Termon theme layer.
//!
//! GPUI Kit owns the theme model and semantic tokens. Termon adds bundled
//! theme families and maps its persisted [`AppearanceSettings`] onto
//! GPUI Kit's light/dark theme slots.

pub(crate) mod colors;
pub(crate) mod components;
pub(crate) mod file;
mod import;
pub(crate) mod motion;
pub(crate) mod tokens;

use std::collections::HashMap;

use anyhow::{Context as _, Result};
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode, ThemeRegistry};
use gpui_kit::{App, Global, Hsla, SharedString, Window};
use std::rc::Rc;
use termon_settings::{AppearanceSettings, ThemePreference};

pub(crate) use import::{import_files, load_user_themes, register, user_themes_dir};

/// Fonts of the house style, embedded so they render the same on every machine
/// (SIL Open Font License 1.1; see `assets/fonts/LICENSE-*`). Termon's own
/// themes and the extras name them; GPUI Kit's keep the system fonts.
const BUNDLED_FONTS: [&[u8]; 4] = [
    include_bytes!("../../../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../../../assets/fonts/GeistMono-Regular.ttf"),
    include_bytes!("../../../../assets/fonts/GeistMono-Medium.ttf"),
];

/// Theme files bundled with Termon, all in Termon's own format (see
/// `assets/themes/README.md` for where each comes from).
macro_rules! bundled_themes {
    ($($path:literal),* $(,)?) => {
        pub(crate) const BUNDLED_THEMES: &[(&str, &str)] = &[
            $(($path, include_str!(concat!("../../../../assets/themes/", $path, ".json")))),*
        ];
    };
}

bundled_themes!(
    // The defaults: Termon Dark and Termon Light.
    "termon",
    // The earlier house style: warm near-black, cream text, monochrome.
    "warm",
    "tokyonight",
    "catppuccin",
    "gruvbox",
    "solarized",
    "extra/warp_dark",
    "extra/warp_light",
    "extra/dracula",
    "extra/cyber_wave",
    "extra/dark_city",
    "extra/willow_dream",
    "extra/snowy",
    "extra/nord",
    "extra/one_dark",
    "extra/kanagawa",
    "extra/everforest_hard",
    "extra/everforest_light",
    "extra/github_dark",
    "extra/github_light",
    "extra/monokai_pro",
    "extra/night_owl",
    "extra/synthwave_84",
    "extra/vitesse_dark",
    "extra/ayu_mirage",
);

pub(crate) fn init(cx: &mut App) -> Result<()> {
    cx.text_system()
        .add_fonts(
            BUNDLED_FONTS
                .iter()
                .map(|bytes| std::borrow::Cow::Borrowed(*bytes))
                .collect(),
        )
        .context("bundled fonts are invalid")?;
    cx.set_global(TerminalPalettes::default());
    for (path, json) in BUNDLED_THEMES {
        let theme = file::parse(json)
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("bundled theme {path} is invalid"))?;
        load(&theme, cx).with_context(|| format!("bundled theme {path} didn’t load"))?;
    }
    Ok(())
}

/// Registers a checked theme file and keeps its terminal colours.
pub(crate) fn load(theme: &file::ThemeFile, cx: &mut App) -> Result<()> {
    ThemeRegistry::global_mut(cx).load_themes_from_str(&theme.json)?;
    let palettes = &mut cx.default_global::<TerminalPalettes>().0;
    for entry in &theme.themes {
        match &entry.terminal {
            Some(palette) => palettes.insert(entry.name.clone(), palette.clone()),
            // A reloaded theme without the block drops the old colours.
            None => palettes.remove(&entry.name),
        };
    }
    Ok(())
}

/// Terminal colours that theme files give, by theme name.
#[derive(Default)]
struct TerminalPalettes(HashMap<String, termon_terminal::Palette>);

impl Global for TerminalPalettes {}

/// Least contrast a derived ANSI color keeps with the terminal background.
pub(crate) const MIN_TERMINAL_CONTRAST: f32 = 3.0;

/// The terminal colors for the active theme: its file's own, otherwise
/// derived from the theme's UI colors.
pub(crate) fn terminal_palette(cx: &App) -> termon_terminal::Palette {
    let theme = cx.theme();
    let name = if theme.mode.is_dark() {
        &theme.dark_theme.name
    } else {
        &theme.light_theme.name
    };
    if let Some(palette) = cx
        .try_global::<TerminalPalettes>()
        .and_then(|palettes| palettes.0.get(name.as_ref()))
    {
        return palette.clone();
    }
    let bg = rgb(theme.background, None);
    let fg = rgb(theme.foreground, Some(bg));
    // Theme status colors are tuned for fills; lean each toward the
    // foreground until it reads as text (3:1) on the terminal background.
    let c = |color: Hsla| {
        let mut color = rgb(color, Some(bg));
        for _ in 0..10 {
            if color.contrast(bg) >= MIN_TERMINAL_CONTRAST {
                break;
            }
            color = color.mix(fg, 0.15);
        }
        color
    };
    // GPUI Kit's `*_light` colors are pale fills, not text colors, so the
    // bright variants lean the base colors toward the foreground instead.
    let bright = |color: Hsla| c(color).mix(fg, 0.22);
    termon_terminal::Palette {
        ansi: [
            bg.mix(fg, 0.18),
            c(theme.red),
            c(theme.green),
            c(theme.yellow),
            c(theme.blue),
            c(theme.magenta),
            c(theme.cyan),
            fg.mix(bg, 0.12),
            bg.mix(fg, 0.45),
            bright(theme.red),
            bright(theme.green),
            bright(theme.yellow),
            bright(theme.blue),
            bright(theme.magenta),
            bright(theme.cyan),
            fg,
        ],
        foreground: fg,
        background: bg,
        cursor: fg,
        selection: rgb(theme.selection, Some(bg)),
    }
}

/// Least contrast the focus ring keeps with the background (WCAG's 3:1 for
/// non-text indicators).
pub(crate) const MIN_FOCUS_CONTRAST: f32 = 3.0;

/// `ring`, mixed toward `fg` in steps until it reaches [`MIN_FOCUS_CONTRAST`].
fn legible_ring(mut ring: Hsla, bg: Hsla, fg: Hsla) -> Hsla {
    for _ in 0..10 {
        if contrast_over(ring, bg) >= MIN_FOCUS_CONTRAST {
            break;
        }
        ring = colors::mix(ring, fg, 0.2);
    }
    ring
}

/// Whether two fills differ enough to separate regions without a line.
pub(crate) fn backgrounds_differ(a: Hsla, b: Hsla) -> bool {
    contrast_over(a, b) >= 1.03
}

/// WCAG contrast of `color` (possibly translucent) painted over `bg`.
pub(crate) fn contrast_over(color: Hsla, bg: Hsla) -> f32 {
    let bg = rgb(bg, None);
    rgb(color, Some(bg)).contrast(bg)
}

/// An opaque terminal color, compositing translucent colors over `under`.
fn rgb(color: Hsla, under: Option<termon_terminal::Rgb>) -> termon_terminal::Rgb {
    let c = color.to_rgb();
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    let top = termon_terminal::Rgb::new(byte(c.r), byte(c.g), byte(c.b));
    match under {
        Some(under) if c.a < 1. => under.mix(top, c.a),
        _ => top,
    }
}

/// Theme names available for `mode`, Termon's default first, then
/// alphabetical.
pub(crate) fn theme_names(mode: ThemeMode, cx: &App) -> Vec<SharedString> {
    let registry = ThemeRegistry::global(cx);
    let default: SharedString = match mode {
        ThemeMode::Light => AppearanceSettings::DEFAULT_LIGHT_THEME,
        ThemeMode::Dark => AppearanceSettings::DEFAULT_DARK_THEME,
    }
    .into();
    let mut names = vec![default.clone()];
    let mut others: Vec<SharedString> = registry
        .themes()
        .values()
        .filter(|config| config.mode == mode && config.name != default)
        .map(|config| config.name.clone())
        .collect();
    others.sort();
    names.extend(others);
    names
}

fn find_theme(name: &str, mode: ThemeMode, cx: &App) -> Rc<ThemeConfig> {
    let registry = ThemeRegistry::global(cx);
    registry
        .themes()
        .get(name)
        .filter(|config| config.mode == mode)
        .cloned()
        .or_else(|| {
            let default = match mode {
                ThemeMode::Light => AppearanceSettings::DEFAULT_LIGHT_THEME,
                ThemeMode::Dark => AppearanceSettings::DEFAULT_DARK_THEME,
            };
            registry.themes().get(default).cloned()
        })
        .unwrap_or_else(|| match mode {
            ThemeMode::Light => registry.default_light_theme().clone(),
            ThemeMode::Dark => registry.default_dark_theme().clone(),
        })
}

/// The mode a preference resolves to, given the current window appearance.
pub(crate) fn resolve_mode(
    preference: ThemePreference,
    window: Option<&Window>,
    cx: &App,
) -> ThemeMode {
    match preference {
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::System => window
            .map(|window| window.appearance())
            .unwrap_or_else(|| cx.window_appearance())
            .into(),
    }
}

/// Applies appearance settings to the global theme and refreshes every window.
pub(crate) fn apply(appearance: &AppearanceSettings, window: Option<&Window>, cx: &mut App) {
    let light = find_theme(&appearance.light_theme, ThemeMode::Light, cx);
    let dark = find_theme(&appearance.dark_theme, ThemeMode::Dark, cx);
    let mode = resolve_mode(appearance.theme, window, cx);
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    // `change` reloads the registered theme for `mode` and projects it everywhere.
    Theme::change(mode, None, cx);
    harmonize_kit_theme(cx);
}

/// Gives GPUI Kit's own controls (inputs, buttons, selects, popovers,
/// tables, scrollbars) the design's soft hairlines and radii in place of the
/// theme file's. The focus ring keeps the theme's colour, leaned
/// toward the foreground where it would be too faint to find.
fn harmonize_kit_theme(cx: &mut App) {
    let c = colors::colors(cx);
    Theme::update(cx, |theme| {
        theme.ring = legible_ring(theme.ring, c.bg, c.fg);
        theme.border = c.border;
        theme.input = c.border.alpha(colors::INPUT_BORDER_ALPHA);
        // The sidebar's own fill sets it apart; the status bar is quiet
        // enough to need no edge.
        theme.sidebar_border = gpui_kit::transparent_black();
        theme.status_bar_border = gpui_kit::transparent_black();
        theme.title_bar_border = if backgrounds_differ(theme.title_bar, c.bg) {
            gpui_kit::transparent_black()
        } else {
            c.divider
        };
        theme.table_row_border = c.divider;
        // Secondary text in GPUI Kit's controls (placeholders, labels,
        // inactive tabs) reads as well as the design's own.
        theme.muted_foreground = c.muted;
        theme.description_list_label_foreground = c.muted;
        theme.tab_foreground = c.muted;
        theme.sidebar_foreground = c.fg_2;
        theme.button_foreground = c.fg_2;
        // One radius for controls, one for cards and panels, whatever the
        // theme file says.
        theme.radius = tokens::RADIUS_CONTROL;
        theme.radius_lg = tokens::RADIUS_CARD;
    });
}
