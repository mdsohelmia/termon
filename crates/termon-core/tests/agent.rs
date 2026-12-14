//! The agent's adapter settings, per provider; no API key reaches it.

use futures_lite::future::block_on;
use termon_agent::Provider;
use termon_core::{ADAPTER_ENV, AppCore};
use termon_settings::{AgentProvider, AgentSettings, CustomAgent};

fn env(config: &termon_agent::AgentConfig, name: &str) -> Option<String> {
    config
        .env
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
}

#[test]
fn each_provider_gets_its_own_launch() {
    if std::env::var_os(ADAPTER_ENV).is_some() {
        return; // A development override wins over settings.
    }
    let core = AppCore::start_in_memory().unwrap();
    let agent = core.agent();

    // `npx` is looked up on the login shell's PATH, which depends on the machine.
    match block_on(agent.adapter_config(AgentProvider::Claude, &AgentSettings::default())) {
        Ok(config) => {
            assert_eq!(config.provider, Provider::Claude);
            assert!(config.program.ends_with("/npx"), "{}", config.program);
            assert!(
                config
                    .args
                    .iter()
                    .any(|a| a.ends_with("claude-agent-acp@0.117.1")),
                "{:?}",
                config.args
            );
            assert!(env(&config, "PATH").is_some_and(|path| !path.is_empty()));
        }
        Err(error) => assert!(matches!(error, termon_core::CoreError::NodeMissing)),
    }

    let mut settings = AgentSettings {
        claude_path: Some("/opt/bin/claude".into()),
        adapter_paths: [("claude".to_owned(), "/opt/claude-agent-acp".to_owned())].into(),
        ..AgentSettings::default()
    };
    let config = block_on(agent.adapter_config(AgentProvider::Claude, &settings)).unwrap();
    assert_eq!(config.program, "/opt/claude-agent-acp");
    assert!(env(&config, "PATH").is_some());
    assert_eq!(
        env(&config, "CLAUDE_CODE_EXECUTABLE").as_deref(),
        Some("/opt/bin/claude")
    );

    // Custom: the user's command, arguments and environment.
    let error = block_on(agent.adapter_config(AgentProvider::Custom, &settings)).unwrap_err();
    assert!(
        error.to_string().contains("Set the custom agent's command"),
        "{error}"
    );
    settings.custom = CustomAgent {
        name: "Mine".into(),
        command: "/opt/my-acp".into(),
        args: vec!["--acp".into()],
        env: vec![("MODE".into(), "safe".into())],
    };
    let config = block_on(agent.adapter_config(AgentProvider::Custom, &settings)).unwrap();
    assert_eq!(config.provider, Provider::Custom);
    assert_eq!(config.program, "/opt/my-acp");
    assert_eq!(config.args, ["--acp"]);
    assert_eq!(env(&config, "MODE").as_deref(), Some("safe"));
    assert_eq!(env(&config, "CLAUDE_CODE_EXECUTABLE"), None);
}

#[test]
fn no_api_key_reaches_any_agent() {
    let core = AppCore::start_in_memory().unwrap();
    let agent = core.agent();
    assert!(!block_on(agent.has_saved_api_key()).unwrap());
    block_on(agent.save_api_key_for_test("sk-test")).unwrap();
    assert!(block_on(agent.has_saved_api_key()).unwrap());
    let mut settings = AgentSettings {
        adapter_paths: [("claude".to_owned(), "/opt/claude-agent-acp".to_owned())].into(),
        ..AgentSettings::default()
    };
    settings.custom.command = "/opt/my-acp".into();
    for provider in [AgentProvider::Claude, AgentProvider::Custom] {
        let config = block_on(agent.adapter_config(provider, &settings)).unwrap();
        assert_eq!(env(&config, "ANTHROPIC_API_KEY"), None, "{provider:?}");
    }
}

#[test]
fn forgetting_the_saved_key_removes_it() {
    let core = AppCore::start_in_memory().unwrap();
    let agent = core.agent();
    block_on(agent.save_api_key_for_test("sk-test")).unwrap();
    block_on(agent.forget_api_key()).unwrap();
    assert!(!block_on(agent.has_saved_api_key()).unwrap());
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

#[test]
fn a_path_set_for_the_users_own_agent_is_kept() {
    let core = AppCore::start_in_memory().unwrap();
    let agent = core.agent();
    let mut settings = AgentSettings::default();
    settings.custom.command = "/opt/my-acp".into();
    settings.custom.env = vec![("PATH".into(), "/opt/mine/bin".into())];
    let config = block_on(agent.adapter_config(AgentProvider::Custom, &settings)).unwrap();
    let paths: Vec<_> = config.env.iter().filter(|(key, _)| key == "PATH").collect();
    assert_eq!(paths, [&("PATH".to_owned(), "/opt/mine/bin".to_owned())]);
}
