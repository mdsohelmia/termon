//! Connecting: resolve, TCP, handshake with host-key verification, then
//! authentication with the host's method and server-offered fallbacks.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use russh::{
    MethodKind, MethodSet,
    client::AuthResult,
    client::{self, Handle, KeyboardInteractiveAuthResponse},
    keys::{
        HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate,
        agent::{AgentIdentity, client::AgentClient},
    },
};
use termon_secrets::Secret;
use tokio::{
    net::TcpStream,
    sync::{mpsc, oneshot, watch},
    time::{Instant, sleep_until, timeout},
};
use tracing::debug;

use crate::{
    error::SshError,
    events::{ChallengeField, Event, HostKeyVerdict, SecretRequest, ServerKey, Stage},
    session::Connection,
};

/// How long the user has to answer the host-key question before the
/// connection is abandoned as untrusted.
pub const HOST_KEY_DECISION_TIMEOUT: Duration = Duration::from_secs(300);

/// Wrong passwords or passphrases accepted before giving up, as OpenSSH does.
const MAX_SECRET_ATTEMPTS: usize = 3;

/// Keyboard-interactive rounds accepted before treating the server as broken.
const MAX_CHALLENGE_ROUNDS: usize = 16;

/// How the user wants to authenticate.
#[derive(Debug, Clone)]
pub enum AuthPlan {
    /// Use the saved password if there is one, otherwise ask.
    Password { saved: Option<Secret> },
    /// A private key in OpenSSH (or PEM/PKCS#8) format. An encrypted key uses
    /// the saved passphrase if there is one, otherwise asks.
    Key {
        name: String,
        private_key: Secret,
        passphrase: Option<Secret>,
    },
    /// Every key the agent at `SSH_AUTH_SOCK` holds.
    Agent,
    /// Server-driven prompts.
    KeyboardInteractive,
}

#[derive(Debug, Clone)]
pub struct ConnectSpec {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: AuthPlan,
    /// Applies to DNS, TCP and the handshake. Time spent waiting for the user
    /// to answer the host-key question does not count.
    pub connect_timeout: Duration,
    /// `None` disables keepalives.
    pub keepalive: Option<Duration>,
    /// Forward the local SSH agent at this socket to shells on the server.
    /// `None` (the default) refuses every agent channel the server opens.
    pub forward_agent: Option<std::path::PathBuf>,
    /// The algorithm of the host key already trusted for this server (for
    /// example `ssh-ed25519`), asked for first so the server presents that
    /// key rather than another one it also has.
    pub prefer_host_key: Option<String>,
}

/// russh's host-key preferences, with `known`'s family first.
fn host_key_preference(known: Option<&str>) -> russh::Preferred {
    use russh::keys::Algorithm;
    let mut preferred = russh::Preferred::default();
    let Some(known) = known.and_then(|name| name.parse::<Algorithm>().ok()) else {
        return preferred;
    };
    let same = |a: &Algorithm| match (&known, a) {
        // An RSA key signs with SHA-2 whatever it's saved as.
        (Algorithm::Rsa { .. }, Algorithm::Rsa { .. }) => true,
        (known, a) => known == a,
    };
    let mut keys: Vec<Algorithm> = preferred.key.iter().filter(|a| same(a)).cloned().collect();
    keys.extend(preferred.key.iter().filter(|a| !same(a)).cloned());
    preferred.key = keys.into();
    preferred
}

