//! End-to-end tests against an in-process russh server on 127.0.0.1.

use std::time::Duration;

use russh::keys::ssh_key::LineEnding;
use ssh_key::{getrandom::SysRng, rand_core::UnwrapErr};
use termon_secrets::Secret;
use termon_ssh::{
    AuthPlan, ConnectSpec, Event, HostKeyVerdict, PtySize, SecretRequest, ShellInput, ShellOutput,
    SshError, Stage, connect,
    testing::{CODE, MethodKind, PASSWORD, TestServer, USER, random_key},
};
use tokio::{net::TcpListener, sync::mpsc, task::JoinHandle, time::timeout};

/// Scripted answers for the questions a connection asks.
#[derive(Clone, Default)]
struct Script {
    verdict: Option<HostKeyVerdict>,
    secrets: Vec<Option<&'static str>>,
    challenge: Option<&'static str>,
}

#[derive(Debug, Default)]
struct Transcript {
    fingerprints: Vec<String>,
    stages: Vec<Stage>,
    secret_requests: Vec<SecretRequest>,
    challenges: Vec<String>,
}

fn answer(script: Script) -> (mpsc::Sender<Event>, JoinHandle<Transcript>) {
    let (tx, mut rx) = mpsc::channel(8);
    let task = tokio::spawn(async move {
        let mut transcript = Transcript::default();
        let mut secrets = script.secrets.into_iter();
        while let Some(event) = rx.recv().await {
            match event {
                Event::Stage(stage) => transcript.stages.push(stage),
                Event::VerifyHostKey { key, reply } => {
                    transcript.fingerprints.push(key.fingerprint);
                    if let Some(verdict) = script.verdict.clone() {
                        let _ = reply.send(verdict);
                    }
                }
                Event::Secret { request, reply } => {
                    transcript.secret_requests.push(request);
                    let _ = reply.send(secrets.next().flatten().map(Secret::new));
                }
                Event::Challenge { fields, reply, .. } => {
                    transcript.challenges.push(fields[0].label.clone());
                    let _ = reply.send(script.challenge.map(|c| vec![Secret::new(c)]));
                }
                Event::Banner(_) => {}
            }
        }
        transcript
    });
    (tx, task)
}

fn trusting() -> Script {
    Script {
        verdict: Some(HostKeyVerdict::Trusted),
        ..Script::default()
    }
}

async fn read_until(shell: &mut termon_ssh::Shell, needle: &[u8]) -> Vec<u8> {
    let mut seen = Vec::new();
    while !seen.windows(needle.len()).any(|w| w == needle) {
        match timeout(Duration::from_secs(5), shell.output.recv())
            .await
            .unwrap()
        {
            Some(ShellOutput::Data(data)) => seen.extend(data),
            other => panic!("shell ended early: {other:?}"),
        }
    }
    seen
}

#[tokio::test]
async fn saved_password_opens_an_interactive_shell() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let (events, transcript) = answer(trusting());
    let auth = AuthPlan::Password {
        saved: Some(Secret::new(PASSWORD)),
    };
    let conn = connect(server.spec(auth), events).await.unwrap();

    let mut shell = conn.open_shell(PtySize::cells(100, 30)).await.unwrap();
    let greeting = read_until(&mut shell, b"$ ").await;
    // Output sent before the shell request's reply isn't lost.
    assert!(greeting.starts_with(b"welcome\r\n"), "{greeting:?}");
    assert_eq!(server.seen().pty, Some(("xterm-256color".into(), 100, 30)));

    shell
        .writer
        .send(ShellInput::Data(b"hello".to_vec()))
        .await
        .unwrap();
    read_until(&mut shell, b"hello").await;

    shell
        .writer
        .send(ShellInput::Resize(PtySize::cells(120, 40)))
        .await
        .unwrap();
    shell
        .writer
        .send(ShellInput::Data(b"ping".to_vec()))
        .await
        .unwrap();
    read_until(&mut shell, b"ping").await;
    assert_eq!(server.seen().resizes, vec![(120, 40)]);

    shell
        .writer
        .send(ShellInput::Data(b"exit\r".to_vec()))
        .await
        .unwrap();
    let closed = loop {
        match timeout(Duration::from_secs(5), shell.output.recv())
            .await
            .unwrap()
        {
            Some(ShellOutput::Data(_)) => continue,
            other => break other,
        }
    };
    assert_eq!(
        closed,
        Some(ShellOutput::Closed {
            exit_status: Some(3)
        })
    );

    conn.disconnect().await;
    drop(conn);
    let transcript = transcript.await.unwrap();
    assert_eq!(transcript.fingerprints, vec![server.fingerprint()]);
    assert_eq!(
        transcript.stages,
        vec![
            Stage::Resolving,
            Stage::Connecting,
            Stage::Handshake,
            Stage::Authenticating
        ]
    );
    assert!(
        transcript.secret_requests.is_empty(),
        "the saved password was enough"
    );
}

