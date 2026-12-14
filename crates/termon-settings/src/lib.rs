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
    /// Name of the theme used in light mode, e.g. "Termon Light".
    pub light_theme: String,
    /// Name of the theme used in dark mode, e.g. "Tokyo Night".
    pub dark_theme: String,
    /// Which default themes the document has seen. Documents from before
    /// the Termon themes lack it (0), so they move off the old defaults
    /// once; a later choice of those themes then sticks.
    #[serde(default)]
    pub defaults: u8,
}

impl AppearanceSettings {
    pub const DEFAULT_LIGHT_THEME: &str = "Termon Light";
    pub const DEFAULT_DARK_THEME: &str = "Termon Dark";
    /// The current [`AppearanceSettings::defaults`].
    pub const DEFAULTS: u8 = 1;

    /// Moves a document still on the previous default themes (Warm Light
    /// and Warm Dark) to the current ones, once.
    fn upgrade_defaults(&mut self) {
        if self.defaults >= Self::DEFAULTS {
            return;
        }
        if self.light_theme == "Warm Light" {
            self.light_theme = Self::DEFAULT_LIGHT_THEME.into();
        }
        if self.dark_theme == "Warm Dark" {
            self.dark_theme = Self::DEFAULT_DARK_THEME.into();
        }
        self.defaults = Self::DEFAULTS;
    }
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            light_theme: Self::DEFAULT_LIGHT_THEME.into(),
            dark_theme: Self::DEFAULT_DARK_THEME.into(),
            defaults: Self::DEFAULTS,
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
    /// The expanded sidebar's width in pixels, as last dragged; `None` is
    /// the default. See [`Self::sidebar_width`].
    #[serde(deserialize_with = "lenient_width")]
    pub sidebar_width: Option<u16>,
}

impl LayoutSettings {
    pub const MIN_SIDEBAR_WIDTH: u16 = 180;
    pub const MAX_SIDEBAR_WIDTH: u16 = 480;
    pub const DEFAULT_SIDEBAR_WIDTH: u16 = 220;

    /// The sidebar width, kept within range.
    pub fn sidebar_width(&self) -> u16 {
        self.sidebar_width
            .unwrap_or(Self::DEFAULT_SIDEBAR_WIDTH)
            .clamp(Self::MIN_SIDEBAR_WIDTH, Self::MAX_SIDEBAR_WIDTH)
    }
}

/// Reads any number as a whole width within range, and anything else as
/// unset: a hand-edited value must not fail the whole document.
fn lenient_width<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u16>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_f64().filter(|w| w.is_finite()).map(|w| {
        w.round().clamp(
            f64::from(LayoutSettings::MIN_SIDEBAR_WIDTH),
            f64::from(LayoutSettings::MAX_SIDEBAR_WIDTH),
        ) as u16
    }))
}

/// Terminal preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSettings {
    /// Show the completion menu at shell prompts, and keep command history
    /// for it.
    pub suggestions: bool,
    /// Open the completion menu only on Ctrl+Space (the grey hint still
    /// shows as you type).
    pub suggestions_on_demand: bool,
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
    /// Type a short hook at the first prompt of Bash, Zsh and Fish so they
    /// report their folder and where prompts start (OSC 7 and 133), for
    /// exact completion. Off by default: it adds a line to the shell.
    pub shell_integration: bool,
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
            suggestions_on_demand: false,
            font_family: None,
            font_size: None,
            scrollback: Self::DEFAULT_SCROLLBACK,
            option_as_meta: false,
            copy_on_select: false,
            server_stats: true,
            shell_integration: false,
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
    pub agent: AgentSettings,
}

