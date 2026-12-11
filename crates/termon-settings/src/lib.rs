//! Application preferences.
//!
//! Settings are a single versioned document. Every field has a serde default so
//! that older documents load after new fields are added, and unknown fields
//! written by newer versions are ignored rather than failing the load.

use serde::{Deserialize, Serialize};

/// Which appearance the application uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    /// Follow the operating system appearance.
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub const ALL: [ThemePreference; 3] = [
        ThemePreference::System,
        ThemePreference::Light,
        ThemePreference::Dark,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ThemePreference::System => "System",
            ThemePreference::Light => "Light",
            ThemePreference::Dark => "Dark",
        }
    }
}

/// Application appearance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub theme: ThemePreference,
    /// Name of the theme used in light mode, e.g. "Warm Light".
    pub light_theme: String,
    /// Name of the theme used in dark mode, e.g. "Tokyo Night".
    pub dark_theme: String,
}

impl AppearanceSettings {
    pub const DEFAULT_LIGHT_THEME: &str = "Warm Light";
    pub const DEFAULT_DARK_THEME: &str = "Warm Dark";
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            light_theme: Self::DEFAULT_LIGHT_THEME.into(),
            dark_theme: Self::DEFAULT_DARK_THEME.into(),
        }
    }
}

/// How the Servers and Favorites pages lay out hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostLayout {
    /// Cards in a responsive grid.
    #[default]
    Grid,
    /// Dense one-line rows.
    List,
}

/// Preferences for the host pages.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HostsSettings {
    pub layout: HostLayout,
}

/// Window layout preferences.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutSettings {
    /// The sidebar shows icons only. Narrow windows are compact regardless.
    pub sidebar_collapsed: bool,
}

/// Terminal preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSettings {
    /// Show the completion menu at shell prompts, and keep command history
    /// for it.
    pub suggestions: bool,
    /// Font family; `None` uses the theme's monospace font.
    pub font_family: Option<String>,
    /// Font size in points; `None` uses the theme's. See [`Self::font_size`].
    pub font_size: Option<u16>,
    /// Lines of history per tab. See [`Self::scrollback`].
    pub scrollback: u32,
    /// macOS: Option sends Meta (ESC prefix) instead of composing characters.
    pub option_as_meta: bool,
    /// Copy the selection to the clipboard as soon as it's made.
    pub copy_on_select: bool,
    /// Show the server's CPU, disk and network under the terminal (read by
    /// a fixed command on its own channel).
    pub server_stats: bool,
}

impl TerminalSettings {
    pub const MIN_FONT_SIZE: u16 = 8;
    pub const MAX_FONT_SIZE: u16 = 36;
    pub const DEFAULT_SCROLLBACK: u32 = 10_000;
    pub const MAX_SCROLLBACK: u32 = 100_000;

    /// The font size, kept within range.
    pub fn font_size(&self) -> Option<u16> {
        self.font_size
            .map(|size| size.clamp(Self::MIN_FONT_SIZE, Self::MAX_FONT_SIZE))
    }

    /// History length, at most [`Self::MAX_SCROLLBACK`].
    pub fn scrollback(&self) -> usize {
        self.scrollback.min(Self::MAX_SCROLLBACK) as usize
    }
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            suggestions: true,
            font_family: None,
            font_size: None,
            scrollback: Self::DEFAULT_SCROLLBACK,
            option_as_meta: false,
            copy_on_select: false,
            server_stats: true,
        }
    }
}

/// All application preferences.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: AppearanceSettings,
    pub hosts: HostsSettings,
    pub terminal: TerminalSettings,
    pub layout: LayoutSettings,
}

impl Settings {
    /// Storage key of the settings document.
    pub const STORAGE_KEY: &str = "app";

    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    /// Parses a stored document, filling any missing fields with defaults.
    pub fn from_json(json: &str) -> serde_json::Result<Self> {
        serde_json::from_str(json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_settings_are_clamped_and_old_documents_get_defaults() {
        let settings = Settings::from_json(r#"{"terminal":{"suggestions":false}}"#).unwrap();
        assert!(!settings.terminal.suggestions);
        assert_eq!(settings.terminal.scrollback(), 10_000);
        assert_eq!(settings.terminal.font_size(), None);
        assert!(!settings.terminal.option_as_meta);
        let terminal = TerminalSettings {
            font_size: Some(200),
            scrollback: 5_000_000,
            ..TerminalSettings::default()
        };
        assert_eq!(terminal.font_size(), Some(36));
        assert_eq!(terminal.scrollback(), 100_000);
    }

    #[test]
    fn round_trips() {
        let mut settings = Settings::default();
        settings.appearance.theme = ThemePreference::Dark;
        settings.appearance.dark_theme = "Tokyo Night".into();
        settings.hosts.layout = HostLayout::List;
        settings.layout.sidebar_collapsed = true;
        let json = settings.to_json().unwrap();
        assert_eq!(Settings::from_json(&json).unwrap(), settings);
    }

    #[test]
    fn missing_fields_use_defaults_and_unknown_fields_are_ignored() {
        let settings =
            Settings::from_json(r#"{"appearance":{"theme":"light"},"future":{"x":1}}"#).unwrap();
        assert_eq!(settings.appearance.theme, ThemePreference::Light);
        assert!(settings.terminal.suggestions, "on unless turned off");
        assert!(
            !settings.layout.sidebar_collapsed,
            "the sidebar starts expanded"
        );
        assert_eq!(
            settings.appearance.dark_theme,
            AppearanceSettings::DEFAULT_DARK_THEME
        );
        assert_eq!(settings.hosts.layout, HostLayout::Grid);
        assert_eq!(Settings::from_json("{}").unwrap(), Settings::default());
    }
}