/// Connects, verifies the host key and authenticates.
///
/// Progress and questions arrive on `events`; the attempt waits for replies.
/// Dropping a reply sender declines the question.
pub async fn connect(
    spec: ConnectSpec,
    events: mpsc::Sender<Event>,
) -> Result<Connection, SshError> {
    let ConnectSpec {
        host,
        port,
        user,
        auth,
        connect_timeout,
        keepalive,
        forward_agent,
        prefer_host_key,
    } = spec;
    if user.is_empty() {
        return Err(SshError::NoUsername);
    }

    let started = Instant::now();
    stage(&events, Stage::Resolving).await;
    let addrs = resolve(&host, port, connect_timeout).await?;
    let resolved = started.elapsed();

    stage(&events, Stage::Connecting).await;
    let stream = tcp_connect(&host, &addrs, connect_timeout).await?;
    let tcp = started.elapsed();

    stage(&events, Stage::Handshake).await;
    let (paused_tx, paused_rx) = watch::channel(false);
    let handler = Client {
        host: host.clone(),
        port,
        events: events.clone(),
        paused: paused_tx,
        agent: forward_agent.clone(),
    };
    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: keepalive,
        keepalive_max: 3,
        nodelay: true,
        preferred: host_key_preference(prefer_host_key.as_deref()),
        ..Default::default()
    });
    let mut handle = handshake(
        client::connect_stream(config, stream, handler),
        paused_rx,
        connect_timeout,
        &host,
    )
    .await?;

    let handshaken = started.elapsed();
    stage(&events, Stage::Authenticating).await;
    authenticate(&mut handle, &user, &host, auth, &events).await?;
    // Includes time spent on questions (host key, password) the user answered.
    tracing::info!(
        resolve_ms = resolved.as_millis() as u64,
        tcp_ms = (tcp - resolved).as_millis() as u64,
        handshake_ms = (handshaken - tcp).as_millis() as u64,
        auth_ms = (started.elapsed() - handshaken).as_millis() as u64,
        "ssh connected"
    );
    Ok(Connection::new(handle, forward_agent.is_some()))
}

async fn stage(events: &mpsc::Sender<Event>, stage: Stage) {
    let _ = events.send(Event::Stage(stage)).await;
}

async fn resolve(host: &str, port: u16, limit: Duration) -> Result<Vec<SocketAddr>, SshError> {
    let lookup = tokio::net::lookup_host((host, port));
    let addrs: Vec<SocketAddr> = match timeout(limit, lookup).await {
        Err(_) => return Err(SshError::ConnectTimeout { host: host.into() }),
        Ok(Err(e)) => {
            return Err(SshError::DnsFailed {
                host: host.into(),
                reason: e.to_string(),
            });
        }
        Ok(Ok(addrs)) => addrs.collect(),
    };
    if addrs.is_empty() {
        return Err(SshError::DnsFailed {
            host: host.into(),
            reason: "no addresses".into(),
        });
    }
    Ok(addrs)
}

/// Head start each address gets before the next one is tried alongside it
/// (RFC 8305, "Happy Eyeballs").
const ATTEMPT_DELAY: Duration = Duration::from_millis(250);

/// Races the addresses, alternating IPv6 and IPv4 and starting a new attempt
/// every [`ATTEMPT_DELAY`] or as soon as one fails, within one overall
/// deadline. The first to connect wins; the rest are dropped. An unreachable
/// address no longer uses up the whole timeout before the next is tried.
async fn tcp_connect(
    host: &str,
    addrs: &[SocketAddr],
    limit: Duration,
) -> Result<TcpStream, SshError> {
    let order = interleave(addrs);
    let race = async {
        let mut attempts = tokio::task::JoinSet::new();
        let mut queued = order.into_iter();
        let mut last = String::new();
        loop {
            if attempts.is_empty() {
                match queued.next() {
                    Some(addr) => {
                        attempts.spawn(TcpStream::connect(addr));
                    }
                    None => return Err(last),
                }
            }
            tokio::select! {
                Some(done) = attempts.join_next() => match done {
                    Ok(Ok(stream)) => return Ok(stream),
                    Ok(Err(e)) => last = e.to_string(),
                    Err(e) => last = e.to_string(),
                },
                () = tokio::time::sleep(ATTEMPT_DELAY), if queued.len() > 0 => {
                    if let Some(addr) = queued.next() {
                        attempts.spawn(TcpStream::connect(addr));
                    }
                }
            }
        }
    };
    match timeout(limit, race).await {
        Err(_) => Err(SshError::ConnectTimeout { host: host.into() }),
        Ok(Err(reason)) => Err(SshError::Network {
            host: host.into(),
            reason,
        }),
        Ok(Ok(stream)) => {
            let _ = stream.set_nodelay(true);
            Ok(stream)
        }
    }
}

