//! The fleet backend against the test SSH server: commands run without a
//! terminal; a host that would need a question is reported, never asked.

use std::sync::Arc;
use std::time::Duration;

use futures_lite::future::block_on;
use termon_agent::{FleetBackend, Level, Target};
use termon_core::{AppCore, JobKind, PasswordChange, PtySize, Secret, SessionEvent};
use termon_hosts::{AuthMethod, HostDraft, HostId};
use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

fn add_host(core: &AppCore, port: u16, password: Option<&str>) -> HostId {
    let draft = HostDraft {
        hostname: "127.0.0.1".into(),
        port: port.to_string(),
        username: USER.into(),
        auth_method: AuthMethod::Password,
        ..HostDraft::default()
    };
    let change = match password {
        Some(password) => PasswordChange::Set(Secret::new(password)),
        None => PasswordChange::default(),
    };
    block_on(core.hosts().create(draft, change)).unwrap().id
}

/// Trusts the server's key as a terminal tab would after the user said yes.
fn trust(core: &AppCore, rt: &tokio::runtime::Runtime, server: &TestServer, host: HostId) {
    let mut session = core.sessions().open(host, PtySize::cells(80, 24));
    rt.block_on(async {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(10), session.events.recv())
                .await
                .expect("no session event in time")
                .expect("the session ended");
            match event {
                SessionEvent::TrustHostKey { key, reply } => {
                    assert_eq!(key.fingerprint, server.fingerprint());
                    reply.send(true).unwrap();
                }
                SessionEvent::Connected { .. } => return,
                SessionEvent::Failed(failure) => panic!("{failure:?}"),
                _ => {}
            }
        }
    });
}

#[test]
fn an_unknown_host_key_is_reported_not_asked_and_a_trusted_host_runs_commands() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, server.port, Some(PASSWORD));
    let fleet: Arc<dyn FleetBackend> = Arc::new(core.agent().fleet_servers(
        Default::default(),
        Target::All,
        JobKind::Chat,
    ));

    let hosts = rt.block_on(fleet.resolve(Target::All)).unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].level, Level::Ask);
    assert_eq!(hosts[0].id, host.to_string());

    // Unknown key: no question, a reason; nothing was trusted.
    let error = rt
        .block_on(fleet.run(host.to_string(), "uptime".into()))
        .unwrap_err();
    assert!(
        error.starts_with("needs sign-in") && error.contains("host key"),
        "{error}"
    );
    assert!(
        block_on(core.known_hosts().get("127.0.0.1", server.port))
            .unwrap()
            .is_none()
    );
    let hosts = rt.block_on(fleet.resolve(Target::All)).unwrap();
    assert!(
        hosts[0]
            .problem
            .as_deref()
            .unwrap_or("")
            .contains("host key")
    );

    // Trusted (as a terminal tab would after the user said yes): it runs.
    trust(&core, &rt, &server, host);
    let fleet: Arc<dyn FleetBackend> = Arc::new(core.agent().fleet_servers(
        Default::default(),
        Target::All,
        JobKind::Chat,
    ));
    let out = rt
        .block_on(fleet.run(host.to_string(), "echo hi".into()))
        .unwrap();
    assert_eq!(out.status, Some(0));
    assert!(
        server.seen().commands.iter().any(|c| c == "echo hi"),
        "ran without a terminal"
    );
    let hosts = rt.block_on(fleet.resolve(Target::All)).unwrap();
    assert_eq!(hosts[0].problem, None);

    // The connection is reused for the next command.
    let before = server.open_connections();
    let out = rt
        .block_on(fleet.run(host.to_string(), "echo again".into()))
        .unwrap();
    assert_eq!(out.status, Some(0));
    assert_eq!(server.open_connections(), before);
    drop(rt);
}