/// The AI agent (Claude Code over ACP; docs/AI_AGENT.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSettings {
    /// Off until the user turns it on.
    pub enabled: bool,
    /// Which agent a tab thread uses, unless the thread picks another.
    #[serde(deserialize_with = "lenient_provider")]
    pub provider: AgentProvider,
    /// Which agent a Fleet thread uses; never [`AgentProvider::Custom`].
    #[serde(deserialize_with = "lenient_provider")]
    pub fleet_provider: AgentProvider,
    /// The user's own ACP agent.
    pub custom: CustomAgent,
    /// Custom agent commands the user agreed to run, knowing Termon can't
    /// switch off their own tools.
    pub custom_trusted: Vec<String>,
    /// An installed adapter per known agent ([`AgentProvider::key`]); none
    /// runs the tested version with `npx`.
    pub adapter_paths: std::collections::BTreeMap<String, String>,
    /// Before providers: Claude's adapter. Read once, moved to
    /// `adapter_paths`.
    #[serde(rename = "adapter_path", skip_serializing)]
    #[doc(hidden)]
    pub legacy_adapter_path: Option<String>,
    /// The user's own `claude` (`CLAUDE_CODE_EXECUTABLE`); `None` uses the
    /// adapter's bundled one.
    pub claude_path: Option<String>,
    /// How a new thread starts.
    pub mode: AgentMode,
    /// Hosts with less than full access, by host id.
    pub hosts: std::collections::BTreeMap<String, HostAccess>,
    /// Fleet levels by lower-cased tag; a host's own entry wins.
    pub tags: std::collections::BTreeMap<String, HostAccess>,
    /// The user's own forbidden patterns for the fleet agent.
    pub fleet_forbidden: Vec<String>,
    /// The largest batch a fleet plan may change at once (after the canary).
    pub fleet_max_batch: usize,
    /// Seconds a plan waits after the canary before checking it again,
    /// unless the plan sets its own.
    pub fleet_canary_wait_secs: u64,
    /// The Fleet agent's last scope, as scope text; empty until the user
    /// picks.
    pub fleet_scope: String,
    /// The model and effort the user last picked, and the last menus seen,
    /// per agent ([`AgentProvider::key`]).
    pub choices: std::collections::BTreeMap<String, ProviderChoices>,
}

impl AgentSettings {
    /// `provider`'s model and effort choices (empty if none yet).
    pub fn choices_for(&self, provider: AgentProvider) -> ProviderChoices {
        self.choices
            .get(provider.key())
            .cloned()
            .unwrap_or_default()
    }

    pub fn choices_mut(&mut self, provider: AgentProvider) -> &mut ProviderChoices {
        self.choices.entry(provider.key().to_owned()).or_default()
    }

    /// Moves settings saved before providers to Claude's entries.
    fn upgrade(&mut self) {
        if let Some(path) = self.legacy_adapter_path.take() {
            self.adapter_paths.entry("claude".into()).or_insert(path);
        }
        if self.fleet_provider == AgentProvider::Custom {
            self.fleet_provider = AgentProvider::Claude;
        }
    }
}

/// Which ACP agent runs a thread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentProvider {
    #[default]
    Claude,
    Codex,
    Gemini,
    Custom,
}

impl AgentProvider {
    /// The settings key: "claude", "codex", "gemini" or "custom".
    pub fn key(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Custom => "custom",
        }
    }
}

/// An agent this Termon doesn't know (a newer one's) reads as Claude Code,
/// so the rest of the settings still load.
fn lenient_provider<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<AgentProvider, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// The user's own ACP agent: how to start it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomAgent {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// Plain settings, not secrets.
    pub env: Vec<(String, String)>,
}

impl CustomAgent {
    /// What the user allowed once: the command and its arguments, as a JSON
    /// list (`npx` alone would run any package).
    pub fn trust_key(&self) -> String {
        let mut parts = vec![self.command.trim()];
        parts.extend(self.args.iter().map(String::as_str));
        serde_json::to_string(&parts).unwrap_or_default()
    }
}

/// One agent's model and effort choices, and its menus as last offered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderChoices {
    /// The model the user last picked (the adapter's value); `None` keeps
    /// the adapter's default.
    pub model: Option<String>,
    /// The effort the user last picked, likewise.
    pub effort: Option<String>,
    /// The menus as the last session offered them, to show before the
    /// next session has said.
    pub last_options: LastOptions,
}

/// Claude's model and effort menus, as last offered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastOptions {
    pub model: Option<LastOption>,
    pub effort: Option<LastOption>,
}

/// One of Claude's menus: its id, name, current value and choices.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastOption {
    pub id: String,
    pub name: String,
    pub current: String,
    pub choices: Vec<LastChoice>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastChoice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: AgentProvider::Claude,
            fleet_provider: AgentProvider::Claude,
            custom: CustomAgent::default(),
            custom_trusted: Vec::new(),
            adapter_paths: std::collections::BTreeMap::new(),
            legacy_adapter_path: None,
            claude_path: None,
            mode: AgentMode::AutoRead,
            hosts: std::collections::BTreeMap::new(),
            tags: std::collections::BTreeMap::new(),
            fleet_forbidden: Vec::new(),
            fleet_max_batch: 5,
            fleet_canary_wait_secs: 60,
            fleet_scope: String::new(),
            choices: std::collections::BTreeMap::new(),
        }
    }
}

impl AgentSettings {
    /// What the agent may do on the host with this id.
    pub fn access(&self, host: &str) -> HostAccess {
        self.hosts.get(host).copied().unwrap_or_default()
    }

    pub fn set_access(&mut self, host: &str, access: HostAccess) {
        if access == HostAccess::Full {
            self.hosts.remove(host);
        } else {
            self.hosts.insert(host.to_owned(), access);
        }
    }

