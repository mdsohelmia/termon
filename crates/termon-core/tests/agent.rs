//! The agent's adapter settings and API key.

use futures_lite::future::block_on;
use termon_core::{ADAPTER_ENV, AppCore};
use termon_settings::AgentSettings;

fn env(config: &termon_agent::AgentConfig, name: &str) -> Option<String> {
    config
        .env
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
}

#[test]
fn the_adapter_follows_settings_and_the_key_stays_in_the_keyring() {
    if std::env::var_os(ADAPTER_ENV).is_some() {
        return; // A development override wins over settings.
    }
    let core = AppCore::start_in_memory().unwrap();
    let agent = core.agent();

    // `npx` is looked up on the login shell's PATH, which depends on the machine.
    match block_on(agent.adapter_config(&AgentSettings::default())) {
        Ok(config) => {
            assert!(config.program.ends_with("/npx"), "{}", config.program);
            assert!(env(&config, "PATH").is_some_and(|path| !path.is_empty()));
            assert_eq!(env(&config, "ANTHROPIC_API_KEY"), None);
        }
        Err(error) => assert!(matches!(error, termon_core::CoreError::NodeMissing)),
    }
    assert!(!block_on(agent.has_api_key()).unwrap());

    let settings = AgentSettings {
        claude_path: Some("/opt/bin/claude".into()),
        adapter_paths: [("claude".to_owned(), "/opt/claude-agent-acp".to_owned())].into(),
        ..AgentSettings::default()
    };
    block_on(agent.set_api_key(Some("  sk-test  ".into()))).unwrap();
    assert!(block_on(agent.has_api_key()).unwrap());
    let config = block_on(agent.adapter_config(&settings)).unwrap();
    assert_eq!(config.program, "/opt/claude-agent-acp");
    assert!(env(&config, "PATH").is_some());
    assert_eq!(
        env(&config, "CLAUDE_CODE_EXECUTABLE").as_deref(),
        Some("/opt/bin/claude")
    );
    assert_eq!(
        env(&config, "ANTHROPIC_API_KEY").as_deref(),
        Some("sk-test")
    );

    block_on(agent.set_api_key(None)).unwrap();
    assert!(!block_on(agent.has_api_key()).unwrap());
    let config = block_on(agent.adapter_config(&settings)).unwrap();
    assert_eq!(env(&config, "ANTHROPIC_API_KEY"), None);
}

#[test]
fn claude_drafts_a_snippet_without_a_server() {
    let core = AppCore::start_in_memory().unwrap();
    let agent = core.agent();
    agent.connect_with(|| {
        termon_agent::AgentClient::connect(termon_agent::testing::scripted_agent().0)
    });
    let idea = block_on(agent.draft_snippet(
        termon_agent::AgentConfig::npx(termon_agent::Provider::Claude).unwrap(),
        "Say a word".into(),
    ))
    .unwrap();
    assert_eq!(idea.name, "Say a word");
    assert_eq!(idea.command, "echo {{word:hi}}");
    assert_eq!(idea.tags, ["test"]);
}

#[test]
fn a_draft_is_read_from_claudes_reply() {
    use termon_core::parse_snippet_idea;
    let idea = parse_snippet_idea(
        "Here you go:\n```json\n{\"name\": \" Disk: usage \", \"command\": \"df -h {{path:/}}\", \
         \"tags\": [\"disk\", \" \"]}\n```",
    )
    .unwrap();
    assert_eq!(idea.name, "Disk: usage");
    assert_eq!(idea.command, "df -h {{path:/}}");
    assert_eq!(idea.tags, ["disk"]);
    // No tags is fine; no command isn't.
    assert!(parse_snippet_idea(r#"{"name": "x", "command": "ls"}"#).is_some());
    assert!(parse_snippet_idea(r#"{"name": "x", "command": " "}"#).is_none());
    assert!(parse_snippet_idea("I can't help with that.").is_none());
}