#[test]
fn a_command_given_up_on_ends_on_the_server_and_problems_ignore_id_case() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, server.port, Some(PASSWORD));

    // An id in capitals still names the host and records its problem.
    let fleet = core
        .agent()
        .fleet_servers(Default::default(), Target::All, JobKind::Chat);
    let shouted = host.to_string().to_uppercase();
    let error = rt
        .block_on(fleet.run(shouted, "uptime".into()))
        .unwrap_err();
    assert!(error.starts_with("needs sign-in"), "{error}");
    let hosts = rt.block_on(fleet.resolve(Target::All)).unwrap();
    assert!(hosts[0].problem.is_some());

    // Stopping a running command (dropping its future) ends it remotely.
    trust(&core, &rt, &server, host);
    let fleet = core
        .agent()
        .fleet_servers(Default::default(), Target::All, JobKind::Chat);
    let run = fleet.run(host.to_string(), "hang".into());
    rt.block_on(async {
        assert!(
            tokio::time::timeout(Duration::from_millis(500), run)
                .await
                .is_err()
        );
        let closed = async {
            while !server.seen().closed.iter().any(|c| c == "hang") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(1), closed)
            .await
            .expect("the server saw the command's channel close");
    });
    let out = rt
        .block_on(fleet.run(host.to_string(), "echo still here".into()))
        .unwrap();
    assert_eq!(out.stdout, "still here\n");
    drop(rt);
}

#[test]
fn a_host_without_a_saved_password_is_reported_not_asked() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    // Trust the key through a host that has the password, then try one
    // without it at the same address.
    let saved = add_host(&core, server.port, Some(PASSWORD));
    trust(&core, &rt, &server, saved);
    let host = add_host(&core, server.port, None);
    let fleet = core
        .agent()
        .fleet_servers(Default::default(), Target::All, JobKind::Chat);

    let error = rt
        .block_on(fleet.run(host.to_string(), "echo hi".into()))
        .unwrap_err();
    assert!(
        error.starts_with("needs sign-in") && error.contains("password"),
        "{error}"
    );
    assert!(!server.seen().commands.iter().any(|c| c == "echo hi"));
    drop(rt);
}

#[test]
fn levels_follow_the_agent_settings_and_off_hosts_are_left_out() {
    use termon_settings::{AgentSettings, HostAccess};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    let a = add_host(&core, 2201, None);
    let b = add_host(&core, 2202, None);
    let mut settings = AgentSettings::default();
    settings.hosts.insert(a.to_string(), HostAccess::Autonomous);
    settings.hosts.insert(b.to_string(), HostAccess::Off);
    settings.fleet_forbidden = vec!["rm -rf".into()];
    settings.fleet_max_batch = 99;
    settings.fleet_canary_wait_secs = 9999;
    let rules = termon_core::fleet_rules(&settings);
    assert_eq!(rules.levels, termon_core::fleet_levels(&settings));
    assert_eq!(
        rules.limits,
        termon_rollout::Limits {
            max_batch: termon_rollout::MAX_BATCH,
            canary_wait_secs: termon_rollout::MAX_WAIT_SECS,
        },
        "out-of-range settings are clamped"
    );
    let fleet = core
        .agent()
        .fleet_servers(rules, Target::All, JobKind::Chat);

    let hosts = rt.block_on(fleet.resolve(Target::All)).unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].id, a.to_string());
    assert_eq!(hosts[0].level, Level::Autonomous);
    assert_eq!(fleet.forbidden_patterns(), vec!["rm -rf".to_owned()]);
    assert_eq!(fleet.plan_limits().max_batch, termon_rollout::MAX_BATCH);

    let error = rt
        .block_on(fleet.run("not-an-id".into(), "uptime".into()))
        .unwrap_err();
    assert!(error.contains("isn’t a host id"), "{error}");
}