#[tokio::test]
async fn declining_an_unknown_host_key_stops_before_authentication() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let script = Script {
        verdict: Some(HostKeyVerdict::Rejected),
        ..Script::default()
    };
    let (events, transcript) = answer(script);
    let auth = AuthPlan::Password {
        saved: Some(Secret::new(PASSWORD)),
    };
    let err = connect(server.spec(auth), events).await.err().unwrap();
    assert!(matches!(err, SshError::HostKeyRejected), "{err:?}");
    let transcript = transcript.await.unwrap();
    assert!(!transcript.stages.contains(&Stage::Authenticating));
}

#[tokio::test]
async fn a_changed_host_key_fails_with_both_fingerprints() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let script = Script {
        verdict: Some(HostKeyVerdict::Mismatch {
            expected: "SHA256:old".into(),
        }),
        ..Script::default()
    };
    let (events, _transcript) = answer(script);
    let auth = AuthPlan::Password {
        saved: Some(Secret::new(PASSWORD)),
    };
    match connect(server.spec(auth), events).await.err().unwrap() {
        SshError::HostKeyMismatch { expected, actual } => {
            assert_eq!(expected, "SHA256:old");
            assert_eq!(actual, server.fingerprint());
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_dropped_host_key_question_counts_as_rejected() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    // No verdict scripted: the reply sender is dropped unanswered.
    let (events, _transcript) = answer(Script::default());
    let err = connect(server.spec(AuthPlan::Password { saved: None }), events)
        .await
        .err()
        .unwrap();
    assert!(matches!(err, SshError::HostKeyRejected), "{err:?}");
}

#[tokio::test]
async fn a_wrong_saved_password_asks_again_then_succeeds() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let script = Script {
        secrets: vec![Some(PASSWORD)],
        ..trusting()
    };
    let (events, transcript) = answer(script);
    let auth = AuthPlan::Password {
        saved: Some(Secret::new("stale")),
    };
    let conn = connect(server.spec(auth), events).await.unwrap();
    drop(conn);
    let transcript = transcript.await.unwrap();
    assert_eq!(
        transcript.secret_requests,
        vec![SecretRequest::Password {
            user: USER.into(),
            host: "127.0.0.1".into(),
            retry: true
        }]
    );
}

#[tokio::test]
async fn cancelling_the_password_prompt_cancels_the_connection() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let script = Script {
        secrets: vec![None],
        ..trusting()
    };
    let (events, _t) = answer(script);
    let err = connect(server.spec(AuthPlan::Password { saved: None }), events)
        .await
        .err()
        .unwrap();
    assert!(matches!(err, SshError::Cancelled), "{err:?}");
}

#[tokio::test]
async fn three_wrong_passwords_fail_authentication() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let script = Script {
        secrets: vec![Some("a"), Some("b"), Some("c")],
        ..trusting()
    };
    let (events, transcript) = answer(script);
    let err = connect(server.spec(AuthPlan::Password { saved: None }), events)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(err, SshError::AuthFailed { ref tried } if tried == &["password"]),
        "{err:?}"
    );
    assert_eq!(transcript.await.unwrap().secret_requests.len(), 3);
}

