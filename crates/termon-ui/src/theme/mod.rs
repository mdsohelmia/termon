//! The Termon theme layer.
//!
//! GPUI Kit owns the theme model and semantic tokens. Termon adds bundled
//! theme families and maps its persisted [`AppearanceSettings`] onto
//! GPUI Kit's light/dark theme slots.

pub(crate) mod colors;
pub(crate) mod components;
pub(crate) mod tokens;
pub(crate) mod warp;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode, ThemeRegistry};
use gpui_kit::{App, Global, Hsla, SharedString, Window};
use std::rc::Rc;
use termon_settings::{AppearanceSettings, ThemePreference};

/// Fonts of the house style, embedded so they render the same on every machine
/// (SIL Open Font License 1.1; see `assets/fonts/LICENSE-*`). The Warm themes
/// name them; other themes keep the system fonts.
const BUNDLED_FONTS: [&[u8]; 4] = [
    include_bytes!("../../../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../../../assets/fonts/GeistMono-Regular.ttf"),
    include_bytes!("../../../../assets/fonts/GeistMono-Medium.ttf"),
];

/// Theme families bundled with Termon. Warm is Termon's own; the others
/// are Apache-2.0, from the GPUI Kit repository.
const BUNDLED_THEMES: [(&str, &str); 5] = [
    // The house style: warm near-black, cream text, monochrome.
    ("warm", include_str!("../../../../assets/themes/warm.json")),
    (
        "tokyonight",
        include_str!("../../../../assets/themes/tokyonight.json"),
    ),
    (
        "catppuccin",
        include_str!("../../../../assets/themes/catppuccin.json"),
    ),
    (
        "gruvbox",
        include_str!("../../../../assets/themes/gruvbox.json"),
    ),
    (
        "solarized",
        include_str!("../../../../assets/themes/solarized.json"),
    ),
];

/// Warp themes bundled with Termon, converted at startup (Apache-2.0, from
/// warpdotdev/themes; see `assets/themes/warp/README.md`). Names that clash
/// with a built-in family above are skipped.
macro_rules! warp_themes {
    ($($stem:literal),* $(,)?) => {
        pub(crate) const BUNDLED_WARP_THEMES: &[(&str, &str)] = &[
            $(($stem, include_str!(concat!("../../../../assets/themes/warp/", $stem, ".yaml")))),*
        ];
    };
}

warp_themes!(
    "warp_dark",
    "warp_light",
    "dracula",
    "cyber_wave",
    "dark_city",
    "willow_dream",
    "snowy",
    "nord",
    "one_dark",
    "kanagawa",
    "everforest_hard",
    "everforest_light",
    "github_dark",
    "github_light",
    "monokai_pro",
    "night_owl",
    "synthwave_84",
    "vitesse_dark",
    "ayu_mirage",
);

/// Most theme files read from one folder during an import.
const MAX_IMPORT_FILES: usize = 500;

pub(crate) fn init(cx: &mut App) -> Result<()> {
    cx.text_system()
        .add_fonts(
            BUNDLED_FONTS
                .iter()
                .map(|bytes| std::borrow::Cow::Borrowed(*bytes))
                .collect(),
        )
        .context("bundled fonts are invalid")?;
    let mut palettes = HashMap::new();
    let registry = ThemeRegistry::global_mut(cx);
    for (name, json) in BUNDLED_THEMES {
        registry
            .load_themes_from_str(json)
            .with_context(|| format!("bundled theme {name} is invalid"))?;
    }
    for (stem, yaml) in BUNDLED_WARP_THEMES {
        let converted = warp::convert(yaml, stem)
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("bundled Warp theme {stem} is invalid"))?;
        if registry.themes().contains_key(converted.name.as_str()) {
            continue;
        }
        registry
            .load_themes_from_str(&converted.json)
            .with_context(|| format!("bundled Warp theme {stem} didn’t load"))?;
        palettes.insert(converted.name, converted.terminal);
    }
    cx.set_global(TerminalPalettes(palettes));
    Ok(())
}

/// Terminal colors of the Warp themes, by theme name.
#[derive(Default)]
struct TerminalPalettes(HashMap<String, termon_terminal::Palette>);

impl Global for TerminalPalettes {}

fn remember_palette(converted: &warp::Converted, cx: &mut App) {
    cx.default_global::<TerminalPalettes>()
        .0
        .insert(converted.name.clone(), converted.terminal.clone());
}

/// Least contrast a derived ANSI color keeps with the terminal background.
pub(crate) const MIN_TERMINAL_CONTRAST: f32 = 3.0;

/// The terminal colors for the active theme: a Warp theme's own, otherwise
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

/// Where imported themes are kept: `<data folder>/themes`.
pub(crate) fn user_themes_dir(cx: &App) -> PathBuf {
    crate::core(cx).paths().data_dir().join("themes")
}