#[test]
fn new_rules_apply_to_the_same_backend() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, 22, None);
    let servers = core
        .agent()
        .fleet_servers(Default::default(), Target::All, JobKind::Chat);
    let fleet: Arc<dyn FleetBackend> = Arc::new(servers.clone());
    assert_eq!(rt.block_on(fleet.resolve(Target::All)).unwrap().len(), 1);
    assert!(fleet.forbidden_patterns().is_empty());

    let mut levels = termon_agent::Levels::default();
    levels.hosts.insert(host.to_string(), Level::Off);
    let limits = termon_rollout::Limits {
        max_batch: 2,
        canary_wait_secs: 30,
    };
    servers.set_rules(termon_core::FleetRules {
        levels,
        forbidden: vec!["reboot".into()],
        limits,
    });
    assert!(rt.block_on(fleet.resolve(Target::All)).unwrap().is_empty());
    assert_eq!(fleet.forbidden_patterns(), vec!["reboot".to_owned()]);
    assert_eq!(fleet.plan_limits(), limits);
}

fn add_tagged(core: &AppCore, name: &str, tag: &str) -> HostId {
    let draft = HostDraft {
        name: name.into(),
        hostname: "127.0.0.1".into(),
        port: "22".into(),
        username: USER.into(),
        tags: tag.into(),
        ..HostDraft::default()
    };
    block_on(core.hosts().create(draft, PasswordChange::default()))
        .unwrap()
        .id
}

#[test]
fn the_threads_scope_bounds_every_target() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    add_tagged(&core, "web-01", "web");
    add_tagged(&core, "db-01", "db");
    let fleet: Arc<dyn FleetBackend> = Arc::new(core.agent().fleet_servers(
        Default::default(),
        Target::Tag("web".into()),
        JobKind::Chat,
    ));
    let names = |target: Target| -> Vec<String> {
        rt.block_on(fleet.resolve(target))
            .unwrap()
            .into_iter()
            .map(|h| h.name)
            .collect()
    };
    // `all` is all in scope; a host outside it is like an Off host.
    assert_eq!(names(Target::All), ["web-01"]);
    assert!(names(Target::Host("db-01".into())).is_empty());
    assert!(names(Target::Tag("db".into())).is_empty());
}

#[test]
fn hosts_outside_a_group_scope_are_off() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    let prod = block_on(core.hosts().create_group("Prod".into())).unwrap();
    for (name, group) in [("web-01", Some(prod.id)), ("db-01", None)] {
        let draft = HostDraft {
            name: name.into(),
            hostname: "127.0.0.1".into(),
            port: "22".into(),
            username: USER.into(),
            group_id: group,
            ..HostDraft::default()
        };
        block_on(core.hosts().create(draft, PasswordChange::default())).unwrap();
    }
    let fleet: Arc<dyn FleetBackend> = Arc::new(core.agent().fleet_servers(
        Default::default(),
        Target::parse("group:prod").unwrap(),
        JobKind::Chat,
    ));
    let names = |target: Target| -> Vec<String> {
        rt.block_on(fleet.resolve(target))
            .unwrap()
            .into_iter()
            .map(|h| h.name)
            .collect()
    };
    assert_eq!(names(Target::All), ["web-01"]);
    assert!(names(Target::Host("db-01".into())).is_empty());
    assert_eq!(names(Target::Group(prod.id.to_string())), ["web-01"]);
}

#[test]
fn a_read_outside_the_scope_is_refused_without_asking() {
    use termon_agent::AgentEvent;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    add_tagged(&core, "web-01", "web");
    add_tagged(&core, "db-01", "db");
    let agent = core.agent();
    agent.connect_with(|| {
        termon_agent::AgentClient::connect(termon_agent::testing::scripted_agent().0)
    });
    let backend =
        Arc::new(agent.fleet_servers(Default::default(), Target::Tag("web".into()), JobKind::Chat));
    let (approver, mut asks) = termon_agent::approvals();
    let mut session = rt
        .block_on(agent.open_fleet_session(
            termon_agent::AgentConfig::npx(termon_agent::Provider::Claude).unwrap(),
            backend,
            termon_agent::FleetStop::new(),
            "tag:web".into(),
            approver,
        ))
        .unwrap();
    assert!(session.control.prompt("fread db-01 /etc/hostname"));
    let said = rt.block_on(async {
        let mut said = String::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(10), session.events.recv())
                .await
                .expect("no event in time")
                .expect("the session ended");
            match event {
                AgentEvent::Text(text) => said.push_str(&text),
                AgentEvent::TurnEnded(_) => return said,
                _ => {}
            }
        }
    });
    assert!(said.contains("No host named “db-01”"), "{said}");
    assert!(asks.try_recv().is_err(), "nothing was asked");
}

