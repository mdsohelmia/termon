//! Which ACP agent a thread runs: the ones offered, their names, and the
//! user's own agent's one-time OK (docs/AI_AGENT.md).

use termon_settings::{AgentProvider, AgentSettings};

/// The question asked before the user's own agent first runs.
pub(crate) const CUSTOM_WARNING: &str = "Termon can't switch off this agent's own tools. It may \
     run commands or read files on this computer without Termon. Use it anyway?";

/// The agents a panel offers: shipped profiles, and the user's own agent
/// on a tab (never Fleet: Termon can't fence it in), once its command is set.
pub(crate) fn offered(settings: &AgentSettings, fleet: bool) -> Vec<AgentProvider> {
    let mut offered: Vec<AgentProvider> = [
        AgentProvider::Claude,
        AgentProvider::Codex,
        AgentProvider::Gemini,
    ]
    .into_iter()
    .filter(|p| termon_agent::profile(termon_core::provider_of(*p)).shipped)
    .collect();
    if !fleet && !settings.custom.command.trim().is_empty() {
        offered.push(AgentProvider::Custom);
    }
    offered
}

/// The user's own agent was allowed once, with this command and arguments.
pub(crate) fn custom_trusted(settings: &AgentSettings) -> bool {
    let key = settings.custom.trust_key();
    !settings.custom.command.trim().is_empty() && settings.custom_trusted.contains(&key)
}

/// The agent a new panel starts with: the saved one if it's offered (and,
/// for the user's own, allowed), else Claude Code.
pub(crate) fn starting_provider(settings: &AgentSettings, fleet: bool) -> AgentProvider {
    let wanted = if fleet {
        settings.fleet_provider
    } else {
        settings.provider
    };
    let allowed = wanted != AgentProvider::Custom || custom_trusted(settings);
    if allowed && offered(settings, fleet).contains(&wanted) {
        wanted
    } else {
        AgentProvider::Claude
    }
}

/// What the panel calls `provider`: its profile's name, or the user's own.
pub(crate) fn agent_name(provider: AgentProvider, settings: &AgentSettings) -> String {
    let name = settings.custom.name.trim();
    if provider == AgentProvider::Custom && !name.is_empty() {
        name.to_owned()
    } else {
        termon_agent::profile(termon_core::provider_of(provider))
            .name
            .to_owned()
    }
}

/// Where what you write goes: "sent to Anthropic".
pub(crate) fn privacy(provider: AgentProvider) -> &'static str {
    termon_agent::profile(termon_core::provider_of(provider)).privacy
}

/// A start that failed for want of a sign-in.
pub(crate) fn about_sign_in(error: &str) -> bool {
    let error = error.to_lowercase();
    [
        "auth",
        "login",
        "log in",
        "logged in",
        "sign in",
        "signed in",
        "sign-in",
    ]
    .iter()
    .any(|word| error.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_own_agent_is_named_and_offered_on_tabs_only() {
        let mut settings = AgentSettings::default();
        assert_eq!(offered(&settings, false), [AgentProvider::Claude]);
        assert_eq!(agent_name(AgentProvider::Custom, &settings), "Custom agent");
        settings.custom.command = "/opt/my-acp".into();
        settings.custom.name = "Mine".into();
        assert_eq!(
            offered(&settings, false),
            [AgentProvider::Claude, AgentProvider::Custom]
        );
        assert_eq!(offered(&settings, true), [AgentProvider::Claude]);
        assert_eq!(agent_name(AgentProvider::Custom, &settings), "Mine");
        // Saved but never allowed: Claude Code runs until it's allowed.
        settings.provider = AgentProvider::Custom;
        assert_eq!(starting_provider(&settings, false), AgentProvider::Claude);
        settings.custom_trusted = vec![settings.custom.trust_key()];
        assert_eq!(starting_provider(&settings, false), AgentProvider::Custom);
        // Allowed with these arguments only: `npx` alone runs any package.
        settings.custom.args = vec!["--other".into()];
        assert_eq!(starting_provider(&settings, false), AgentProvider::Claude);
        settings.custom.args.clear();
        // Fleet never runs it, and hidden profiles aren't started.
        settings.fleet_provider = AgentProvider::Custom;
        assert_eq!(starting_provider(&settings, true), AgentProvider::Claude);
        settings.provider = AgentProvider::Codex;
        assert_eq!(starting_provider(&settings, false), AgentProvider::Claude);
    }

    #[test]
    fn sign_in_errors_get_the_hint() {
        assert!(about_sign_in("auth_required"));
        assert!(about_sign_in("Not logged in · Please run /login"));
        assert!(about_sign_in("Please Sign In first"));
        assert!(!about_sign_in("connection refused"));
    }
}
