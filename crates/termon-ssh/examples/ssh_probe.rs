//! Read-only smoke test against a real server.
//!
//! ```text
//! TERMON_PROBE_PASSWORD=… cargo run -p termon-ssh --example ssh_probe -- user@host[:port] [SHA256:fingerprint]
//! ```
//!
//! Without a fingerprint it prints the server's and stops (nothing is trusted
//! implicitly). With the matching fingerprint it authenticates, reads
//! `/etc/os-release`, opens a shell, runs `uname -a`, and exits. It changes
//! nothing on the server.

use std::time::Duration;

use termon_secrets::Secret;
use termon_ssh::{
    AuthPlan, ConnectSpec, Event, HostKeyVerdict, PtySize, ShellInput, ShellOutput, connect,
};
use tokio::{sync::mpsc, time::timeout};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let target = args
        .next()
        .expect("usage: ssh_probe user@host[:port] [fingerprint]");
    let pinned = args.next();
    let (user, rest) = target.split_once('@').expect("user@host");
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h.to_owned(), p.parse().expect("port")),
        None => (rest.to_owned(), 22),
    };
    let saved = std::env::var("TERMON_PROBE_PASSWORD").ok().map(Secret::new);
    let auth = if saved.is_some() {
        AuthPlan::Password { saved }
    } else {
        AuthPlan::Agent
    };

    let (tx, mut rx) = mpsc::channel(8);
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            match event {
                Event::Stage(stage) => println!("stage: {stage:?}"),
                Event::VerifyHostKey { key, reply } => {
                    println!("host key: {} {}", key.algorithm, key.fingerprint);
                    let verdict = if pinned.as_deref() == Some(key.fingerprint.as_str()) {
                        HostKeyVerdict::Trusted
                    } else {
                        println!(
                            "not trusted: pass this fingerprint as the second argument to continue"
                        );
                        HostKeyVerdict::Rejected
                    };
                    let _ = reply.send(verdict);
                }
                Event::Secret { request, reply } => {
                    println!("server asked again: {request:?} (declining)");
                    let _ = reply.send(None);
                }
                Event::Challenge { reply, .. } => {
                    let _ = reply.send(None);
                }
                Event::Banner(text) => println!("banner: {text}"),
            }
        }
    });

    let spec = ConnectSpec {
        host,
        port,
        user: user.to_owned(),
        auth,
        connect_timeout: Duration::from_secs(15),
        keepalive: Some(Duration::from_secs(30)),
        forward_agent: None,
        prefer_host_key: None,
    };
    let conn = match connect(spec, tx).await {
        Ok(conn) => conn,
        Err(e) => {
            println!("failed: {e}");
            return;
        }
    };
    println!("authenticated");

    let release = conn
        .run_command("cat /etc/os-release", 4096)
        .await
        .expect("os-release");
    let release = String::from_utf8_lossy(&release.stdout);
    for line in release
        .lines()
        .filter(|l| l.starts_with("ID=") || l.starts_with("PRETTY_NAME="))
    {
        println!("os-release: {line}");
    }

    let mut shell = conn
        .open_shell(PtySize::cells(100, 30))
        .await
        .expect("shell");
    shell
        .writer
        .send(ShellInput::Resize(PtySize::cells(120, 32)))
        .await
        .expect("resize");
    shell
        .writer
        .send(ShellInput::Data(b"stty size; uname -a; exit\r".to_vec()))
        .await
        .expect("write");
    let mut transcript = Vec::new();
    loop {
        match timeout(Duration::from_secs(15), shell.output.recv()).await {
            Ok(Some(ShellOutput::Data(data))) => transcript.extend(data),
            Ok(Some(ShellOutput::Closed { exit_status })) => {
                println!("shell closed, exit status {exit_status:?}");
                break;
            }
            Ok(Some(ShellOutput::Lost(reason))) => {
                println!("connection lost: {reason}");
                break;
            }
            Ok(None) | Err(_) => {
                println!("shell timed out");
                break;
            }
        }
    }
    let text = String::from_utf8_lossy(&transcript);
    let tail: Vec<&str> = text.lines().rev().take(6).collect();
    println!("--- last shell lines ---");
    for line in tail.into_iter().rev() {
        println!("{line}");
    }
    conn.disconnect().await;
}