#[test]
fn a_plan_reads_hosts_limits_and_patterns_from_one_snapshot() {
    use termon_settings::{AgentSettings, HostAccess};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    let a = add_tagged(&core, "web-01", "web");
    add_tagged(&core, "db-01", "db");
    let servers =
        core.agent()
            .fleet_servers(Default::default(), Target::Tag("web".into()), JobKind::Chat);
    let mut settings = AgentSettings::default();
    settings.hosts.insert(a.to_string(), HostAccess::Autonomous);
    settings.fleet_forbidden = vec!["reboot".into()];
    settings.fleet_max_batch = 3;
    settings.fleet_canary_wait_secs = 30;
    servers.set_rules(termon_core::fleet_rules(&settings));

    let view = rt.block_on(servers.plan_view(Target::All)).unwrap();
    let hosts: Vec<_> = view
        .hosts
        .iter()
        .map(|h| (h.name.as_str(), h.level))
        .collect();
    assert_eq!(hosts, [("web-01", Level::Autonomous)], "within the scope");
    assert_eq!(view.forbidden, vec!["reboot".to_owned()]);
    assert_eq!(
        view.limits,
        termon_rollout::Limits {
            max_batch: 3,
            canary_wait_secs: 30
        }
    );
}

#[test]
fn a_plan_outside_the_scope_is_refused_without_asking() {
    use termon_agent::AgentEvent;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    add_tagged(&core, "web-01", "web");
    add_tagged(&core, "db-01", "db");
    let agent = core.agent();
    agent.connect_with(|| {
        termon_agent::AgentClient::connect(termon_agent::testing::scripted_agent().0)
    });
    let backend =
        Arc::new(agent.fleet_servers(Default::default(), Target::Tag("web".into()), JobKind::Chat));
    let (approver, mut asks) = termon_agent::approvals();
    let mut session = rt
        .block_on(agent.open_fleet_session(
            termon_agent::AgentConfig::npx(termon_agent::Provider::Claude).unwrap(),
            backend,
            termon_agent::FleetStop::new(),
            "tag:web".into(),
            approver,
        ))
        .unwrap();
    let plan = serde_json::json!({
        "title": "Reload nginx", "why": "config changed", "target": "db-01",
        "steps": [{"name": "reload", "command": "systemctl reload nginx",
                   "check": {"command": "systemctl is-active nginx"},
                   "rollback": "systemctl reload nginx"}],
        "verify": {"command": "systemctl is-active nginx"}
    });
    assert!(session.control.prompt(format!("plan {plan}")));
    let (said, audited) = rt.block_on(async {
        let (mut said, mut audited) = (String::new(), Vec::new());
        loop {
            let event = tokio::time::timeout(Duration::from_secs(10), session.events.recv())
                .await
                .expect("no event in time")
                .expect("the session ended");
            match event {
                AgentEvent::Text(text) => said.push_str(&text),
                AgentEvent::Audit(entry) => audited.push(entry),
                AgentEvent::TurnEnded(_) => return (said, audited),
                _ => {}
            }
        }
    });
    assert!(said.contains("No hosts match `db-01`"), "{said}");
    assert!(asks.try_recv().is_err(), "nothing was asked");
    assert!(
        matches!(audited.as_slice(), [e] if e.tool == "submit_plan"
            && e.outcome == termon_agent::Outcome::Forbidden),
        "{audited:?}"
    );
}