/// Resolver order with address families alternating, starting with the
/// resolver's first choice.
fn interleave(addrs: &[SocketAddr]) -> Vec<SocketAddr> {
    let first_v6 = addrs.first().is_some_and(SocketAddr::is_ipv6);
    let (mut lead, mut other): (Vec<SocketAddr>, Vec<SocketAddr>) =
        addrs.iter().partition(|addr| addr.is_ipv6() == first_v6);
    let mut order = Vec::with_capacity(addrs.len());
    let (mut lead, mut other) = (lead.drain(..), other.drain(..));
    loop {
        match (lead.next(), other.next()) {
            (None, None) => return order,
            (a, b) => order.extend(a.into_iter().chain(b)),
        }
    }
}

/// Runs the handshake under `limit`, pausing the clock while the user is
/// deciding whether to trust the host key.
async fn handshake(
    fut: impl Future<Output = Result<Handle<Client>, SshError>>,
    mut paused: watch::Receiver<bool>,
    limit: Duration,
    host: &str,
) -> Result<Handle<Client>, SshError> {
    tokio::pin!(fut);
    let mut deadline = Instant::now() + limit;
    let mut watching = true;
    loop {
        let is_paused = *paused.borrow();
        tokio::select! {
            result = &mut fut => return result,
            changed = paused.changed(), if watching => {
                if changed.is_err() {
                    watching = false;
                } else if !*paused.borrow() {
                    deadline = Instant::now() + limit;
                }
            }
            () = sleep_until(deadline), if !is_paused => {
                return Err(SshError::ConnectTimeout { host: host.into() });
            }
        }
    }
}

/// The russh callback object. Lives as long as the connection.
pub(crate) struct Client {
    host: String,
    port: u16,
    events: mpsc::Sender<Event>,
    paused: watch::Sender<bool>,
    /// The local agent socket, when forwarding is on for this host.
    agent: Option<std::path::PathBuf>,
}

impl client::Handler for Client {
    type Error = SshError;

    /// The server wants to use the forwarded agent. Only when forwarding is
    /// on for this host is it connected to the local agent; otherwise (and if
    /// the agent can't be reached) the channel is refused.
    async fn server_channel_open_agent_forward(
        &mut self,
        channel: russh::Channel<russh::client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), SshError> {
        let Some(path) = self.agent.clone() else {
            debug!("refused an agent channel: forwarding is off for this host");
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        };
        #[cfg(unix)]
        match tokio::net::UnixStream::connect(&path).await {
            Ok(mut agent) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut stream, &mut agent).await;
                });
            }
            Err(error) => {
                debug!(%error, "refused an agent channel: the local agent is unreachable");
                reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (path, channel);
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
        }
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        presented: &PublicKeyOrCertificate,
    ) -> Result<bool, SshError> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = presented else {
            // Host certificates need a CA trust model; until there is one, a
            // certificate is never trusted silently.
            return Err(SshError::HostKeyRejected);
        };
        let key = server_key(&self.host, self.port, key)?;
        let fingerprint = key.fingerprint.clone();
        let (reply, answer) = oneshot::channel();

        self.paused.send_replace(true);
        let verdict = if self
            .events
            .send(Event::VerifyHostKey { key, reply })
            .await
            .is_ok()
        {
            match timeout(HOST_KEY_DECISION_TIMEOUT, answer).await {
                Ok(Ok(verdict)) => verdict,
                _ => HostKeyVerdict::Rejected,
            }
        } else {
            HostKeyVerdict::Rejected
        };
        self.paused.send_replace(false);

        match verdict {
            HostKeyVerdict::Trusted => Ok(true),
            HostKeyVerdict::Rejected => Err(SshError::HostKeyRejected),
            HostKeyVerdict::Mismatch { expected } => Err(SshError::HostKeyMismatch {
                expected,
                actual: fingerprint,
            }),
        }
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> Result<(), SshError> {
        let banner = banner.trim();
        if !banner.is_empty() {
            let _ = self
                .events
                .try_send(Event::Banner(banner.chars().take(4096).collect()));
        }
        Ok(())
    }
}

