//! Warp terminal themes (<https://github.com/warpdotdev/themes>) as Termon
//! UI themes.
//!
//! A Warp theme names only a background, a foreground, an accent and sixteen
//! terminal colors. The full set of UI tokens is derived from those, keeping
//! Termon's typography, radii and soft borders so every theme still looks
//! like Termon. Background images are ignored, and a gradient is reduced to
//! a single color.
//!
//! Theme files are untrusted input: size is capped, parsing is panic-free
//! (`serde-saphyr`), and every color is validated.

use serde::Deserialize;
use serde_json::{Map, Value, json};

/// Largest accepted theme file; real ones are under 1 KiB.
pub(crate) const MAX_THEME_BYTES: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(untagged)]
enum Paint {
    Solid(String),
    Vertical { top: String, bottom: String },
    Horizontal { left: String, right: String },
}

#[derive(Deserialize)]
struct Ansi {
    black: String,
    red: String,
    green: String,
    yellow: String,
    blue: String,
    magenta: String,
    cyan: String,
    white: String,
}

#[derive(Deserialize)]
struct TerminalColors {
    normal: Ansi,
    bright: Ansi,
}

#[derive(Deserialize)]
struct WarpTheme {
    name: Option<String>,
    background: Paint,
    accent: Paint,
    foreground: String,
    details: Option<String>,
    terminal_colors: TerminalColors,
}

/// An RGB color, components in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rgb(f32, f32, f32);

impl Rgb {
    fn parse(value: &str) -> Result<Self, String> {
        let hex = value.trim().trim_start_matches('#');
        let channel =
            |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map(|v| f32::from(v) / 255.);
        let expand = |c: char| c.to_digit(16).map(|v| (v * 17) as f32 / 255.);
        let ascii_hex = hex.chars().all(|c| c.is_ascii_hexdigit());
        match hex.len() {
            // Alpha, if present, is dropped: Warp's colors are opaque in practice.
            6 | 8 if ascii_hex => Ok(Rgb(
                channel(0).map_err(|_| bad(value))?,
                channel(2).map_err(|_| bad(value))?,
                channel(4).map_err(|_| bad(value))?,
            )),
            3 if ascii_hex => {
                let mut c = hex.chars().filter_map(expand);
                match (c.next(), c.next(), c.next()) {
                    (Some(r), Some(g), Some(b)) => Ok(Rgb(r, g, b)),
                    _ => Err(bad(value)),
                }
            }
            _ => Err(bad(value)),
        }
    }

    fn mix(self, other: Rgb, t: f32) -> Rgb {
        Rgb(
            self.0 + (other.0 - self.0) * t,
            self.1 + (other.1 - self.1) * t,
            self.2 + (other.2 - self.2) * t,
        )
    }

    /// WCAG relative luminance.
    fn luminance(self) -> f32 {
        let lin = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.0) + 0.7152 * lin(self.1) + 0.0722 * lin(self.2)
    }

    fn hex(self) -> String {
        let byte = |c: f32| (c.clamp(0., 1.) * 255.).round() as u8;
        format!(
            "#{:02x}{:02x}{:02x}",
            byte(self.0),
            byte(self.1),
            byte(self.2)
        )
    }

    /// `#rrggbbaa` with `alpha` in `0..=255`.
    fn alpha(self, alpha: u8) -> String {
        format!("{}{alpha:02x}", self.hex())
    }
}

fn bad(value: &str) -> String {
    format!("“{value}” isn’t a hex color")
}

const BLACK: Rgb = Rgb(0., 0., 0.);
const WHITE: Rgb = Rgb(1., 1., 1.);

impl Paint {
    /// A gradient becomes its midpoint; the UI has no gradient surfaces.
    fn color(&self) -> Result<Rgb, String> {
        match self {
            Paint::Solid(color) => Rgb::parse(color),
            Paint::Vertical { top: a, bottom: b } | Paint::Horizontal { left: a, right: b } => {
                Ok(Rgb::parse(a)?.mix(Rgb::parse(b)?, 0.5))
            }
        }
    }
}

