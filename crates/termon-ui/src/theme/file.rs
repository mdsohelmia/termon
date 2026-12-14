//! Termon theme files: GPUI Kit's theme JSON, plus an optional `terminal`
//! block per theme with the session colours:
//!
//! ```json
//! "terminal": {
//!   "ansi": ["#000000", "…sixteen colours, black to bright white"],
//!   "foreground": "#ffffff", "background": "#000000",
//!   "cursor": "#ffffff", "selection": "#444444"
//! }
//! ```
//!
//! GPUI Kit ignores the block; Termon reads it. Theme files are untrusted
//! input (imports): size is capped and every terminal colour is validated.
//! GPUI Kit validates the rest when the file is registered.

use serde::Deserialize;
use termon_terminal::{Palette, Rgb};

/// Largest accepted theme file; real ones are a few KiB.
pub(crate) const MAX_THEME_BYTES: usize = 256 * 1024;

#[derive(Deserialize)]
struct Family {
    themes: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    mode: Mode,
    terminal: Option<Terminal>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Light,
    Dark,
}

#[derive(Deserialize)]
struct Terminal {
    ansi: Vec<String>,
    foreground: String,
    background: String,
    cursor: String,
    selection: String,
}

/// One theme of a file.
#[derive(Debug, Clone)]
pub(crate) struct FileTheme {
    pub(crate) name: String,
    pub(crate) dark: bool,
    /// The theme's own terminal colours, if the file gives them.
    pub(crate) terminal: Option<Palette>,
}

/// A checked theme file, ready for `ThemeRegistry::load_themes_from_str`.
#[derive(Debug, Clone)]
pub(crate) struct ThemeFile {
    pub(crate) json: String,
    pub(crate) themes: Vec<FileTheme>,
}

/// Checks a theme file: the JSON shape Termon needs, names, modes and
/// terminal colours.
pub(crate) fn parse(json: &str) -> Result<ThemeFile, String> {
    if json.len() > MAX_THEME_BYTES {
        return Err("The file is too large to be a theme.".into());
    }
    let family: Family = serde_json::from_str(json)
        .map_err(|error| format!("Not a Termon theme: {}", first_line(&error.to_string())))?;
    if family.themes.is_empty() {
        return Err("The file has no themes.".into());
    }
    let mut themes = Vec::with_capacity(family.themes.len());
    for entry in family.themes {
        let name = entry.name.trim().to_string();
        if name.is_empty() || name.chars().count() > 64 {
            return Err("Each theme needs a name of at most 64 characters.".into());
        }
        let terminal = entry
            .terminal
            .map(|t| palette(&t).map_err(|error| format!("{name}: {error}")))
            .transpose()?;
        themes.push(FileTheme {
            name,
            dark: entry.mode == Mode::Dark,
            terminal,
        });
    }
    Ok(ThemeFile {
        json: json.to_string(),
        themes,
    })
}

fn palette(terminal: &Terminal) -> Result<Palette, String> {
    let color = |value: &str| {
        Rgb::parse(value.trim()).ok_or_else(|| format!("“{value}” isn’t a hex colour"))
    };
    let colors: Vec<Rgb> = terminal
        .ansi
        .iter()
        .map(|value| color(value))
        .collect::<Result<_, _>>()?;
    let ansi: [Rgb; 16] = colors
        .try_into()
        .map_err(|_| "terminal.ansi needs exactly 16 colours".to_string())?;
    Ok(Palette {
        ansi,
        foreground: color(&terminal.foreground)?,
        background: color(&terminal.background)?,
        cursor: color(&terminal.cursor)?,
        selection: color(&terminal.selection)?,
    })
}

fn first_line(message: &str) -> &str {
    message.lines().next().unwrap_or(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TERMON: &str = include_str!("../../../../assets/themes/termon.json");

    #[test]
    fn termon_themes_carry_muxys_terminal_colours() {
        let file = parse(TERMON).unwrap();
        let names: Vec<_> = file
            .themes
            .iter()
            .map(|t| (t.name.as_str(), t.dark))
            .collect();
        assert_eq!(names, [("Termon Dark", true), ("Termon Light", false)]);
        let dark = file.themes[0].terminal.as_ref().unwrap();
        assert_eq!(dark.background, Rgb::new(0x19, 0x17, 0x1f));
        assert_eq!(dark.foreground, Rgb::new(0xc9, 0xc2, 0xd9));
        assert_eq!(dark.ansi[1], Rgb::new(0xec, 0x48, 0x99));
        assert_eq!(dark.ansi[15], Rgb::new(0xc9, 0xc2, 0xd9));
        assert_eq!(dark.cursor, Rgb::new(0xc3, 0x70, 0xd3));
    }

    #[test]
    fn the_terminal_block_is_optional() {
        let file = parse(r#"{"name":"A","themes":[{"name":"A Dark","mode":"dark"}]}"#).unwrap();
        assert!(file.themes[0].terminal.is_none());
    }

    #[test]
    fn bad_files_are_refused_with_a_reason() {
        let refused = |json: &str| parse(json).unwrap_err();
        assert!(refused("background: [").starts_with("Not a Termon theme"));
        assert_eq!(refused(r#"{"themes":[]}"#), "The file has no themes.");
        assert!(refused(r#"{"themes":[{"name":"X","mode":"dim"}]}"#).starts_with("Not a Termon"));
        let terminal = |ansi: &str| {
            format!(
                r##"{{"themes":[{{"name":"X","mode":"dark","terminal":{{"ansi":{ansi},
                "foreground":"#ffffff","background":"#000000","cursor":"#ffffff","selection":"#333333"}}}}]}}"##
            )
        };
        assert!(refused(&terminal(r##"["#000000"]"##)).contains("exactly 16"));
        let bad_colour = format!(r##"[{}"red"]"##, r##""#000000","##.repeat(15));
        assert!(refused(&terminal(&bad_colour)).contains("isn’t a hex colour"));
        assert!(refused(&" ".repeat(MAX_THEME_BYTES + 1)).contains("too large"));
    }
}
