//! Sessions against an in-process SSH server.

use std::time::Duration;

use futures_lite::future::block_on;
use termon_core::{
    AppCore, PasswordChange, PtySize, Secret, SessionEvent, SessionFailure, SessionHandle, SshError,
};
use termon_hosts::{AuthMethod, HostDraft, HostId, HostOs};
use termon_ssh::testing::{MethodKind, PASSWORD, TestServer, USER};

fn next(handle: &mut SessionHandle) -> SessionEvent {
    thread_local! {
        /// Times the wait; the events come from the core's runtime.
        static TIMER: tokio::runtime::Runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
    }
    let event = TIMER.with(|timer| {
        timer.block_on(async {
            tokio::time::timeout(Duration::from_secs(10), handle.events.recv()).await
        })
    });
    event
        .expect("no session event in time")
        .expect("the session ended")
}

/// Events until one that isn't progress or output.
fn next_significant(handle: &mut SessionHandle) -> SessionEvent {
    loop {
        match next(handle) {
            SessionEvent::Stage(_)
            | SessionEvent::Banner(_)
            | SessionEvent::Output(_)
            | SessionEvent::Stats(_) => continue,
            other => return other,
        }
    }
}

fn add_host(core: &AppCore, port: u16) -> HostId {
    let draft = HostDraft {
        hostname: "127.0.0.1".into(),
        port: port.to_string(),
        username: USER.into(),
        auth_method: AuthMethod::Password,
        ..HostDraft::default()
    };
    block_on(
        core.hosts()
            .create(draft, PasswordChange::Set(Secret::new(PASSWORD))),
    )
    .unwrap()
    .id
}

#[test]
fn first_connect_asks_once_detects_the_os_and_blocks_a_changed_key() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let port = server.port;
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, port);
    let size = PtySize::cells(80, 24);

    // First connection: the unknown key is shown, trusted and saved.
    let mut session = core.sessions().open(host, size);
    match next_significant(&mut session) {
        SessionEvent::TrustHostKey { key, reply } => {
            assert_eq!(key.fingerprint, server.fingerprint());
            reply.send(true).unwrap();
        }
        other => panic!("{other:?}"),
    }
    let SessionEvent::Connected { shell } = next_significant(&mut session) else {
        panic!("not connected")
    };
    assert!(matches!(
        next_significant(&mut session),
        SessionEvent::OsDetected(HostOs::Ubuntu)
    ));
    let saved = block_on(core.hosts().catalog()).unwrap().hosts.remove(0);
    assert_eq!(saved.os, HostOs::Ubuntu);
    assert!(saved.last_connected_at.is_some());

    // Typing reaches the shell and comes back.
    assert!(session.input.write(shell, b"hi there".to_vec()));
    let mut echoed = Vec::new();
    while !echoed.windows(8).any(|w| w == b"hi there") {
        if let SessionEvent::Output(bytes) = next(&mut session) {
            echoed.extend(bytes);
        }
    }
    assert!(session.input.write(shell, b"exit\r".to_vec()));
    assert!(matches!(
        next_significant(&mut session),
        SessionEvent::Closed {
            exit_status: Some(3)
        }
    ));

    // Second connection: the saved key matches, so nothing is asked.
    let mut session = core.sessions().open(host, size);
    assert!(matches!(
        next_significant(&mut session),
        SessionEvent::Connected { .. }
    ));
    drop(session);

    // Same address, new key: blocked with both fingerprints, never asked.
    let old = server.fingerprint();
    drop(server);
    let server = rt.block_on(TestServer::start_at(port, &[MethodKind::Password], None));
    let mut session = core.sessions().open(host, size);
    match next_significant(&mut session) {
        SessionEvent::Failed(failure @ SessionFailure::Ssh(SshError::HostKeyMismatch { .. })) => {
            assert!(!failure.can_retry());
            let SessionFailure::Ssh(SshError::HostKeyMismatch { expected, actual }) = failure
            else {
                unreachable!()
            };
            assert_eq!(expected, old);
            assert_eq!(actual, server.fingerprint());
        }
        other => panic!("{other:?}"),
    }

    // Removing the saved key is the way through: the new key is asked about.
    assert!(block_on(core.known_hosts().remove("127.0.0.1", port)).unwrap());
    let mut session = core.sessions().open(host, size);
    assert!(matches!(
        next_significant(&mut session),
        SessionEvent::TrustHostKey { .. }
    ));
    drop(rt);
}