#[test]
fn a_health_check_caps_every_host_at_read_only_even_after_new_rules() {
    use termon_settings::{AgentSettings, HostAccess};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    let a = add_tagged(&core, "web-01", "web");
    let b = add_tagged(&core, "web-02", "web");
    let mut settings = AgentSettings::default();
    settings.hosts.insert(a.to_string(), HostAccess::Autonomous);
    // web-02 is at the default level (Ask).
    let servers = core.agent().fleet_servers(
        termon_core::fleet_rules(&settings),
        Target::All,
        JobKind::Health,
    );
    assert!(servers.read_only());
    let levels = |servers: &termon_core::FleetServers| -> Vec<(String, Level)> {
        rt.block_on(servers.resolve(Target::All))
            .unwrap()
            .into_iter()
            .map(|h| (h.name, h.level))
            .collect()
    };
    let read_only = vec![
        ("web-01".to_owned(), Level::ReadOnly),
        ("web-02".to_owned(), Level::ReadOnly),
    ];
    assert_eq!(levels(&servers), read_only);
    let view = rt.block_on(servers.plan_view(Target::All)).unwrap();
    assert!(view.hosts.iter().all(|h| h.level == Level::ReadOnly));

    // New Settings don't lift the cap; Off still leaves a host out.
    settings.hosts.insert(b.to_string(), HostAccess::Autonomous);
    servers.set_rules(termon_core::fleet_rules(&settings));
    assert_eq!(levels(&servers), read_only);
    settings.hosts.insert(b.to_string(), HostAccess::Off);
    servers.set_rules(termon_core::fleet_rules(&settings));
    assert_eq!(levels(&servers), [("web-01".to_owned(), Level::ReadOnly)]);

    // A chat thread isn't capped.
    let chat = core.agent().fleet_servers(
        termon_core::fleet_rules(&settings),
        Target::All,
        JobKind::Chat,
    );
    assert!(!chat.read_only());
    assert_eq!(levels(&chat), [("web-01".to_owned(), Level::Autonomous)]);
}

#[test]
fn a_health_check_refuses_changes_and_plans_on_an_autonomous_host() {
    use termon_agent::AgentEvent;
    use termon_settings::{AgentSettings, HostAccess};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    let a = add_tagged(&core, "web-01", "web");
    let mut settings = AgentSettings::default();
    settings.hosts.insert(a.to_string(), HostAccess::Autonomous);
    let agent = core.agent();
    agent.connect_with(|| {
        termon_agent::AgentClient::connect(termon_agent::testing::scripted_agent().0)
    });
    let backend = Arc::new(agent.fleet_servers(
        termon_core::fleet_rules(&settings),
        Target::All,
        JobKind::Health,
    ));
    let (approver, mut asks) = termon_agent::approvals();
    let mut session = rt
        .block_on(agent.open_fleet_session(
            termon_agent::AgentConfig::npx(termon_agent::Provider::Claude).unwrap(),
            backend,
            termon_agent::FleetStop::new(),
            "all".into(),
            approver,
        ))
        .unwrap();
    let mut turn = |prompt: String| {
        assert!(session.control.prompt(prompt));
        rt.block_on(async {
            let (mut said, mut audited) = (String::new(), Vec::new());
            loop {
                let event = tokio::time::timeout(Duration::from_secs(10), session.events.recv())
                    .await
                    .expect("no event in time")
                    .expect("the session ended");
                match event {
                    AgentEvent::Text(text) => said.push_str(&text),
                    AgentEvent::Audit(entry) => audited.push(entry),
                    AgentEvent::TurnEnded(_) => return (said, audited),
                    _ => {}
                }
            }
        })
    };

    // Refused before any connection: nothing reaches a server.
    let (said, audited) = turn("fleet web-01 systemctl restart nginx".into());
    assert!(said.contains("read-only"), "{said}");
    assert!(
        matches!(audited.as_slice(), [e] if e.tool == "fleet_run"
            && e.outcome == termon_agent::Outcome::Forbidden),
        "{audited:?}"
    );

    let plan = serde_json::json!({
        "title": "Reload nginx", "why": "config changed", "target": "web-01",
        "steps": [{"name": "reload", "command": "systemctl reload nginx",
                   "check": {"command": "systemctl is-active nginx"},
                   "rollback": "systemctl reload nginx"}],
        "verify": {"command": "systemctl is-active nginx"}
    });
    let (said, audited) = turn(format!("plan {plan}"));
    assert!(said.contains("read-only health check"), "{said}");
    assert!(
        matches!(audited.as_slice(), [e] if e.tool == "submit_plan"
            && e.outcome == termon_agent::Outcome::Forbidden),
        "{audited:?}"
    );
    assert!(asks.try_recv().is_err(), "nothing was asked");
}