pub(crate) fn server_key(
    host: &str,
    port: u16,
    key: &russh::keys::PublicKey,
) -> Result<ServerKey, SshError> {
    let mut key = key.clone();
    key.set_comment("");
    Ok(ServerKey {
        host: host.into(),
        port,
        algorithm: key.algorithm().as_str().to_owned(),
        fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        public_key: key
            .to_openssh()
            .map_err(|e| SshError::Protocol(format!("unreadable host key: {e}")))?,
    })
}

enum Outcome {
    Success,
    /// Methods the server still accepts.
    Failure(MethodSet),
}

fn method_label(kind: &MethodKind) -> &'static str {
    match kind {
        MethodKind::Password => "password",
        MethodKind::PublicKey => "public key",
        MethodKind::KeyboardInteractive => "keyboard-interactive",
        _ => "other",
    }
}

async fn authenticate(
    handle: &mut Handle<Client>,
    user: &str,
    host: &str,
    plan: AuthPlan,
    events: &mpsc::Sender<Event>,
) -> Result<(), SshError> {
    let mut tried: Vec<&'static str> = Vec::new();
    let mut record = |kind: MethodKind| {
        let label = method_label(&kind);
        if !tried.contains(&label) {
            tried.push(label);
        }
    };

    let (primary, remaining) = match plan {
        AuthPlan::Password { saved } => {
            record(MethodKind::Password);
            (
                MethodKind::Password,
                password(handle, user, host, saved, events).await?,
            )
        }
        AuthPlan::Key {
            name,
            private_key,
            passphrase,
        } => {
            record(MethodKind::PublicKey);
            let key = decode_key(&name, &private_key, passphrase, events).await?;
            (MethodKind::PublicKey, public_key(handle, user, key).await?)
        }
        AuthPlan::Agent => {
            record(MethodKind::PublicKey);
            (MethodKind::PublicKey, agent(handle, user).await?)
        }
        AuthPlan::KeyboardInteractive => {
            record(MethodKind::KeyboardInteractive);
            (
                MethodKind::KeyboardInteractive,
                challenge(handle, user, None, events).await?,
            )
        }
    };
    let Outcome::Failure(remaining) = remaining else {
        return Ok(());
    };

    // Fall back to what the server still offers, asking the user each time
    // (they can cancel). Keyboard-interactive first, as OpenSSH does.
    if primary != MethodKind::KeyboardInteractive
        && remaining.contains(&MethodKind::KeyboardInteractive)
    {
        record(MethodKind::KeyboardInteractive);
        if let Outcome::Success = challenge(handle, user, None, events).await? {
            return Ok(());
        }
    } else if primary != MethodKind::Password && remaining.contains(&MethodKind::Password) {
        record(MethodKind::Password);
        if let Outcome::Success = password(handle, user, host, None, events).await? {
            return Ok(());
        }
    }
    Err(SshError::AuthFailed { tried })
}

/// Sends the question `ask` builds around a reply sender and waits for the
/// answer. A dropped question or no answer cancels.
async fn ask<T>(
    events: &mpsc::Sender<Event>,
    question: impl FnOnce(oneshot::Sender<Option<T>>) -> Event,
) -> Result<T, SshError> {
    let (reply, answer) = oneshot::channel();
    events
        .send(question(reply))
        .await
        .map_err(|_| SshError::Cancelled)?;
    answer.await.ok().flatten().ok_or(SshError::Cancelled)
}