/// Like [`next_significant`], also skipping the OS report.
fn next_quiet(handle: &mut SessionHandle) -> SessionEvent {
    loop {
        match next_significant(handle) {
            SessionEvent::OsDetected(_) => continue,
            other => return other,
        }
    }
}

/// Reads output until `needle` shows up; fails on anything but progress.
fn read_until(session: &mut SessionHandle, needle: &[u8]) -> Vec<u8> {
    let mut seen = Vec::new();
    while !seen.windows(needle.len()).any(|w| w == needle) {
        match next(session) {
            SessionEvent::Output(bytes) => seen.extend(bytes),
            SessionEvent::Stage(_)
            | SessionEvent::Banner(_)
            | SessionEvent::OsDetected(_)
            | SessionEvent::Stats(_) => {}
            other => panic!("waiting for {needle:?}: {other:?}"),
        }
    }
    seen
}

#[test]
fn a_dropped_connection_reconnects_in_the_background_without_replaying_input() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    // No saved password: the user types it once.
    let draft = HostDraft {
        hostname: "127.0.0.1".into(),
        port: server.port.to_string(),
        username: USER.into(),
        auth_method: AuthMethod::Password,
        ..HostDraft::default()
    };
    let host = block_on(core.hosts().create(draft, PasswordChange::Keep))
        .unwrap()
        .id;

    let mut session = core.sessions().open(host, PtySize::cells(80, 24));
    match next_quiet(&mut session) {
        SessionEvent::TrustHostKey { reply, .. } => reply.send(true).unwrap(),
        other => panic!("{other:?}"),
    }
    match next_quiet(&mut session) {
        SessionEvent::Secret { reply, .. } => reply.send(Some(Secret::new(PASSWORD))).unwrap(),
        other => panic!("{other:?}"),
    }
    let SessionEvent::Connected { shell: first } = next_quiet(&mut session) else {
        panic!("not connected")
    };
    read_until(&mut session, b"$ ");

    // The network drops. The session reports it and comes back by itself,
    // with the typed password: no prompt, no host-key question.
    server.drop_connections();
    match next_quiet(&mut session) {
        SessionEvent::ConnectionLost { .. } => {}
        other => panic!("{other:?}"),
    }
    // Typed into the lost shell: must never reach the new one, however
    // the timing works out.
    session.input.write(first, b"rm -rf typed-offline".to_vec());
    assert!(session.input.resize(PtySize::cells(132, 43)));
    let second = loop {
        match next_quiet(&mut session) {
            SessionEvent::Connected { shell } => break shell,
            SessionEvent::Reconnecting { .. } => {}
            other => panic!("expected a quiet reconnection, got {other:?}"),
        }
    };
    assert_ne!(first, second);
    let greeting = read_until(&mut session, b"$ ");
    assert!(
        !greeting.windows(7).any(|w| w == b"typed-o"),
        "offline input was replayed"
    );

    // The new shell works.
    assert!(session.input.write(second, b"after".to_vec()));
    let echoed = read_until(&mut session, b"after");
    assert!(!echoed.windows(7).any(|w| w == b"typed-o"));
    // (Checked after the echo, which the server handles after any resize.)
    // The new shell ends up at the latest size, whether it opened with it or
    // was resized right after.
    let final_size = {
        let seen = server.seen();
        seen.resizes
            .last()
            .copied()
            .or(seen.pty.as_ref().map(|p| (p.1, p.2)))
    };
    assert_eq!(final_size, Some((132, 43)));
    drop(rt);
}

#[test]
fn a_failed_first_connection_does_not_retry_on_its_own() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    // Grab a free port, then close it.
    let port = rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    });
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, port);
    let mut session = core.sessions().open(host, PtySize::cells(80, 24));
    match next_significant(&mut session) {
        SessionEvent::Failed(failure) => {
            assert!(failure.can_retry());
            assert!(failure.is_transient());
        }
        other => panic!("{other:?}"),
    }
    drop(rt);
}