/// Text color that reads on `background`.
fn on(background: Rgb) -> Rgb {
    if background.luminance() > 0.45 {
        BLACK.mix(background, 0.1)
    } else {
        WHITE
    }
}

/// A converted theme, ready for `ThemeRegistry::load_themes_from_str`.
#[derive(Debug)]
pub(crate) struct Converted {
    pub(crate) name: String,
    pub(crate) dark: bool,
    pub(crate) json: String,
    /// The theme's own terminal colors, used as-is by session tabs.
    pub(crate) terminal: termon_terminal::Palette,
}

/// `cyber_wave` → `Cyber Wave`, with a few brand spellings.
pub(crate) fn display_name(stem: &str) -> String {
    stem.split(['_', '-', ' '])
        .filter(|word| !word.is_empty())
        .map(|word| match word.to_lowercase().as_str() {
            "github" => "GitHub".to_string(),
            "vscode" => "VS Code".to_string(),
            "popos" => "Pop!_OS".to_string(),
            "lcars" => "LCARS".to_string(),
            lower => {
                let mut chars = lower.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().chain(chars).collect())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Converts a Warp theme file. `stem` names it when the file has no `name`.
pub(crate) fn convert(yaml: &str, stem: &str) -> Result<Converted, String> {
    if yaml.len() > MAX_THEME_BYTES {
        return Err("The file is too large to be a theme.".into());
    }
    let theme: WarpTheme = serde_saphyr::from_str(yaml)
        .map_err(|error| format!("Not a Warp theme: {}", first_line(&error.to_string())))?;

    let bg = theme.background.color()?;
    let fg = Rgb::parse(&theme.foreground)?;
    let accent = theme.accent.color()?;
    let normal = &theme.terminal_colors.normal;
    let ansi = |value: &str| Rgb::parse(value);
    let (red, green, yellow, blue, magenta, cyan) = (
        ansi(&normal.red)?,
        ansi(&normal.green)?,
        ansi(&normal.yellow)?,
        ansi(&normal.blue)?,
        ansi(&normal.magenta)?,
        ansi(&normal.cyan)?,
    );
    let (black, white) = (ansi(&normal.black)?, ansi(&normal.white)?);
    let bright = &theme.terminal_colors.bright;
    let mut bright_colors = [Rgb(0., 0., 0.); 8];
    for (slot, value) in bright_colors.iter_mut().zip([
        &bright.black,
        &bright.red,
        &bright.green,
        &bright.yellow,
        &bright.blue,
        &bright.magenta,
        &bright.cyan,
        &bright.white,
    ]) {
        *slot = ansi(value)?;
    }

    let dark = match theme.details.as_deref() {
        Some("darker") => true,
        Some("lighter") => false,
        _ => bg.luminance() < 0.4,
    };
    let name = theme
        .name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty() && name.chars().count() <= 64)
        .unwrap_or_else(|| display_name(stem));

    // Surfaces step from the background toward the foreground; chrome
    // (sidebar, title and status bars) sits slightly outside the background.
    let (surface, hover, active) = if dark {
        (bg.mix(fg, 0.05), bg.mix(fg, 0.09), bg.mix(fg, 0.14))
    } else {
        (bg.mix(fg, 0.035), bg.mix(fg, 0.065), bg.mix(fg, 0.1))
    };
    let chrome = if dark {
        bg.mix(BLACK, 0.2)
    } else {
        bg.mix(fg, 0.025)
    };
    let muted = fg.mix(bg, 0.42);
    let secondary_fg = fg.mix(bg, 0.2);
    let on_accent = on(accent);

    let mut colors = Map::new();
    let mut set = |key: &str, value: String| {
        colors.insert(key.to_string(), Value::String(value));
    };
    set("background", bg.hex());
    set("foreground", fg.hex());
    set("border", fg.alpha(0x1f));
    set("input.border", fg.alpha(0x29));
    set("ring", accent.alpha(0x99));
    set("caret", accent.hex());
    set("selection.background", accent.alpha(0x40));
    set("overlay", BLACK.alpha(if dark { 0x66 } else { 0x33 }));
    set("accent.background", hover.hex());
    set("accent.foreground", fg.hex());
    set("muted.background", surface.hex());
    set("muted.foreground", muted.hex());
    set("secondary.background", surface.hex());
    set("secondary.foreground", fg.hex());
    set("secondary.hover.background", hover.hex());
    set("secondary.active.background", active.hex());
    for prefix in ["primary", "button.primary"] {
        set(&format!("{prefix}.background"), accent.hex());
        set(&format!("{prefix}.foreground"), on_accent.hex());
        set(
            &format!("{prefix}.hover.background"),
            accent.mix(fg, 0.15).hex(),
        );
        set(
            &format!("{prefix}.active.background"),
            accent.mix(bg, 0.15).hex(),
        );
    }
    set("button.background", bg.hex());
    set("button.foreground", secondary_fg.hex());
    set("button.hover.background", hover.hex());
    set("button.active.background", active.hex());
    set("popover.background", surface.hex());
    set("popover.foreground", fg.hex());
    set("list.background", bg.hex());
    set("list.hover.background", hover.hex());
    set("list.active.background", accent.alpha(0x26));
    set("list.active.border", accent.alpha(0x80));
    set("list.even.background", bg.hex());
    set("list.head.background", bg.hex());
    set("list.highlight.foreground", accent.hex());
    set("sidebar.background", chrome.hex());
    set("sidebar.foreground", secondary_fg.hex());
    set("sidebar.border", fg.alpha(0x14));
    set("sidebar.accent.background", hover.hex());
    set("sidebar.accent.foreground", fg.hex());
    set("sidebar.primary.background", accent.hex());
    set("sidebar.primary.foreground", on_accent.hex());
    for bar in ["title_bar", "status_bar", "tab_bar"] {
        set(&format!("{bar}.background"), chrome.hex());
    }
    set("title_bar.border", fg.alpha(0x14));
    set("status_bar.border", fg.alpha(0x14));
    set("window.border", fg.alpha(0x14));
    set("tab.background", chrome.hex());
    set("tab.foreground", muted.hex());
    set("tab.active.background", bg.hex());
    set("tab.active.foreground", fg.hex());
    set("scrollbar.background", "#00000000".into());
    set("scrollbar.thumb.background", fg.alpha(0x33));
    set("scrollbar.thumb.hover.background", muted.hex());
    for (key, color) in [
        ("danger", red),
        ("success", green),
        ("warning", yellow),
        ("info", blue),
    ] {
        set(&format!("{key}.background"), color.hex());
        set(&format!("{key}.foreground"), on(color).hex());
    }
    set("danger.hover.background", red.mix(fg, 0.12).hex());
    set("danger.active.background", red.mix(bg, 0.15).hex());
    set("switch.background", active.hex());
    set("slider.background", active.hex());
    set("slider.thumb.background", fg.hex());
    set("skeleton.background", surface.hex());
    set("progress.bar.background", accent.hex());
    set("group_box.background", surface.hex());
    set("group_box.foreground", fg.hex());
    set("group_box.title.foreground", muted.hex());
    set("description_list.label.background", surface.hex());
    set("description_list.label.foreground", muted.hex());
    set("link", accent.hex());
    set("link.hover", accent.mix(fg, 0.25).hex());
    set("link.active", accent.hex());
    for (key, color) in [
        ("red", red),
        ("green", green),
        ("yellow", yellow),
        ("blue", blue),
        ("magenta", magenta),
        ("cyan", cyan),
    ] {
        set(&format!("base.{key}"), color.hex());
    }

    let family = json!({
        "name": name,
        "author": "Warp theme",
        "themes": [{
            "name": name,
            "mode": if dark { "dark" } else { "light" },
            "radius": 6,
            "radius.lg": 12,
            "shadow": false,
            "colors": colors,
            "font.family": "Inter",
            "mono_font.family": "Geist Mono",
        }],
    });
    let term = |c: Rgb| {
        let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
        termon_terminal::Rgb::new(byte(c.0), byte(c.1), byte(c.2))
    };
    let normal_colors = [black, red, green, yellow, blue, magenta, cyan, white];
    let mut ansi_colors = [termon_terminal::Rgb::new(0, 0, 0); 16];
    for (slot, color) in ansi_colors
        .iter_mut()
        .zip(normal_colors.into_iter().chain(bright_colors))
    {
        *slot = term(color);
    }
    let terminal = termon_terminal::Palette {
        ansi: ansi_colors,
        foreground: term(fg),
        background: term(bg),
        cursor: term(accent),
        selection: term(bg.mix(accent, 0.35)),
    };
    Ok(Converted {
        name,
        dark,
        json: family.to_string(),
        terminal,
    })
}

fn first_line(message: &str) -> &str {
    message.lines().next().unwrap_or(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRACULA: &str = include_str!("../../../../assets/themes/warp/dracula.yaml");
    const SNOWY: &str = include_str!("../../../../assets/themes/warp/snowy.yaml");

    #[test]
    fn converts_a_solid_dark_theme() {
        let converted = convert(DRACULA, "dracula").unwrap();
        assert_eq!(converted.name, "Dracula");
        let value: Value = serde_json::from_str(&converted.json).unwrap();
        let theme = &value["themes"][0];
        assert_eq!(theme["mode"], "dark");
        assert_eq!(theme["colors"]["background"], "#282a36");
        assert_eq!(theme["colors"]["primary.background"], "#ff79c6");
        assert_eq!(theme["colors"]["danger.background"], "#ff5555");
    }

    #[test]
    fn gradients_and_images_reduce_to_plain_colors() {
        let converted = convert(SNOWY, "snowy").unwrap();
        let value: Value = serde_json::from_str(&converted.json).unwrap();
        let theme = &value["themes"][0];
        assert_eq!(theme["mode"], "light");
        // Midpoint of #ffffff and #dee6eb.
        assert_eq!(theme["colors"]["background"], "#eff3f5");
    }

    #[test]
    fn every_bundled_theme_converts() {
        for (stem, yaml) in super::super::BUNDLED_WARP_THEMES {
            convert(yaml, stem).unwrap_or_else(|error| panic!("{stem}: {error}"));
        }
    }

    #[test]
    fn rejects_bad_input() {
        assert!(convert("not: [a theme", "x").is_err());
        assert!(convert("background: red\naccent: '#fff'\nforeground: '#000'\n", "x").is_err());
        let bad_color = DRACULA.replace("#ff5555", "#ff55zz");
        assert!(convert(&bad_color, "x").unwrap_err().contains("hex color"));
        assert!(convert(&"#".repeat(MAX_THEME_BYTES + 1), "x").is_err());
    }

    #[test]
    fn names_read_naturally() {
        assert_eq!(display_name("cyber_wave"), "Cyber Wave");
        assert_eq!(display_name("github_dark"), "GitHub Dark");
        assert_eq!(display_name("synthwave_84"), "Synthwave 84");
    }

    #[test]
    fn colors_parse_and_mix() {
        assert_eq!(Rgb::parse("#fff").unwrap().hex(), "#ffffff");
        assert_eq!(Rgb::parse("#11223344").unwrap().hex(), "#112233");
        assert!(Rgb::parse("#12345").is_err());
        assert!(Rgb::parse("#ééé").is_err());
        assert_eq!(BLACK.mix(WHITE, 0.5).hex(), "#808080");
    }
}
