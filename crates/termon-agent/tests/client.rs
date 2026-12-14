//! `AgentClient` against the scripted ACP agent, in process: no adapter, no
//! network.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use termon_agent::testing::scripted_agent;
use termon_agent::{
    Action, AgentClient, AgentConfig, AgentError, AgentEvent, AgentSession, Approver, Backend,
    BoxFuture, CommandResult, Decision, DirEntry, FleetBackend, FleetHost, FleetStop, Level,
    Limits, OptionKind, Outcome, Policy, Progress, SessionSetup, SessionTools, StopReason, Target,
};

/// Commands print themselves.
struct Echo;

impl Backend for Echo {
    fn run_command(&self, command: String) -> BoxFuture<Result<CommandResult, String>> {
        Box::pin(async move {
            Ok(CommandResult {
                status: Some(0),
                stdout: format!("ran {command}"),
                ..CommandResult::default()
            })
        })
    }
    fn read_file(&self, _: String, _: usize) -> BoxFuture<Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }
    fn list_dir(&self, _: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn write_file(&self, _: String, _: String, _: Option<String>) -> BoxFuture<Result<(), String>> {
        Box::pin(async { Err("not in this test".into()) })
    }
}

/// Answers with `answer` and keeps what it was asked.
struct Answer(Decision, Mutex<Vec<Action>>);

impl Approver for Answer {
    fn approve(&self, action: Action) -> BoxFuture<Decision> {
        self.1.lock().unwrap().push(action);
        let answer = self.0;
        Box::pin(async move { answer })
    }
}

fn setup(approver: Arc<Answer>) -> SessionSetup {
    SessionSetup {
        cwd: std::env::temp_dir(),
        tools: SessionTools::Server {
            backend: Arc::new(Echo),
            policy: Policy::default(),
        },
        approver,
        instructions: Some("Work carefully.".into()),
    }
}

async fn next(session: &mut AgentSession) -> AgentEvent {
    tokio::time::timeout(Duration::from_secs(10), session.events.recv())
        .await
        .expect("an event in time")
        .expect("the session is open")
}

/// Every event up to the end of the turn, and how it ended.
async fn turn(session: &mut AgentSession) -> (Vec<AgentEvent>, Result<StopReason, String>) {
    let mut events = Vec::new();
    loop {
        match next(session).await {
            AgentEvent::TurnEnded(ended) => return (events, ended),
            AgentEvent::Options(_) => {}
            event => events.push(event),
        }
    }
}

