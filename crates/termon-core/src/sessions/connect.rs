//! Signing in: what the host's saved settings and the user's answers
//! give the SSH engine.

use std::time::Duration;

use termon_hosts::{AuthMethod, Host, HostId};
use termon_secrets::{Secret, SecretSlot};
use termon_ssh::{AuthPlan, ConnectSpec, Connection, Event, SecretRequest};
use tokio::sync::{mpsc, oneshot};

use super::{SessionEvent, SessionFailure, SessionService};
use crate::CoreError;

impl SessionService {
    pub(super) async fn connect(
        &self,
        id: HostId,
        ui: &mpsc::Sender<SessionEvent>,
        remembered: &mut Remembered,
    ) -> Result<Connection, SessionFailure> {
        self.connect_for(id, ui, remembered, Forwarding::AsSet)
            .await
    }

    async fn connect_for(
        &self,
        id: HostId,
        ui: &mpsc::Sender<SessionEvent>,
        remembered: &mut Remembered,
        forwarding: Forwarding,
    ) -> Result<Connection, SessionFailure> {
        let host = self.hosts.get_host(id).await.map_err(CoreError::from)?;
        // Ask for the kind of key already trusted, so a server with several
        // keys presents that one rather than looking changed.
        let prefer_host_key = match self.known_hosts.get(&host.hostname, host.port).await {
            Ok(known) => known.map(|k| k.algorithm),
            Err(error) => {
                tracing::warn!(%error, "couldn't read the saved host key");
                None
            }
        };
        let spec = ConnectSpec {
            prefer_host_key,
            user: login_name(&host)?,
            auth: remembered.apply(self.auth_plan(&host).await?),
            host: host.hostname.clone(),
            port: host.port,
            connect_timeout: Duration::from_secs(
                host.connection.connect_timeout_secs.max(1).into(),
            ),
            keepalive: match host.connection.keepalive_interval_secs {
                0 => None,
                secs => Some(Duration::from_secs(secs.into())),
            },
            forward_agent: forwarding.socket(
                host.connection.forward_agent,
                std::env::var_os("SSH_AUTH_SOCK"),
            ),
        };
        let (engine_tx, mut engine_rx) = mpsc::channel(16);
        let connect = termon_ssh::connect(spec, engine_tx);
        tokio::pin!(connect);
        loop {
            tokio::select! {
                result = &mut connect => return result.map_err(SessionFailure::from),
                Some(event) = engine_rx.recv() => self.relay(event, ui, remembered).await,
            }
        }
    }

    /// Connects to `id` without asking the user anything: a host whose key
    /// isn't trusted yet, or that needs a typed password, passphrase or
    /// answer, fails with "needs sign-in: …" instead. Nothing is trusted or
    /// remembered, and the SSH agent is never forwarded, whatever the
    /// host's setting. For the fleet agent.
    pub(crate) async fn connect_quietly(&self, id: HostId) -> Result<Connection, String> {
        let (ui, mut questions) = mpsc::channel(16);
        let answer = tokio::spawn(async move {
            let mut needs = None::<&'static str>;
            while let Some(event) = questions.recv().await {
                let why = match event {
                    SessionEvent::TrustHostKey { reply, .. } => {
                        let _ = reply.send(false);
                        "unknown host key: open a terminal to it once and trust the key"
                    }
                    SessionEvent::Secret { reply, .. } => {
                        let _ = reply.send(None);
                        "it needs a password or passphrase: save it in the host's settings"
                    }
                    SessionEvent::Challenge { reply, .. } => {
                        let _ = reply.send(None);
                        "it asks questions to sign in: open a terminal to it"
                    }
                    _ => continue,
                };
                needs.get_or_insert(why);
            }
            needs
        });
        let result = self
            .connect_for(id, &ui, &mut Remembered::default(), Forwarding::Never)
            .await;
        drop(ui);
        let needs = answer.await.ok().flatten();
        result.map_err(|failure| match needs {
            Some(why) => format!("needs sign-in: {why}"),
            None => failure.to_string(),
        })
    }