#[test]
fn files_open_on_the_session_connection_and_reopen_after_a_drop() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let root = std::env::temp_dir().join(format!("termon-core-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("www")).unwrap();
    std::fs::write(root.join("readme.md"), b"hi").unwrap();
    server.serve_files(&root);
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, server.port);

    let mut session = core.sessions().open(host, PtySize::cells(80, 24));
    match next_significant(&mut session) {
        SessionEvent::TrustHostKey { reply, .. } => reply.send(true).unwrap(),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        next_significant(&mut session),
        SessionEvent::Connected { .. }
    ));

    // While the shell runs, files open on the same connection: no new login.
    let opened_before = server.open_connections();
    let files = block_on(session.input.open_files()).expect("files open");
    assert_eq!(server.open_connections(), opened_before);
    let home = block_on(files.home()).unwrap();
    let names: Vec<_> = block_on(files.list(home.clone()))
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["www", "readme.md"]);

    // The connection drops and comes back: the old handle is closed, a new
    // one works.
    server.drop_connections();
    loop {
        match next_significant(&mut session) {
            SessionEvent::Connected { .. } => break,
            SessionEvent::ConnectionLost { .. }
            | SessionEvent::Reconnecting { .. }
            | SessionEvent::OsDetected(_) => {}
            other => panic!("{other:?}"),
        }
    }
    assert!(block_on(files.list(home.clone())).is_err());
    let files = block_on(session.input.open_files()).expect("files reopen");
    assert_eq!(block_on(files.list(home)).unwrap().len(), 2);

    std::fs::remove_dir_all(&root).unwrap();
    drop(rt);
}

fn stats_frame(uptime: u32, busy: u64, idle: u64, rx: u64, tx: u64) -> String {
    format!(
        "@sample\n@uptime\n{uptime}.00 1.00\n@cpu\ncpu  {busy} 0 0 {idle} 0 0 0 0 0 0\n\
         @net\nInter-|   Receive |  Transmit\n face |bytes packets|bytes packets\n\
         eth0: {rx} 1 0 0 0 0 0 0 {tx} 1 0 0 0 0 0 0\n\
         @df\n/dev/sda1 1000 250 750 25% /\n@end\n"
    )
}

/// Next stats update, skipping everything else.
fn next_stats(handle: &mut SessionHandle) -> termon_core::StatsUpdate {
    loop {
        if let SessionEvent::Stats(update) = next(handle) {
            return update;
        }
    }
}

#[test]
fn server_stats_stream_on_their_own_channel_and_turn_off() {
    use termon_core::StatsUpdate;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    server.serve_stats(vec![
        stats_frame(100, 100, 300, 1_000, 500),
        stats_frame(102, 400, 400, 3_000, 900),
    ]);
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, server.port);
    let mut session = core.sessions().open(host, PtySize::cells(80, 24));
    match next_significant(&mut session) {
        SessionEvent::TrustHostKey { reply, .. } => reply.send(true).unwrap(),
        other => panic!("{other:?}"),
    }

    // The first sample has only the disk; the second has rates too.
    let StatsUpdate::Sample(first) = next_stats(&mut session) else {
        panic!("no first sample")
    };
    assert_eq!((first.cpu, first.traffic), (None, None));
    assert_eq!(first.disk.unwrap().percent(), 25.0);
    let StatsUpdate::Sample(second) = next_stats(&mut session) else {
        panic!("no second sample")
    };
    assert_eq!(second.cpu, Some(75.0), "300 busy of 400 jiffies");
    let traffic = second.traffic.unwrap();
    assert_eq!((traffic.received, traffic.sent), (1_000.0, 200.0));
    assert!(
        server
            .seen()
            .commands
            .iter()
            .any(|c| c == termon_core::STATS_COMMAND),
        "only the fixed command runs"
    );
    assert!(server.seen().input.is_empty(), "nothing goes to the shell");

    // Off, then on again: a fresh first sample.
    session.input.show_stats(false);
    assert_eq!(next_stats(&mut session), StatsUpdate::Off);
    session.input.show_stats(true);
    let StatsUpdate::Sample(again) = next_stats(&mut session) else {
        panic!("not restarted")
    };
    assert_eq!(again.cpu, None);
}

#[test]
fn servers_that_cant_report_stats_say_so_once() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, server.port);
    let mut session = core.sessions().open(host, PtySize::cells(80, 24));
    match next_significant(&mut session) {
        SessionEvent::TrustHostKey { reply, .. } => reply.send(true).unwrap(),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        next_stats(&mut session),
        termon_core::StatsUpdate::Unsupported
    );
    std::thread::sleep(Duration::from_millis(300));
    let runs = server
        .seen()
        .commands
        .iter()
        .filter(|c| *c == termon_core::STATS_COMMAND)
        .count();
    assert_eq!(runs, 1, "not retried");
}