fn text(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn other_agents_get_the_instructions_in_the_first_prompt() {
    let (agent, seen) = scripted_agent();
    let client = AgentClient::connect_as(termon_agent::Provider::Custom, agent);
    let approver = Arc::new(Answer(Decision::Deny, Mutex::default()));
    let mut session = client
        .new_session(setup(approver))
        .await
        .expect("a session");
    // No Claude-only options, and no system prompt hook.
    let meta = &seen.sessions()[0]["_meta"];
    assert!(meta.get("claudeCode").is_none(), "{meta}");
    assert!(meta.get("systemPrompt").is_none(), "{meta}");

    assert!(session.control.prompt("hello"));
    assert_eq!(turn(&mut session).await.1, Ok(StopReason::Done));
    assert!(session.control.prompt("again"));
    assert_eq!(turn(&mut session).await.1, Ok(StopReason::Done));
    let prompts = seen.prompts();
    assert!(prompts[0].starts_with("Work carefully."), "{prompts:?}");
    assert!(prompts[0].ends_with("hello"), "{prompts:?}");
    // Only the first prompt carries them.
    assert_eq!(prompts[1], "again");
}

#[tokio::test]
async fn every_permission_request_is_refused() {
    for provider in [
        termon_agent::Provider::Claude,
        termon_agent::Provider::Custom,
    ] {
        let (agent, seen) = scripted_agent();
        let client = AgentClient::connect_as(provider, agent);
        let approver = Arc::new(Answer(Decision::Allow, Mutex::default()));
        let mut session = client
            .new_session(setup(approver.clone()))
            .await
            .expect("a session");
        // The first prompt may carry the instructions.
        assert!(session.control.prompt("hello"));
        assert_eq!(turn(&mut session).await.1, Ok(StopReason::Done));
        assert!(session.control.prompt("perm"));
        assert_eq!(turn(&mut session).await.1, Ok(StopReason::Done));
        assert_eq!(
            seen.permission_outcomes(),
            vec![json!({ "outcome": "cancelled" })],
            "{provider:?}"
        );
        // The user was never asked: it isn't one of Termon's tools.
        assert!(approver.1.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn agents_without_the_acp_channel_get_the_tools_over_http() {
    use termon_agent::testing::{Caps, scripted_agent_with};
    let (agent, seen) = scripted_agent_with(Caps {
        acp: false,
        http: true,
    });
    let client = AgentClient::connect_as(termon_agent::Provider::Custom, agent);
    let approver = Arc::new(Answer(Decision::Deny, Mutex::default()));
    let mut session = client
        .new_session(setup(approver))
        .await
        .expect("a session");
    let server = &seen.sessions()[0]["mcpServers"][0];
    assert_eq!(server["type"], "http", "{server}");
    assert!(
        server["url"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:"),
        "{server}"
    );
    assert!(session.control.prompt("hello"));
    assert_eq!(turn(&mut session).await.1, Ok(StopReason::Done));
    assert!(session.control.prompt("tools"));
    let (events, _) = turn(&mut session).await;
    let reply = text(&events);
    assert!(reply.contains("run_command"), "{reply}");
}

#[tokio::test]
async fn an_agent_with_no_way_to_take_the_tools_is_refused() {
    use termon_agent::testing::{Caps, scripted_agent_with};
    let (agent, _) = scripted_agent_with(Caps {
        acp: false,
        http: false,
    });
    let client = AgentClient::connect_as(termon_agent::Provider::Custom, agent);
    let approver = Arc::new(Answer(Decision::Deny, Mutex::default()));
    let Err(AgentError::Start(why)) = client.new_session(setup(approver)).await else {
        panic!("no refusal");
    };
    assert_eq!(why, "This agent can't use Termon's tools.");
}

#[tokio::test]
async fn http_tools_need_the_token() {
    use termon_agent::testing::mcp_post;
    #[derive(Clone)]
    struct Nothing;
    impl rmcp::ServerHandler for Nothing {
        fn get_info(&self) -> rmcp::model::ServerConfig {
            rmcp::model::ServerConfig::new(
                rmcp::model::ServerCapabilities::builder()
                    .enable_tools()
                    .build(),
            )
        }
    }
    let served = termon_agent::http_tools::serve(Nothing)
        .await
        .expect("served");
    assert!(served.url.starts_with("http://127.0.0.1:"));
    assert_eq!(served.token.len(), 64);
    let (status, _) = mcp_post(&served.url, None, "tools/list").await;
    assert_eq!(status, 401);
    let (status, _) = mcp_post(&served.url, Some("wrong"), "tools/list").await;
    assert_eq!(status, 401);
    let (status, body) = mcp_post(&served.url, Some(&served.token), "tools/list").await;
    assert_eq!(status, 200, "{body}");
    // Gone with its owner.
    let url = served.url.clone();
    drop(served);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(mcp_post(&url, Some("x"), "tools/list").await.0, 0);
}

#[tokio::test]
async fn sessions_are_isolated_and_stream_replies() {
    let (agent, seen) = scripted_agent();
    let client = AgentClient::connect(agent);
    let approver = Arc::new(Answer(Decision::Deny, Mutex::default()));
    let mut session = client
        .new_session(setup(approver))
        .await
        .expect("a session");

    // Isolated from the user's Claude setup, with the termon tools over ACP.
    let params = &seen.sessions()[0];
    let options = &params["_meta"]["claudeCode"]["options"];
    assert_eq!(options["tools"], json!([]));
    assert_eq!(options["settingSources"], json!([]));
    assert_eq!(options["strictMcpConfig"], json!(true));
    assert_eq!(options["skills"], json!([]));
    // Termon's instructions are added to Claude Code's prompt.
    assert_eq!(
        params["_meta"]["systemPrompt"],
        json!({ "append": "Work carefully." })
    );
    let servers = params["mcpServers"].as_array().expect("mcp servers");
    assert_eq!(servers.len(), 1, "{params}");
    assert_eq!(servers[0]["name"], "termon");
    assert_eq!(servers[0]["type"], "acp");

    // The model and effort settings come first, without Claude's modes.
    let AgentEvent::Options(options) = next(&mut session).await else {
        panic!("no settings")
    };
    assert_eq!(
        options
            .iter()
            .map(|o| (o.kind, o.current.as_str(), o.choices.len()))
            .collect::<Vec<_>>(),
        [
            (OptionKind::Model, "opus", 2),
            (OptionKind::Effort, "high", 3)
        ]
    );
    assert!(session.control.set_option("effort", "low"));
    let AgentEvent::Options(options) = next(&mut session).await else {
        panic!("no new settings")
    };
    assert_eq!(options[1].current, "low");
    assert!(session.control.set_option("nonsense", "x"));
    assert!(matches!(next(&mut session).await, AgentEvent::Notice(_)));

    assert!(session.control.prompt("uptime?"));
    let (events, ended) = turn(&mut session).await;
    assert!(events.contains(&AgentEvent::Title("uptime?".into())));
    assert_eq!(ended, Ok(StopReason::Done));
    assert_eq!(text(&events), "You said: uptime?");
    let Some(AgentEvent::Plan(plan)) = events.iter().find(|e| matches!(e, AgentEvent::Plan(_)))
    else {
        panic!("no plan in {events:?}")
    };
    assert!(plan[0].done && !plan[0].active);
    assert!(!plan[1].done && plan[1].active);

    // Stop ends a turn that's still going.
    assert!(session.control.prompt("wait"));
    assert_eq!(
        next(&mut session).await,
        AgentEvent::Text("Working…".into())
    );
    assert!(session.control.cancel());
    let (_, ended) = turn(&mut session).await;
    assert_eq!(ended, Ok(StopReason::Cancelled));
}

#[tokio::test]
async fn tool_calls_over_acp_pass_the_gate_and_the_user() {
    let (agent, _) = scripted_agent();
    let client = AgentClient::connect(agent);

    let allow = Arc::new(Answer(Decision::Allow, Mutex::default()));
    let mut session = client.new_session(setup(allow.clone())).await.unwrap();
    assert!(session.control.prompt("run uptime"));
    let (events, ended) = turn(&mut session).await;
    assert_eq!(ended, Ok(StopReason::Done));
    assert_eq!(text(&events), "exit status: 0\nstdout:\nran uptime\n");
    assert_eq!(
        *allow.1.lock().unwrap(),
        [Action::RunCommand {
            command: "uptime".into()
        }]
    );
    assert!(events.contains(&AgentEvent::ToolFinished {
        id: "call-1".into(),
        ok: true
    }));
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::Audit(entry) if entry.outcome == Outcome::Ran { ok: true }
    )));

    // A second session on the same adapter, whose user says no.
    let deny = Arc::new(Answer(Decision::Deny, Mutex::default()));
    let mut session = client.new_session(setup(deny)).await.unwrap();
    assert!(session.control.prompt("run reboot"));
    let (events, _) = turn(&mut session).await;
    assert!(text(&events).contains("declined"), "{events:?}");
    assert!(events.contains(&AgentEvent::ToolFinished {
        id: "call-2".into(),
        ok: false
    }));
}

#[tokio::test]
async fn a_missing_adapter_fails_to_start() {
    let config = AgentConfig::installed(
        termon_agent::Provider::Claude,
        "/nonexistent/termon-test-adapter",
    );
    let client = AgentClient::start(&config).expect("the client");
    let approver = Arc::new(Answer(Decision::Deny, Mutex::default()));
    let Err(error) = client.new_session(setup(approver)).await else {
        panic!("a session without an adapter")
    };
    let AgentError::Start(why) = error else {
        panic!("{error:?}")
    };
    assert!(why.contains("termon-test-adapter"), "{why}");
}

/// One `Ask` host, `web-01`, whose commands all succeed; no canary wait.
struct OneHost(Mutex<Vec<String>>);

impl FleetBackend for OneHost {
    fn resolve(&self, _: Target) -> BoxFuture<Result<Vec<FleetHost>, String>> {
        Box::pin(async {
            Ok(vec![FleetHost {
                id: "w1".into(),
                name: "web-01".into(),
                address: "root@web-01".into(),
                os: None,
                tags: vec![],
                level: Level::Ask,
                problem: None,
            }])
        })
    }
    fn run(&self, _: String, command: String) -> BoxFuture<Result<CommandResult, String>> {
        self.0.lock().unwrap().push(command);
        Box::pin(async {
            Ok(CommandResult {
                status: Some(0),
                ..CommandResult::default()
            })
        })
    }
    fn read_file(
        &self,
        _: String,
        _: String,
        _: usize,
    ) -> BoxFuture<Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }
    fn list_dir(&self, _: String, _: String) -> BoxFuture<Result<Vec<DirEntry>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn forbidden_patterns(&self) -> Vec<String> {
        Vec::new()
    }
    fn plan_limits(&self) -> Limits {
        Limits {
            canary_wait_secs: 0,
            ..Limits::default()
        }
    }
    fn record(&self, _: termon_agent::FleetRecord) {}
}

#[tokio::test]
async fn the_scripted_agent_submits_a_plan_as_json() {
    let (agent, _) = scripted_agent();
    let client = AgentClient::connect(agent);
    let allow = Arc::new(Answer(Decision::Allow, Mutex::default()));
    let fleet = Arc::new(OneHost(Mutex::default()));
    let mut session = client
        .new_session(SessionSetup {
            cwd: std::env::temp_dir(),
            tools: SessionTools::Fleet {
                backend: fleet.clone(),
                stop: FleetStop::new(),
            },
            approver: allow.clone(),
            instructions: None,
        })
        .await
        .unwrap();
    let plan = json!({
        "title": "Reload nginx", "why": "config changed", "target": "web-01",
        "steps": [{"name": "reload", "command": "systemctl reload nginx",
                   "check": {"command": "systemctl is-active nginx"},
                   "rollback": "systemctl reload nginx"}],
        "verify": {"command": "systemctl is-active nginx"},
        "strategy": {"wait_after_canary_secs": 0}
    });
    assert!(session.control.prompt(format!("plan {plan}")));
    let (events, ended) = turn(&mut session).await;
    assert_eq!(ended, Ok(StopReason::Done));
    assert!(
        text(&events).starts_with("Plan “Reload nginx”: done on all 1 hosts."),
        "{events:?}"
    );
    assert!(matches!(
        allow.1.lock().unwrap().as_slice(),
        [Action::RunPlan { review, starts_in: None }] if review.plan.title == "Reload nginx"
    ));
    assert_eq!(
        fleet.0.lock().unwrap()[0],
        "systemctl reload nginx",
        "the step ran first"
    );
    assert!(events.contains(&AgentEvent::Rollout(Progress::Finished {
        ok: true,
        ending: termon_rollout::Ending::Completed
    })));
}
