//! The ACP agents Termon can run, and what differs between them: how each
//! starts, how its own tools are switched off, how it gets Termon's
//! instructions, and how Termon names it.

/// Which ACP agent a client talks to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Provider {
    #[default]
    Claude,
    Codex,
    Gemini,
    /// The user's own ACP agent: Termon can't switch off its own tools.
    Custom,
}

/// What Termon knows about one agent.
#[derive(Debug, PartialEq, Eq)]
pub struct Profile {
    /// "Claude Code".
    pub name: &'static str,
    /// Where what you write goes: "sent to Anthropic".
    pub privacy: &'static str,
    /// What to do when the agent isn't signed in. Termon does no sign-in.
    pub sign_in: &'static str,
    /// Offered in the menus. Only agents shown (live) to keep Termon's
    /// promise — no shell or files of this computer — are.
    pub shipped: bool,
    /// The tested adapter, run with `npx`: package, version, extra args.
    pub launch: Option<(&'static str, &'static str, &'static [&'static str])>,
    /// Termon's instructions go into the agent's system prompt; without
    /// the hook they go before the first prompt.
    pub system_prompt_hook: bool,
    /// An ACP auth method to select (one the agent already has); Termon
    /// passes no credentials.
    pub auth_method: Option<&'static str>,
}

/// `provider`'s profile.
pub fn profile(provider: Provider) -> &'static Profile {
    match provider {
        Provider::Claude => &CLAUDE,
        Provider::Codex => &CODEX,
        Provider::Gemini => &GEMINI,
        Provider::Custom => &CUSTOM,
    }
}

static CLAUDE: Profile = Profile {
    name: "Claude Code",
    privacy: "sent to Anthropic",
    sign_in: "Run `claude` in a terminal and sign in, then try again.",
    shipped: true,
    launch: Some(("@agentclientprotocol/claude-agent-acp", "0.117.1", &[])),
    system_prompt_hook: true,
    auth_method: None,
};

/// Not offered until its live test passes: its safest modes may still
/// read files on this computer.
static CODEX: Profile = Profile {
    name: "Codex",
    privacy: "sent to OpenAI",
    sign_in: "Run `codex login` in a terminal, then try again.",
    shipped: false,
    launch: Some(("@zed-industries/codex-acp", "0.16.0", &[])),
    system_prompt_hook: false,
    auth_method: None,
};

/// Not offered until its live test passes.
static GEMINI: Profile = Profile {
    name: "Gemini CLI",
    privacy: "sent to Google",
    sign_in: "Run `gemini` in a terminal and sign in, then try again.",
    shipped: false,
    launch: Some(("@google/gemini-cli", "0.73.0", &["--experimental-acp"])),
    system_prompt_hook: false,
    auth_method: Some("oauth-personal"),
};

static CUSTOM: Profile = Profile {
    name: "Custom agent",
    privacy: "sent to the agent's provider",
    sign_in: "Sign in with the agent's own tools, then try again.",
    shipped: true,
    launch: None,
    system_prompt_hook: false,
    auth_method: None,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_claude_and_custom_are_offered() {
        let offered: Vec<_> = [
            Provider::Claude,
            Provider::Codex,
            Provider::Gemini,
            Provider::Custom,
        ]
        .into_iter()
        .filter(|p| profile(*p).shipped)
        .collect();
        assert_eq!(offered, [Provider::Claude, Provider::Custom]);
        let claude = profile(Provider::Claude);
        assert_eq!(claude.name, "Claude Code");
        assert_eq!(claude.privacy, "sent to Anthropic");
        assert_eq!(
            claude.launch,
            Some(("@agentclientprotocol/claude-agent-acp", "0.117.1", &[][..]))
        );
        assert!(claude.system_prompt_hook);
        assert_eq!(profile(Provider::Codex).privacy, "sent to OpenAI");
        assert_eq!(profile(Provider::Gemini).privacy, "sent to Google");
        let custom = profile(Provider::Custom);
        assert_eq!(custom.privacy, "sent to the agent's provider");
        assert!(custom.launch.is_none() && !custom.system_prompt_hook);
    }
}