#[test]
fn bypass_lifts_only_ask_hosts() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    let ask = add_tagged(&core, "ask-01", "a");
    let read = add_tagged(&core, "read-01", "r");
    let off = add_tagged(&core, "off-01", "o");
    let mut levels = termon_agent::Levels::default();
    levels.hosts.insert(read.to_string(), Level::ReadOnly);
    levels.hosts.insert(off.to_string(), Level::Off);
    let rules = termon_core::FleetRules {
        levels,
        ..Default::default()
    };
    let servers = core
        .agent()
        .fleet_servers(rules.clone(), Target::All, JobKind::Chat);
    let fleet: Arc<dyn FleetBackend> = Arc::new(servers.clone());
    let levels = |fleet: &Arc<dyn FleetBackend>| -> Vec<(String, Level)> {
        let mut hosts: Vec<_> = rt
            .block_on(fleet.resolve(Target::All))
            .unwrap()
            .into_iter()
            .map(|h| (h.name, h.level))
            .collect();
        hosts.sort();
        hosts
    };
    let before = vec![
        ("ask-01".to_owned(), Level::Ask),
        ("read-01".to_owned(), Level::ReadOnly),
    ];
    assert_eq!(levels(&fleet), before);
    assert!(!servers.bypass());
    servers.set_bypass(true);
    assert!(servers.bypass());
    assert_eq!(
        levels(&fleet),
        [
            ("ask-01".to_owned(), Level::Autonomous),
            ("read-01".to_owned(), Level::ReadOnly),
        ],
        "only Ask is lifted; Off stays out"
    );
    servers.set_bypass(false);
    assert_eq!(levels(&fleet), before);

    // A health check stays read-only under bypass.
    let health = core
        .agent()
        .fleet_servers(rules, Target::All, JobKind::Health);
    health.set_bypass(true);
    let health: Arc<dyn FleetBackend> = Arc::new(health);
    assert!(levels(&health).iter().all(|(_, l)| *l == Level::ReadOnly));
    let _ = ask;
}

#[test]
fn the_fleet_never_runs_the_users_own_agent() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let core = AppCore::start_in_memory().unwrap();
    let agent = core.agent();
    agent.connect_with(|| {
        termon_agent::AgentClient::connect(termon_agent::testing::scripted_agent().0)
    });
    let backend = Arc::new(agent.fleet_servers(Default::default(), Target::All, JobKind::Chat));
    let (approver, _asks) = termon_agent::approvals();
    let opened = rt.block_on(agent.open_fleet_session(
        termon_agent::AgentConfig::custom("/opt/my-acp".into(), Vec::new(), Vec::new()),
        backend,
        termon_agent::FleetStop::new(),
        "all".into(),
        approver,
    ));
    let error = opened.err().expect("refused").to_string();
    assert!(error.contains("Fleet"), "{error}");
}
