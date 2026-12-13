//! Host keys: a key matching the saved one is trusted silently, a
//! different one blocks the connection, and only an unknown key reaches the
//! UI as a question.

use std::future::Future;

use termon_ssh::{HostKeyVerdict, ServerKey};
use termon_storage::{KnownHost, KnownHostRepository};
use tokio::sync::{mpsc, oneshot};

use super::{SessionEvent, SessionService};
use crate::{AppCore, CoreError};

impl SessionService {
    pub(super) async fn verify(
        &self,
        key: ServerKey,
        ui: &mpsc::Sender<SessionEvent>,
    ) -> HostKeyVerdict {
        match self.known_hosts.get(&key.host, key.port).await {
            Ok(Some(saved)) if saved.fingerprint == key.fingerprint => {
                return HostKeyVerdict::Trusted;
            }
            Ok(Some(saved)) => {
                tracing::warn!(host = %key.host, port = key.port, "host key changed; connection blocked");
                return HostKeyVerdict::Mismatch {
                    expected: saved.fingerprint,
                };
            }
            Ok(None) => {}
            Err(error) => {
                // Without the saved key there's no way to tell "unknown" from
                // "changed", so don't ask.
                tracing::error!(%error, "couldn't read known hosts");
                return HostKeyVerdict::Rejected;
            }
        }
        let (reply, answer) = oneshot::channel();
        if ui
            .send(SessionEvent::TrustHostKey {
                key: key.clone(),
                reply,
            })
            .await
            .is_err()
            || answer.await != Ok(true)
        {
            return HostKeyVerdict::Rejected;
        }
        match self
            .known_hosts
            .trust(
                &key.host,
                key.port,
                &key.algorithm,
                &key.public_key,
                &key.fingerprint,
            )
            .await
        {
            Ok(_) => HostKeyVerdict::Trusted,
            Err(error) => {
                tracing::error!(%error, "couldn't save the trusted host key");
                HostKeyVerdict::Rejected
            }
        }
    }
}

/// Saved host keys.
#[derive(Clone)]
pub struct KnownHostService {
    core: AppCore,
    repo: KnownHostRepository,
}

impl KnownHostService {
    pub(crate) fn new(core: AppCore, repo: KnownHostRepository) -> Self {
        Self { core, repo }
    }

    pub fn get(
        &self,
        host: &str,
        port: u16,
    ) -> impl Future<Output = Result<Option<KnownHost>, CoreError>> + use<> {
        let repo = self.repo.clone();
        let host = host.to_owned();
        self.core
            .run(async move { Ok(repo.get(&host, port).await?) })
    }

    pub fn list(&self) -> impl Future<Output = Result<Vec<KnownHost>, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move { Ok(repo.list().await?) })
    }

    /// Forgets the saved key, so the next connection asks again. The only way
    /// past a changed host key.
    pub fn remove(
        &self,
        host: &str,
        port: u16,
    ) -> impl Future<Output = Result<bool, CoreError>> + use<> {
        let repo = self.repo.clone();
        let host = host.to_owned();
        self.core
            .run(async move { Ok(repo.remove(&host, port).await?) })
    }
}