async fn ask_secret(
    events: &mpsc::Sender<Event>,
    request: SecretRequest,
) -> Result<Secret, SshError> {
    ask(events, |reply| Event::Secret { request, reply }).await
}

async fn password(
    handle: &mut Handle<Client>,
    user: &str,
    host: &str,
    mut saved: Option<Secret>,
    events: &mpsc::Sender<Event>,
) -> Result<Outcome, SshError> {
    for attempt in 0..MAX_SECRET_ATTEMPTS {
        let secret = match saved.take() {
            Some(secret) => secret,
            None => {
                let request = SecretRequest::Password {
                    user: user.into(),
                    host: host.into(),
                    retry: attempt > 0,
                };
                ask_secret(events, request).await?
            }
        };
        match handle.authenticate_password(user, secret.expose()).await? {
            AuthResult::Success => return Ok(Outcome::Success),
            AuthResult::Failure {
                remaining_methods, ..
            } => {
                if !remaining_methods.contains(&MethodKind::Password) {
                    // Many servers (PAM) only take passwords through
                    // keyboard-interactive; answer its password prompt.
                    if attempt == 0 && remaining_methods.contains(&MethodKind::KeyboardInteractive)
                    {
                        return challenge(handle, user, Some(secret), events).await;
                    }
                    return Ok(Outcome::Failure(remaining_methods));
                }
                if attempt + 1 == MAX_SECRET_ATTEMPTS {
                    return Ok(Outcome::Failure(remaining_methods));
                }
            }
        }
    }
    Ok(Outcome::Failure(MethodSet::empty()))
}

/// Parses the key, asking for the passphrase (again) while it is wrong.
/// A saved passphrase counts as the first try.
async fn decode_key(
    name: &str,
    pem: &Secret,
    mut passphrase: Option<Secret>,
    events: &mpsc::Sender<Event>,
) -> Result<PrivateKey, SshError> {
    let openssh = PrivateKey::from_openssh(pem.expose()).ok();
    // `Err(None)`: the passphrase is missing or wrong.
    let open = |passphrase: Option<&Secret>| match &openssh {
        Some(key) if !key.is_encrypted() => Ok(key.clone()),
        Some(key) => passphrase
            .and_then(|secret| key.decrypt(secret.expose().as_bytes()).ok())
            .ok_or(None),
        // Legacy PEM / PKCS#8, which russh decodes (decrypting with the
        // passphrase if given).
        None => {
            match russh::keys::decode_secret_key(pem.expose(), passphrase.map(Secret::expose)) {
                Ok(key) => Ok(key),
                Err(russh::keys::Error::KeyIsEncrypted) => Err(None),
                Err(e) if passphrase.is_none() => Err(Some(SshError::Key(e.to_string()))),
                Err(_) => Err(None),
            }
        }
    };
    let mut tried = 0;
    loop {
        match open(passphrase.as_ref()) {
            Ok(key) => return Ok(key),
            Err(Some(error)) => return Err(error),
            Err(None) => {}
        }
        tried += usize::from(passphrase.is_some());
        if tried == MAX_SECRET_ATTEMPTS {
            return Err(SshError::Key("wrong passphrase".into()));
        }
        let request = SecretRequest::Passphrase {
            key_name: name.into(),
            retry: passphrase.is_some(),
        };
        passphrase = Some(ask_secret(events, request).await?);
    }
}

async fn public_key(
    handle: &mut Handle<Client>,
    user: &str,
    key: PrivateKey,
) -> Result<Outcome, SshError> {
    let hash = handle.best_supported_rsa_hash().await?.flatten();
    let result = handle
        .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
        .await?;
    Ok(match result {
        AuthResult::Success => Outcome::Success,
        AuthResult::Failure {
            remaining_methods, ..
        } => Outcome::Failure(remaining_methods),
    })
}