    async fn auth_plan(&self, host: &Host) -> Result<AuthPlan, CoreError> {
        Ok(match host.auth_method {
            AuthMethod::Password => {
                let saved = if host.password_saved {
                    let slot = SecretSlot::HostPassword(host.id.as_uuid());
                    self.core.with_secrets(move |store| store.get(slot)).await?
                } else {
                    None
                };
                AuthPlan::Password { saved }
            }
            AuthMethod::PublicKey => {
                let key_id = host.key_id.ok_or(CoreError::NotFound("key"))?;
                let key = self.core.keys().get(key_id).await?;
                let (private_key, passphrase) = self.core.keys().secrets(key_id).await?;
                AuthPlan::Key {
                    name: key.name,
                    private_key: private_key.ok_or(CoreError::NotFound("private key"))?,
                    passphrase,
                }
            }
            AuthMethod::Agent => AuthPlan::Agent,
            AuthMethod::KeyboardInteractive => AuthPlan::KeyboardInteractive,
        })
    }

    /// Answers host-key questions from `known_hosts` and forwards the rest.
    async fn relay(
        &self,
        event: Event,
        ui: &mpsc::Sender<SessionEvent>,
        remembered: &mut Remembered,
    ) {
        match event {
            Event::Stage(stage) => {
                let _ = ui.send(SessionEvent::Stage(stage)).await;
            }
            Event::Banner(text) => {
                let _ = ui.send(SessionEvent::Banner(text)).await;
            }
            Event::VerifyHostKey { key, reply } => {
                let verdict = self.verify(key, ui).await;
                let _ = reply.send(verdict);
            }
            Event::Secret { request, reply } => {
                // Pass the answer through, keeping it for reconnections.
                let password = matches!(request, SecretRequest::Password { .. });
                let (to_ui, answer) = oneshot::channel();
                if ui
                    .send(SessionEvent::Secret {
                        request,
                        reply: to_ui,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                let answer = answer.await.ok().flatten();
                if let Some(secret) = &answer {
                    let slot = if password {
                        &mut remembered.password
                    } else {
                        &mut remembered.passphrase
                    };
                    *slot = Some(secret.clone());
                }
                let _ = reply.send(answer);
            }
            Event::Challenge {
                name,
                instructions,
                fields,
                reply,
            } => {
                let _ = ui
                    .send(SessionEvent::Challenge {
                        name,
                        instructions,
                        fields,
                        reply,
                    })
                    .await;
            }
        }
    }
}

/// Whether a connection may forward the local SSH agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Forwarding {
    /// As the host's settings say (terminal tabs).
    AsSet,
    /// Never (the fleet agent's connections).
    Never,
}

impl Forwarding {
    /// The agent socket to forward: only for hosts it's turned on for
    /// (`turned_on`), and only with a local agent (`SSH_AUTH_SOCK`).
    fn socket(
        self,
        turned_on: bool,
        auth_sock: Option<std::ffi::OsString>,
    ) -> Option<std::path::PathBuf> {
        (self == Forwarding::AsSet && turned_on)
            .then_some(auth_sock)
            .flatten()
            .map(std::path::PathBuf::from)
    }
}

/// Secrets the user typed during this session, so a reconnection doesn't
/// ask again. Memory only (zeroized on drop), gone when the tab closes.
#[derive(Default, Clone)]
pub(super) struct Remembered {
    password: Option<Secret>,
    passphrase: Option<Secret>,
}

impl Remembered {
    /// Prefers what the user typed over what's saved: it's the newer answer.
    fn apply(&self, plan: AuthPlan) -> AuthPlan {
        match plan {
            AuthPlan::Password { saved } => AuthPlan::Password {
                saved: self.password.clone().or(saved),
            },
            AuthPlan::Key {
                name,
                private_key,
                passphrase,
            } => AuthPlan::Key {
                name,
                private_key,
                passphrase: self.passphrase.clone().or(passphrase),
            },
            other => other,
        }
    }
}

fn login_name(host: &Host) -> Result<String, CoreError> {
    if !host.username.is_empty() {
        return Ok(host.username.clone());
    }
    ["USER", "LOGNAME"]
        .into_iter()
        .find_map(|var| std::env::var(var).ok().filter(|v| !v.is_empty()))
        .ok_or(CoreError::MissingUsername)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fleet_connections_never_forward_the_agent() {
        let sock = || Some(std::ffi::OsString::from("/tmp/agent.sock"));
        assert_eq!(Forwarding::AsSet.socket(false, sock()), None);
        assert_eq!(
            Forwarding::AsSet.socket(true, sock()),
            Some("/tmp/agent.sock".into())
        );
        assert_eq!(Forwarding::AsSet.socket(true, None), None);
        assert_eq!(Forwarding::Never.socket(true, sock()), None);
    }
}