#[tokio::test]
async fn an_encrypted_key_asks_for_its_passphrase() {
    let client_key = random_key();
    let server = TestServer::start(
        &[MethodKind::PublicKey],
        Some(client_key.public_key().clone()),
    )
    .await;
    let encrypted = client_key
        .encrypt(&mut UnwrapErr(SysRng), "open sesame")
        .unwrap();
    let pem = encrypted.to_openssh(LineEnding::LF).unwrap();

    let script = Script {
        secrets: vec![Some("wrong"), Some("open sesame")],
        ..trusting()
    };
    let (events, transcript) = answer(script);
    let auth = AuthPlan::Key {
        name: "laptop".into(),
        private_key: Secret::from(pem),
        passphrase: None,
    };
    let conn = connect(server.spec(auth), events).await.unwrap();
    drop(conn);
    let transcript = transcript.await.unwrap();
    assert_eq!(
        transcript.secret_requests,
        vec![
            SecretRequest::Passphrase {
                key_name: "laptop".into(),
                retry: false
            },
            SecretRequest::Passphrase {
                key_name: "laptop".into(),
                retry: true
            },
        ]
    );
}

#[tokio::test]
async fn a_rejected_key_falls_back_to_a_password_prompt() {
    let server = TestServer::start(
        &[MethodKind::PublicKey, MethodKind::Password],
        Some(random_key().public_key().clone()),
    )
    .await;
    let pem = random_key().to_openssh(LineEnding::LF).unwrap();
    let script = Script {
        secrets: vec![Some(PASSWORD)],
        ..trusting()
    };
    let (events, transcript) = answer(script);
    let auth = AuthPlan::Key {
        name: "other".into(),
        private_key: Secret::from(pem),
        passphrase: None,
    };
    connect(server.spec(auth), events).await.unwrap();
    let requests = transcript.await.unwrap().secret_requests;
    assert!(
        matches!(
            requests.as_slice(),
            [SecretRequest::Password { retry: false, .. }]
        ),
        "{requests:?}"
    );
}

#[tokio::test]
async fn keyboard_interactive_relays_the_server_prompts() {
    let server = TestServer::start(
        &[MethodKind::KeyboardInteractive, MethodKind::Password],
        None,
    )
    .await;
    let script = Script {
        challenge: Some(CODE),
        ..trusting()
    };
    let (events, transcript) = answer(script);
    connect(server.spec(AuthPlan::KeyboardInteractive), events)
        .await
        .unwrap();
    assert_eq!(
        transcript.await.unwrap().challenges,
        vec!["Code: ".to_owned()]
    );
}

#[tokio::test]
async fn a_saved_password_answers_a_keyboard_interactive_password_prompt() {
    // Like OpenSSH with PAM: no "password" method, the password is asked for
    // through keyboard-interactive.
    let server = TestServer::start(&[MethodKind::KeyboardInteractive], None).await;
    let (events, transcript) = answer(trusting());
    let auth = AuthPlan::Password {
        saved: Some(Secret::new(PASSWORD)),
    };
    connect(server.spec(auth), events).await.unwrap();
    let transcript = transcript.await.unwrap();
    assert!(transcript.challenges.is_empty() && transcript.secret_requests.is_empty());
}

#[tokio::test]
async fn commands_return_their_output_and_status() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let (events, _t) = answer(trusting());
    let conn = connect(
        server.spec(AuthPlan::Password {
            saved: Some(Secret::new(PASSWORD)),
        }),
        events,
    )
    .await
    .unwrap();
    let out = conn.run_command("cat /etc/os-release", 1024).await.unwrap();
    assert_eq!(out.status, Some(0));
    assert_eq!(out.stdout, b"NAME=\"Ubuntu\"\nID=ubuntu\n");
    let capped = conn.run_command("cat /etc/os-release", 4).await.unwrap();
    assert_eq!(capped.stdout, b"NAME");
    assert!(capped.truncated);
    assert!(!out.truncated);

    // stderr is kept apart, with the failing status.
    let failed = conn.run_command("warn no such file", 1024).await.unwrap();
    assert_eq!(failed.status, Some(2));
    assert_eq!(failed.stderr, b"no such file");
    assert!(failed.stdout.is_empty());
}