/// Waits for `done`, polling.
fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn split_panes_share_one_connection_and_outlive_each_other() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, server.port);
    let size = PtySize::cells(80, 24);
    let group = termon_core::SessionGroup::new();

    let mut first = core.sessions().open_in(&group, host, size);
    match next_significant(&mut first) {
        SessionEvent::TrustHostKey { reply, .. } => reply.send(true).unwrap(),
        other => panic!("{other:?}"),
    }
    let SessionEvent::Connected { shell: first_shell } = next_significant(&mut first) else {
        panic!("first pane not connected")
    };

    // The second pane asks nothing and opens no connection of its own.
    let mut second = core.sessions().open_in(&group, host, size);
    let SessionEvent::Connected { shell } = next_quiet(&mut second) else {
        panic!("second pane not connected")
    };
    wait_for("one connection", || server.open_connections() == 1);
    assert!(second.input.write(shell, b"from two".to_vec()));
    read_until(&mut second, b"from two");

    // The first pane's shell exits; the second keeps working.
    assert!(first.input.write(first_shell, b"exit\r".to_vec()));
    assert!(matches!(
        next_quiet(&mut first),
        SessionEvent::Closed {
            exit_status: Some(3)
        }
    ));
    assert!(second.input.write(shell, b"still here".to_vec()));
    read_until(&mut second, b"still here");
    assert_eq!(server.open_connections(), 1);

    // A drop: both reconnect, still over one connection.
    let mut third = core.sessions().open_in(&group, host, size);
    assert!(matches!(
        next_quiet(&mut third),
        SessionEvent::Connected { .. }
    ));
    server.drop_connections();
    for pane in [&mut second, &mut third] {
        loop {
            match next_quiet(pane) {
                SessionEvent::Connected { .. } => break,
                SessionEvent::ConnectionLost { .. } | SessionEvent::Reconnecting { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }
    wait_for("one new connection", || server.open_connections() == 1);

    // Closing the last pane closes the connection.
    drop(second);
    drop(third);
    wait_for("no connections", || server.open_connections() == 0);
}

/// Closing a tab says goodbye to the server at once: no connection lingers
/// until its channels wind down.
#[test]
fn closing_a_session_closes_its_connection_promptly() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, server.port);
    let mut first = core.sessions().open(host, PtySize::cells(80, 24));
    match next_significant(&mut first) {
        SessionEvent::TrustHostKey { reply, .. } => reply.send(true).unwrap(),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        next_quiet(&mut first),
        SessionEvent::Connected { .. }
    ));
    drop(first);
    for round in 0..10 {
        let mut s = core.sessions().open(host, PtySize::cells(80, 24));
        let e = next_quiet(&mut s);
        assert!(matches!(e, SessionEvent::Connected { .. }), "{e:?}");
        drop(s);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while server.open_connections() != 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "round {round}: still open"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn approved_commands_run_beside_the_shell_with_limits() {
    use termon_core::CommandError;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, server.port);
    let mut session = core.sessions().open(host, PtySize::cells(80, 24));
    match next_significant(&mut session) {
        SessionEvent::TrustHostKey { reply, .. } => reply.send(true).unwrap(),
        other => panic!("{other:?}"),
    }
    let SessionEvent::Connected { shell, .. } = next_significant(&mut session) else {
        panic!("not connected")
    };
    read_until(&mut session, b"$ ");
    let run = |command: &str, timeout: Duration| {
        block_on(session.input.run_command(command.to_owned(), 1024, timeout))
    };

    let out = run("echo hello", Duration::from_secs(5)).unwrap();
    assert_eq!(
        (out.status, out.stdout.as_slice()),
        (Some(0), &b"hello\n"[..])
    );
    let failed = run("warn nope", Duration::from_secs(5)).unwrap();
    assert_eq!(
        (failed.status, failed.stderr.as_slice()),
        (Some(2), &b"nope"[..])
    );

    // A command that never ends times out, and the shell keeps working.
    assert_eq!(
        run("hang", Duration::from_millis(300)),
        Err(CommandError::Timeout(0))
    );
    assert!(
        server.seen().input.is_empty(),
        "nothing typed into the shell"
    );
    assert!(session.input.write(shell, b"ok".to_vec()));
    read_until(&mut session, b"ok");
}