/// Loads themes imported earlier. A broken file is logged and skipped; it
/// never stops the app from starting.
pub(crate) fn load_user_themes(cx: &mut App) {
    let dir = user_themes_dir(cx);
    let Ok(files) = theme_files(&dir, 1) else {
        return;
    };
    for path in files {
        match read_and_convert(&path) {
            Ok(converted) => {
                match ThemeRegistry::global_mut(cx).load_themes_from_str(&converted.json) {
                    Ok(_) => remember_palette(&converted, cx),
                    Err(error) => {
                        tracing::warn!(path = %path.display(), %error, "imported theme didn’t load");
                    }
                }
            }
            Err(error) => tracing::warn!(path = %path.display(), %error, "skipping imported theme"),
        }
    }
}

/// Warp's own theme folder, if it exists on this machine.
pub(crate) fn warp_themes_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let mut candidates = vec![home.join(".warp/themes")];
    if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
        candidates.push(PathBuf::from(data).join("warp-terminal/themes"));
    }
    candidates.push(home.join(".local/share/warp-terminal/themes"));
    candidates.into_iter().find(|dir| dir.is_dir())
}

/// `.yaml`/`.yml` files under `dir`, at most `depth` folders deep.
pub(crate) fn theme_files(dir: &Path, depth: usize) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), depth)];
    while let Some((dir, depth)) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() && depth > 1 {
                pending.push((path, depth - 1));
            } else if kind.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml")
                    })
            {
                files.push(path);
                if files.len() >= MAX_IMPORT_FILES {
                    return Ok(files);
                }
            }
        }
    }
    files.sort();
    Ok(files)
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("theme")
        .to_string()
}

fn read_and_convert(path: &Path) -> Result<warp::Converted, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > warp::MAX_THEME_BYTES as u64 {
        return Err("The file is too large to be a theme.".into());
    }
    let yaml =
        std::fs::read_to_string(path).map_err(|_| "Couldn’t read the file as text.".to_string())?;
    warp::convert(&yaml, &stem(path))
}

/// The outcome of importing theme files.
#[derive(Debug, Default)]
pub(crate) struct ImportReport {
    /// Name and whether it is a dark theme.
    pub(crate) imported: Vec<(String, bool)>,
    pub(crate) failed: Vec<(String, String)>,
}

/// Validates each file, copies the good ones into the themes folder (so they
/// load on every launch) and returns them converted. Runs off the UI thread.
pub(crate) fn import_files(
    paths: Vec<PathBuf>,
    themes_dir: PathBuf,
) -> (Vec<warp::Converted>, Vec<(String, String)>) {
    let mut converted = Vec::new();
    let mut failed = Vec::new();
    if let Err(error) = std::fs::create_dir_all(&themes_dir) {
        let message = format!("Couldn’t create the themes folder: {error}");
        return (
            converted,
            paths.iter().map(|p| (stem(p), message.clone())).collect(),
        );
    }
    for path in paths {
        let result = read_and_convert(&path).and_then(|theme| {
            // A plain file name: letters, digits, `-` and `_` only.
            let slug: String = stem(&path)
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' {
                        c.to_ascii_lowercase()
                    } else {
                        '_'
                    }
                })
                .collect();
            std::fs::copy(&path, themes_dir.join(format!("{slug}.yaml")))
                .map_err(|error| format!("Couldn’t save a copy: {error}"))?;
            Ok(theme)
        });
        match result {
            Ok(theme) => converted.push(theme),
            Err(error) => failed.push((stem(&path), error)),
        }
    }
    (converted, failed)
}

/// Registers converted themes; returns their names.
pub(crate) fn register(themes: Vec<warp::Converted>, cx: &mut App) -> ImportReport {
    let mut report = ImportReport::default();
    for theme in themes {
        match ThemeRegistry::global_mut(cx).load_themes_from_str(&theme.json) {
            Ok(_) => {
                remember_palette(&theme, cx);
                report.imported.push((theme.name, theme.dark));
            }
            Err(error) => report.failed.push((theme.name, error.to_string())),
        }
    }
    report
}

/// Theme names available for `mode`, default first, then alphabetical.
pub(crate) fn theme_names(mode: ThemeMode, cx: &App) -> Vec<SharedString> {
    let registry = ThemeRegistry::global(cx);
    let default = match mode {
        ThemeMode::Light => registry.default_light_theme(),
        ThemeMode::Dark => registry.default_dark_theme(),
    };
    let mut names = vec![default.name.clone()];
    let mut others: Vec<SharedString> = registry
        .themes()
        .values()
        .filter(|config| config.mode == mode && config.name != default.name)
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn importing_copies_valid_themes_and_reports_bad_ones() {
        let root = std::env::temp_dir().join(format!("termon-theme-import-{}", std::process::id()));
        let source = root.join("source");
        let target = root.join("themes");
        std::fs::create_dir_all(&source).unwrap();
        let good = source.join("My Theme.yaml");
        std::fs::write(&good, BUNDLED_WARP_THEMES[0].1).unwrap();
        let bad = source.join("broken.yml");
        std::fs::write(&bad, "background: [").unwrap();

        let files = theme_files(&source, 1).unwrap();
        assert_eq!(files.len(), 2);
        let (converted, failed) = import_files(files, target.clone());
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].name, "My Theme");
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "broken");
        // Saved under a plain file name so it loads on the next launch.
        assert!(target.join("my_theme.yaml").is_file());

        std::fs::remove_dir_all(&root).ok();
    }
}