#[tokio::test]
async fn a_command_given_up_on_is_ended_on_the_server() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let (events, _t) = answer(trusting());
    let conn = connect(
        server.spec(AuthPlan::Password {
            saved: Some(Secret::new(PASSWORD)),
        }),
        events,
    )
    .await
    .unwrap();
    // A timeout drops the command's future.
    let run = conn.run_command("hang", 1024);
    assert!(timeout(Duration::from_millis(200), run).await.is_err());
    let closed = async {
        while !server.seen().closed.iter().any(|c| c == "hang") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(1), closed)
        .await
        .expect("the server saw the channel close");
    // It was asked to end the command first: TERM, then KILL.
    assert_eq!(
        server.seen().signals,
        [
            ("hang".to_owned(), "TERM".to_owned()),
            ("hang".to_owned(), "KILL".to_owned())
        ]
    );
    // The connection is still usable.
    let out = conn.run_command("echo ok", 1024).await.unwrap();
    assert_eq!(out.stdout, b"ok\n");
}

#[tokio::test]
async fn a_closed_port_is_a_network_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let (events, _t) = answer(trusting());
    let spec = ConnectSpec {
        host: "127.0.0.1".into(),
        port,
        user: USER.into(),
        auth: AuthPlan::Agent,
        connect_timeout: Duration::from_secs(5),
        keepalive: None,
        forward_agent: None,
        prefer_host_key: None,
    };
    let err = connect(spec, events).await.err().unwrap();
    assert!(matches!(err, SshError::Network { .. }), "{err:?}");
}

#[tokio::test]
async fn a_silent_server_times_out() {
    // Accepts TCP but never speaks SSH.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let _hold = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((s, _)) = listener.accept().await {
            held.push(s);
        }
    });
    let (events, _t) = answer(trusting());
    let spec = ConnectSpec {
        host: "127.0.0.1".into(),
        port,
        user: USER.into(),
        auth: AuthPlan::Agent,
        connect_timeout: Duration::from_millis(300),
        keepalive: None,
        forward_agent: None,
        prefer_host_key: None,
    };
    let err = connect(spec, events).await.err().unwrap();
    assert!(matches!(err, SshError::ConnectTimeout { .. }), "{err:?}");
}

#[tokio::test]
async fn a_dropped_connection_is_lost_not_ended() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let (events, _transcript) = answer(trusting());
    let auth = AuthPlan::Password {
        saved: Some(Secret::new(PASSWORD)),
    };
    let conn = connect(server.spec(auth), events).await.unwrap();
    let mut shell = conn.open_shell(PtySize::cells(80, 24)).await.unwrap();
    read_until(&mut shell, b"$ ").await;
    assert!(
        conn.ping(Duration::from_secs(5)).await,
        "a live link answers"
    );

    server.drop_connections();
    let end = loop {
        match timeout(Duration::from_secs(5), shell.output.recv())
            .await
            .unwrap()
        {
            Some(ShellOutput::Data(_)) => continue,
            other => break other,
        }
    };
    assert!(matches!(end, Some(ShellOutput::Lost(_))), "{end:?}");
    assert!(!conn.ping(Duration::from_secs(1)).await);
}