async fn agent(handle: &mut Handle<Client>, user: &str) -> Result<Outcome, SshError> {
    let mut agent = AgentClient::connect_env()
        .await
        .map_err(|e| SshError::Agent(e.to_string()))?;
    let identities = agent
        .request_identities()
        .await
        .map_err(|e| SshError::Agent(e.to_string()))?;
    let hash = handle.best_supported_rsa_hash().await?.flatten();
    let mut remaining = MethodSet::empty();
    for identity in identities {
        let AgentIdentity::PublicKey { key, .. } = identity else {
            continue;
        };
        match handle
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await
        {
            Ok(AuthResult::Success) => return Ok(Outcome::Success),
            Ok(AuthResult::Failure {
                remaining_methods, ..
            }) => {
                let more_keys = remaining_methods.contains(&MethodKind::PublicKey);
                remaining = remaining_methods;
                if !more_keys {
                    break;
                }
            }
            // The agent declined (locked, or confirmation refused); try the next key.
            Err(e) => debug!("agent could not sign: {e}"),
        }
    }
    Ok(Outcome::Failure(remaining))
}

/// Keyboard-interactive. `password` answers a single hidden prompt once, so a
/// saved password works on servers that only take it this way.
async fn challenge(
    handle: &mut Handle<Client>,
    user: &str,
    mut password: Option<Secret>,
    events: &mpsc::Sender<Event>,
) -> Result<Outcome, SshError> {
    let mut response = handle
        .authenticate_keyboard_interactive_start(user, None)
        .await?;
    for _ in 0..MAX_CHALLENGE_ROUNDS {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(Outcome::Success),
            KeyboardInteractiveAuthResponse::Failure {
                remaining_methods, ..
            } => return Ok(Outcome::Failure(remaining_methods)),
            KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                let answers: Vec<String> = if prompts.is_empty() {
                    Vec::new()
                } else if let (Some(secret), [only]) = (password.take(), prompts.as_slice())
                    && !only.echo
                {
                    vec![secret.expose().to_owned()]
                } else {
                    let fields = prompts
                        .into_iter()
                        .map(|p| ChallengeField {
                            label: p.prompt,
                            echo: p.echo,
                        })
                        .collect();
                    let secrets = ask(events, |reply| Event::Challenge {
                        name,
                        instructions,
                        fields,
                        reply,
                    })
                    .await?;
                    secrets.iter().map(|s| s.expose().to_owned()).collect()
                };
                response = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await?;
            }
        }
    }
    Err(SshError::Protocol("too many authentication prompts".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trusted_key_kind_is_asked_for_first() {
        use russh::keys::{Algorithm, EcdsaCurve};
        let default = host_key_preference(None).key;
        assert_eq!(default[0], Algorithm::Ed25519);
        let ecdsa = host_key_preference(Some("ecdsa-sha2-nistp256")).key;
        assert_eq!(
            ecdsa[0],
            Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP256
            }
        );
        assert_eq!(ecdsa.len(), default.len(), "nothing dropped");
        let rsa = host_key_preference(Some("ssh-rsa")).key;
        assert!(matches!(rsa[0], Algorithm::Rsa { .. }));
        assert_eq!(host_key_preference(Some("nonsense")).key, default);
    }

    #[test]
    fn addresses_alternate_families_from_the_first_choice() {
        let addr = |s: &str| s.parse::<SocketAddr>().unwrap();
        let addrs = [
            addr("[::1]:22"),
            addr("[::2]:22"),
            addr("[::3]:22"),
            addr("10.0.0.1:22"),
        ];
        assert_eq!(interleave(&addrs), [addrs[0], addrs[3], addrs[1], addrs[2]]);
        assert_eq!(interleave(&[]), Vec::<SocketAddr>::new());
    }
}