    pub fn tag_access(&self, tag: &str) -> HostAccess {
        self.tags
            .get(&tag.to_lowercase())
            .copied()
            .unwrap_or_default()
    }

    pub fn set_tag_access(&mut self, tag: &str, access: HostAccess) {
        let tag = tag.trim().to_lowercase();
        if access == HostAccess::Full {
            self.tags.remove(&tag);
        } else {
            self.tags.insert(tag, access);
        }
    }
}

/// How a new agent thread asks before acting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    /// Reads are allowed after the first approval; commands and writes ask.
    #[default]
    AutoRead,
    /// Everything asks.
    AskAll,
}

/// What the agent may do on one host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostAccess {
    /// Read, run and write, each as the thread's mode allows.
    #[default]
    Full,
    /// Read files and folders only: no commands, no writes.
    ReadOnly,
    /// No agent on this host.
    Off,
    /// The fleet agent may act here without asking, inside the fleet's
    /// limits. The per-tab agent treats it like `Full`.
    Autonomous,
}

impl Settings {
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    /// Parses a stored document, filling any missing fields with defaults.
    pub fn from_json(json: &str) -> serde_json::Result<Self> {
        let mut settings: Self = serde_json::from_str(json)?;
        settings.appearance.upgrade_defaults();
        settings.agent.upgrade();
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn old_settings_start_with_no_fleet_scope() {
        let old = Settings::from_json(r#"{"agent":{"enabled":true}}"#).unwrap();
        assert_eq!(old.agent.fleet_scope, "");
        let mut settings = Settings::default();
        settings.agent.fleet_scope = "group:Prod".into();
        let json = settings.to_json().unwrap();
        assert_eq!(
            Settings::from_json(&json).unwrap().agent.fleet_scope,
            "group:Prod"
        );
    }

    use super::*;

    #[test]
    fn old_agent_settings_move_to_claude() {
        let old = Settings::from_json(r#"{"agent":{"enabled":true,"adapter_path":"/x"}}"#).unwrap();
        assert_eq!(old.agent.provider, AgentProvider::Claude);
        assert_eq!(old.agent.fleet_provider, AgentProvider::Claude);
        assert_eq!(
            old.agent.adapter_paths.get("claude").map(String::as_str),
            Some("/x")
        );
        let json = old.to_json().unwrap();
        assert!(!json.contains("\"adapter_path\""), "{json}");
        let back = Settings::from_json(&json).unwrap();
        assert_eq!(back.agent.adapter_paths, old.agent.adapter_paths);
    }

    #[test]
    fn an_unknown_agent_falls_back_to_claude() {
        // A newer Termon's agent: the rest of the settings stay.
        let mut json: serde_json::Value =
            serde_json::from_str(&Settings::default().to_json().unwrap()).unwrap();
        json["agent"]["provider"] = "zed".into();
        json["agent"]["fleet_provider"] = "zed".into();
        json["agent"]["fleet_max_batch"] = 7.into();
        let back = Settings::from_json(&json.to_string()).unwrap();
        assert_eq!(back.agent.provider, AgentProvider::Claude);
        assert_eq!(back.agent.fleet_provider, AgentProvider::Claude);
        assert_eq!(back.agent.fleet_max_batch, 7);
    }

    #[test]
    fn providers_round_trip() {
        let mut settings = Settings::default();
        settings.agent.provider = AgentProvider::Custom;
        settings.agent.custom = CustomAgent {
            name: "Mine".into(),
            command: "/opt/acp".into(),
            args: vec!["--acp".into()],
            env: vec![("MODE".into(), "safe".into())],
        };
        settings.agent.custom_trusted = vec!["/opt/acp".into()];
        settings.agent.choices_mut(AgentProvider::Codex).model = Some("gpt-5".into());
        let back = Settings::from_json(&settings.to_json().unwrap()).unwrap();
        assert_eq!(back.agent, settings.agent);
        assert_eq!(
            back.agent
                .choices_for(AgentProvider::Codex)
                .model
                .as_deref(),
            Some("gpt-5")
        );
        assert_eq!(
            back.agent.choices_for(AgentProvider::Claude),
            ProviderChoices::default()
        );
        assert_eq!(AgentProvider::Gemini.key(), "gemini");
    }

    #[test]
    fn terminal_settings_are_clamped_and_old_documents_get_defaults() {
        let settings = Settings::from_json(r#"{"terminal":{"suggestions":false}}"#).unwrap();
        assert!(!settings.terminal.suggestions);
        assert_eq!(settings.terminal.scrollback(), 10_000);
        assert_eq!(settings.terminal.font_size(), None);
        assert!(!settings.terminal.option_as_meta);
        assert!(!settings.terminal.shell_integration, "off unless turned on");
        assert!(
            !settings.terminal.suggestions_on_demand,
            "the menu opens as you type"
        );
        assert!(
            !settings.agent.enabled,
            "the AI agent is off until turned on"
        );
        assert_eq!(settings.agent.mode, AgentMode::AutoRead);
        assert!(
            !settings.terminal.suggestions_on_demand,
            "the menu opens as you type"
        );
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

    #[test]
    fn the_sidebar_width_defaults_and_is_clamped_on_load() {
        // Saved before the width could be dragged.
        let old = Settings::from_json(r#"{"layout":{"sidebar_collapsed":true}}"#).unwrap();
        assert_eq!(old.layout.sidebar_width, None);
        assert_eq!(old.layout.sidebar_width(), 220);
        for (json, want) in [
            (r#"{"layout":{"sidebar_width":90}}"#, Some(180)),
            (r#"{"layout":{"sidebar_width":9000}}"#, Some(480)),
            (r#"{"layout":{"sidebar_width":301.6}}"#, Some(302)),
            (r#"{"layout":{"sidebar_width":-5}}"#, Some(180)),
            (r#"{"layout":{"sidebar_width":"wide"}}"#, None),
            (r#"{"layout":{"sidebar_width":null}}"#, None),
        ] {
            let settings = Settings::from_json(json).unwrap();
            assert_eq!(settings.layout.sidebar_width, want, "{json}");
        }
        let mut settings = Settings::default();
        settings.layout.sidebar_width = Some(320);
        let back = Settings::from_json(&settings.to_json().unwrap()).unwrap();
        assert_eq!(back.layout.sidebar_width(), 320);
        // Set out of range in memory, it still reads within range.
        settings.layout.sidebar_width = Some(5);
        assert_eq!(settings.layout.sidebar_width(), 180);
    }

    #[test]
    fn the_old_default_themes_move_to_termon_once() {
        // Saved before the Termon themes: Warm was the default.
        let old = r#"{"appearance":{"light_theme":"Warm Light","dark_theme":"Warm Dark"}}"#;
        let settings = Settings::from_json(old).unwrap();
        assert_eq!(settings.appearance.light_theme, "Termon Light");
        assert_eq!(settings.appearance.dark_theme, "Termon Dark");
        // A theme someone chose stays.
        let chosen = r#"{"appearance":{"light_theme":"Warm Light","dark_theme":"Gruvbox Dark"}}"#;
        let settings = Settings::from_json(chosen).unwrap();
        assert_eq!(settings.appearance.light_theme, "Termon Light");
        assert_eq!(settings.appearance.dark_theme, "Gruvbox Dark");
        // Choosing Warm again afterwards sticks across a save and load.
        let mut settings = Settings::default();
        settings.appearance.dark_theme = "Warm Dark".into();
        let reloaded = Settings::from_json(&settings.to_json().unwrap()).unwrap();
        assert_eq!(reloaded.appearance.dark_theme, "Warm Dark");
    }

    #[test]
    fn fleet_levels_round_trip_and_old_settings_still_load() {
        let mut settings = Settings::default();
        settings.agent.set_tag_access("Web", HostAccess::Autonomous);
        settings.agent.set_tag_access("db", HostAccess::Full);
        settings.agent.fleet_forbidden = vec!["helm uninstall".into()];
        settings.agent.fleet_max_batch = 3;
        settings.agent.fleet_canary_wait_secs = 120;
        assert_eq!(
            settings.agent.tags.get("web"),
            Some(&HostAccess::Autonomous)
        );
        assert!(
            !settings.agent.tags.contains_key("db"),
            "Full is the default"
        );
        let back = Settings::from_json(&settings.to_json().unwrap()).unwrap();
        assert_eq!(back, settings);
        let old = r#"{"agent":{"enabled":true,"hosts":{"x":"read_only"}}}"#;
        let old = Settings::from_json(old).unwrap();
        assert!(old.agent.tags.is_empty() && old.agent.fleet_forbidden.is_empty());
        assert_eq!(old.agent.fleet_max_batch, 5);
        assert_eq!(old.agent.fleet_canary_wait_secs, 60);
    }

    #[test]
    fn host_access_is_kept_only_when_limited() {
        let mut agent = AgentSettings::default();
        assert_eq!(agent.access("h1"), HostAccess::Full);
        agent.set_access("h1", HostAccess::ReadOnly);
        agent.set_access("h2", HostAccess::Off);
        let json = Settings {
            agent: agent.clone(),
            ..Settings::default()
        }
        .to_json()
        .unwrap();
        assert!(json.contains(r#""h1":"read_only""#) && json.contains(r#""h2":"off""#));
        agent.set_access("h1", HostAccess::Full);
        assert_eq!(
            agent.hosts.len(),
            1,
            "full access is the default, not stored"
        );
    }
}