#[test]
fn agent_tools_run_on_the_tab_connection() {
    use termon_agent::Backend;
    use termon_core::ServerTools;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let root = std::env::temp_dir().join(format!("termon-core-agent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("etc")).unwrap();
    std::fs::write(root.join("etc/motd"), b"old\n").unwrap();
    server.serve_files(&root);
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, server.port);
    let mut session = core.sessions().open(host, PtySize::cells(80, 24));
    match next_significant(&mut session) {
        SessionEvent::TrustHostKey { reply, .. } => reply.send(true).unwrap(),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        next_significant(&mut session),
        SessionEvent::Connected { .. }
    ));
    let opened = server.open_connections();
    let tools = ServerTools::new(session.input.clone());

    let out = block_on(tools.run_command("echo hi".into())).unwrap();
    assert_eq!((out.status, out.stdout.as_str()), (Some(0), "hi\n"));
    let failed = block_on(tools.run_command("warn bad".into())).unwrap();
    assert_eq!((failed.status, failed.stderr.as_str()), (Some(2), "bad"));

    let listing = block_on(tools.list_dir("/etc".into())).unwrap();
    assert_eq!(listing.len(), 1);
    assert_eq!(
        (listing[0].name.as_str(), listing[0].is_dir, listing[0].size),
        ("motd", false, Some(4))
    );
    assert_eq!(
        block_on(tools.read_file("/etc/motd".into(), 1024)).unwrap(),
        Some("old\n".into())
    );
    assert_eq!(
        block_on(tools.read_file("/etc/none".into(), 1024)).unwrap(),
        None
    );
    assert!(
        block_on(tools.read_file("/etc/motd".into(), 2)).is_err(),
        "too large"
    );
    assert!(
        block_on(tools.read_file("etc/motd".into(), 1024)).is_err(),
        "relative"
    );

    // Writes land only on the text the user approved.
    block_on(tools.write_file("/etc/motd".into(), "new\n".into(), Some("old\n".into()))).unwrap();
    assert_eq!(std::fs::read(root.join("etc/motd")).unwrap(), b"new\n");
    let stale = block_on(tools.write_file("/etc/motd".into(), "x".into(), Some("old\n".into())));
    assert!(stale.unwrap_err().contains("changed"));
    let exists = block_on(tools.write_file("/etc/motd".into(), "x".into(), None));
    assert!(exists.is_err(), "not a new file any more");
    assert_eq!(std::fs::read(root.join("etc/motd")).unwrap(), b"new\n");
    block_on(tools.write_file("/etc/issue".into(), "hello\n".into(), None)).unwrap();
    assert_eq!(std::fs::read(root.join("etc/issue")).unwrap(), b"hello\n");

    // All of it on the tab's connection, none of it in the shell.
    assert_eq!(server.open_connections(), opened);
    assert!(server.seen().input.is_empty());

    // After a reconnection the same tools work, on a new SFTP channel.
    server.drop_connections();
    loop {
        match next_significant(&mut session) {
            SessionEvent::Connected { .. } => break,
            SessionEvent::ConnectionLost { .. }
            | SessionEvent::Reconnecting { .. }
            | SessionEvent::OsDetected(_) => {}
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(
        block_on(tools.read_file("/etc/motd".into(), 1024)).unwrap(),
        Some("new\n".into())
    );
    let out = block_on(tools.run_command("echo back".into())).unwrap();
    assert_eq!(out.stdout, "back\n");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_agent_that_cant_start_says_so_every_time() {
    use termon_agent::{AgentConfig, AgentError, Policy, approvals};
    use termon_core::CoreError;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let server = rt.block_on(TestServer::start(&[MethodKind::Password], None));
    let core = AppCore::start_in_memory().unwrap();
    let host = add_host(&core, server.port);
    let session = core.sessions().open(host, PtySize::cells(80, 24));
    let missing = AgentConfig::installed(
        termon_agent::Provider::Claude,
        "/nonexistent/termon-test-adapter",
    );
    // The second try starts it again rather than reusing the dead one.
    for _ in 0..2 {
        let (approver, _asks) = approvals();
        let opening = core.agent().open_session(
            missing.clone(),
            host,
            session.input.clone(),
            termon_agent::ServerFacts::default(),
            Policy::default(),
            approver,
        );
        match block_on(opening) {
            Err(CoreError::Agent(AgentError::Start(why))) => {
                assert!(why.contains("termon-test-adapter"), "{why}")
            }
            Err(other) => panic!("{other:?}"),
            Ok(_) => panic!("a session without an adapter"),
        }
    }
}