/// Waits until the server's agent probe has an answer or was refused.
#[cfg(unix)]
async fn agent_probed(server: &TestServer) {
    for _ in 0..200 {
        {
            let seen = server.seen();
            if seen.agent_reply.is_some() || seen.agent_refused {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A stand-in SSH agent on a Unix socket: answers "list keys" with none.
#[cfg(unix)]
fn fake_agent() -> std::path::PathBuf {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let path = std::env::temp_dir().join(format!(
        "termon-agent-{}-{}.sock",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut request = [0u8; 5];
                if socket.read_exact(&mut request).await.is_ok() {
                    // SSH_AGENT_IDENTITIES_ANSWER with no keys.
                    let _ = socket.write_all(&[0, 0, 0, 5, 12, 0, 0, 0, 0]).await;
                }
            });
        }
    });
    path
}

#[cfg(unix)]
#[tokio::test]
async fn the_agent_is_forwarded_only_when_asked() {
    let socket = fake_agent();
    let password = || AuthPlan::Password {
        saved: Some(Secret::new(PASSWORD)),
    };
    // On: the shell asks for forwarding and the server reaches the agent.
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let (events, _t) = answer(trusting());
    let mut spec = server.spec(password());
    spec.forward_agent = Some(socket.clone());
    let conn = connect(spec, events).await.unwrap();
    assert!(conn.forwards_agent());
    let _shell = conn.open_shell(PtySize::cells(80, 24)).await.unwrap();
    agent_probed(&server).await;
    {
        let seen = server.seen();
        assert!(seen.agent_requested);
        assert_eq!(
            seen.agent_reply.as_deref(),
            Some(&[0, 0, 0, 5, 12, 0, 0, 0, 0][..])
        );
    }

    // Off (the default): nothing is asked, and a server that tries anyway
    // is refused.
    let server = TestServer::start(&[MethodKind::Password], None).await;
    server.probe_agent_unasked();
    let (events, _t) = answer(trusting());
    let conn = connect(server.spec(password()), events).await.unwrap();
    let _shell = conn.open_shell(PtySize::cells(80, 24)).await.unwrap();
    agent_probed(&server).await;
    let seen = server.seen();
    assert!(!seen.agent_requested);
    assert!(seen.agent_refused, "the rogue agent channel is refused");
    assert_eq!(seen.agent_reply, None);
    drop(seen);
    let _ = std::fs::remove_file(&socket);
}

/// Shell output throughput over loopback, for comparing changes.
/// `cargo test --release -p termon-ssh --test engine shell_throughput -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "timing harness"]
async fn shell_throughput() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let (events, _transcript) = answer(trusting());
    let auth = AuthPlan::Password {
        saved: Some(Secret::new(PASSWORD)),
    };
    let conn = connect(server.spec(auth), events).await.unwrap();
    let mut shell = conn.open_shell(PtySize::cells(100, 30)).await.unwrap();
    read_until(&mut shell, b"$ ").await;
    let bytes = 50 * 1024 * 1024;
    let start = std::time::Instant::now();
    shell
        .writer
        .send(ShellInput::Data(format!("flood {bytes}\r").into_bytes()))
        .await
        .unwrap();
    let mut got = 0usize;
    let mut chunks = 0usize;
    let mut tail = Vec::new();
    loop {
        match timeout(Duration::from_secs(30), shell.output.recv())
            .await
            .unwrap()
        {
            Some(ShellOutput::Data(data)) => {
                got += data.len();
                chunks += 1;
                tail.extend_from_slice(&data);
                if tail.len() > 64 {
                    tail.drain(..tail.len() - 64);
                }
                if tail.windows(10).any(|w| w == b"flood done") {
                    break;
                }
            }
            other => panic!("shell ended early: {other:?}"),
        }
    }
    let secs = start.elapsed().as_secs_f64();
    println!(
        "shell output: {:.0} MB/s ({got} bytes in {chunks} chunks, {:.0} ms)",
        got as f64 / secs / 1e6,
        secs * 1e3
    );
}

#[tokio::test]
async fn a_server_breaking_the_protocol_isnt_retried_as_a_lost_link() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    server.break_shells();
    let (events, _transcript) = answer(trusting());
    let spec = server.spec(AuthPlan::Password {
        saved: Some(Secret::new(PASSWORD)),
    });
    let connection = connect(spec, events).await.unwrap();
    let err = connection
        .open_shell(PtySize::cells(80, 24))
        .await
        .err()
        .unwrap();
    assert!(!err.is_transient(), "{err:?}");
}

#[tokio::test]
async fn a_missing_username_says_so() {
    let server = TestServer::start(&[MethodKind::Password], None).await;
    let (events, _transcript) = answer(trusting());
    let mut spec = server.spec(AuthPlan::Password {
        saved: Some(Secret::new(PASSWORD)),
    });
    spec.user.clear();
    let err = connect(spec, events).await.err().unwrap();
    assert!(!matches!(err, SshError::AuthFailed { .. }), "{err:?}");
    assert!(err.to_string().contains("username"), "{err}");
}
