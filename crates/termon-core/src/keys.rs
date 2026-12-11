use std::future::Future;

use termon_keys::{KeyId, KeyMaterial, SshKey};
use termon_secrets::{Secret, SecretSlot};
use termon_storage::{KeyRepository, NewKey};

use crate::{AppCore, CoreError};

/// A key to import, as entered by the user.
#[derive(Debug, Clone)]
pub struct KeyImport {
    pub name: String,
    /// OpenSSH private key text.
    pub private_key: Secret,
    /// Checked against the key when given.
    pub passphrase: Option<Secret>,
    /// Keep the passphrase in the credential store so connecting doesn't ask.
    pub remember_passphrase: bool,
}

/// Saved SSH keys. The private key and passphrase go to the OS credential
/// store; SQLite gets only the public key and fingerprint.
#[derive(Clone)]
pub struct KeyService {
    core: AppCore,
    repo: KeyRepository,
}

impl KeyService {
    pub(crate) fn new(core: AppCore, repo: KeyRepository) -> Self {
        Self { core, repo }
    }

    pub fn list(&self) -> impl Future<Output = Result<Vec<SshKey>, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move { Ok(repo.list_keys().await?) })
    }

    /// Validates and saves an existing private key.
    pub fn import(
        &self,
        import: KeyImport,
    ) -> impl Future<Output = Result<SshKey, CoreError>> + use<> {
        let repo = self.repo.clone();
        let core = self.core.clone();
        self.core.run(async move {
            let name =
                termon_keys::validate_name(&import.name).map_err(CoreError::InvalidKeyName)?;
            let passphrase = import.passphrase.filter(|p| !p.is_empty());
            let material = termon_keys::parse_private_key(
                import.private_key.expose(),
                passphrase.as_ref().map(Secret::expose),
            )
            .map_err(CoreError::InvalidKey)?;
            let remembered =
                passphrase.filter(|_| import.remember_passphrase && material.encrypted);
            save(&core, &repo, name, material, remembered).await
        })
    }

    /// Generates and saves a new Ed25519 key.
    pub fn generate(
        &self,
        name: String,
    ) -> impl Future<Output = Result<SshKey, CoreError>> + use<> {
        let repo = self.repo.clone();
        let core = self.core.clone();
        self.core.run(async move {
            let name = termon_keys::validate_name(&name).map_err(CoreError::InvalidKeyName)?;
            let material = termon_keys::generate_ed25519(&name).map_err(CoreError::InvalidKey)?;
            save(&core, &repo, name, material, None).await
        })
    }

    pub fn rename(
        &self,
        id: KeyId,
        name: String,
    ) -> impl Future<Output = Result<SshKey, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move {
            let name = termon_keys::validate_name(&name).map_err(CoreError::InvalidKeyName)?;
            Ok(repo.rename_key(id, &name).await?)
        })
    }

    /// Deletes a key and its secrets. Hosts using it lose the reference.
    pub fn delete(&self, id: KeyId) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let repo = self.repo.clone();
        let core = self.core.clone();
        self.core.run(async move {
            repo.delete_key(id).await?;
            let result = core
                .with_secrets(move |store| {
                    store.delete(SecretSlot::PrivateKey(id.as_uuid()))?;
                    store.delete(SecretSlot::KeyPassphrase(id.as_uuid()))
                })
                .await;
            if let Err(error) = result {
                tracing::warn!(%error, "removing a deleted key's secrets failed");
            }
            Ok(())
        })
    }

    pub fn get(&self, id: KeyId) -> impl Future<Output = Result<SshKey, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move { Ok(repo.get_key(id).await?) })
    }

    /// The private key (still encrypted if it was) and remembered passphrase.
    pub fn secrets(
        &self,
        id: KeyId,
    ) -> impl Future<Output = Result<(Option<Secret>, Option<Secret>), CoreError>> + use<> {
        let core = self.core.clone();
        self.core.run(async move {
            core.with_secrets(move |store| {
                Ok((
                    store.get(SecretSlot::PrivateKey(id.as_uuid()))?,
                    store.get(SecretSlot::KeyPassphrase(id.as_uuid()))?,
                ))
            })
            .await
        })
    }
}

/// Stores the secrets first, then the metadata; undoes the secrets if the
/// metadata can't be saved, so nothing is left half-saved.
async fn save(
    core: &AppCore,
    repo: &KeyRepository,
    name: String,
    material: KeyMaterial,
    passphrase: Option<Secret>,
) -> Result<SshKey, CoreError> {
    if let Some(existing) = repo.find_by_fingerprint(&material.fingerprint).await? {
        return Err(CoreError::DuplicateKey(existing.name));
    }
    let id = KeyId::new();
    let private_key = Secret::from(material.private_key.clone());
    let passphrase_saved = passphrase.is_some();
    core.with_secrets(move |store| {
        store.set(SecretSlot::PrivateKey(id.as_uuid()), &private_key)?;
        if let Some(passphrase) = &passphrase {
            store.set(SecretSlot::KeyPassphrase(id.as_uuid()), passphrase)?;
        }
        Ok(())
    })
    .await?;
    let new = NewKey {
        id,
        name,
        algorithm: material.algorithm,
        fingerprint: material.fingerprint,
        public_key: material.public_key,
        encrypted: material.encrypted,
        passphrase_saved,
    };
    match repo.create_key(&new).await {
        Ok(key) => Ok(key),
        Err(error) => {
            core.with_secrets(move |store| {
                store.delete(SecretSlot::PrivateKey(id.as_uuid()))?;
                store.delete(SecretSlot::KeyPassphrase(id.as_uuid()))
            })
            .await
            .ok();
            Err(error.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use futures_lite::future::block_on;
    use termon_hosts::{AuthMethod, HostDraft};

    use super::*;
    use crate::PasswordChange;

    #[test]
    fn generated_keys_keep_the_private_half_in_the_secret_store() {
        let core = AppCore::start_in_memory().unwrap();
        let keys = core.keys();
        let key = block_on(keys.generate("laptop".into())).unwrap();
        assert_eq!(key.algorithm, "ssh-ed25519");
        assert!(key.public_key.starts_with("ssh-ed25519 "));

        let (private, passphrase) = block_on(keys.secrets(key.id)).unwrap();
        assert!(private.unwrap().expose().contains("OPENSSH PRIVATE KEY"));
        assert!(passphrase.is_none());
        assert_eq!(block_on(keys.list()).unwrap(), vec![key]);
    }

    #[test]
    fn importing_the_same_key_twice_is_refused() {
        let core = AppCore::start_in_memory().unwrap();
        let keys = core.keys();
        let material = termon_keys::generate_ed25519("x").unwrap();
        let import = |name: &str| KeyImport {
            name: name.into(),
            private_key: Secret::from(material.private_key.clone()),
            passphrase: None,
            remember_passphrase: false,
        };
        block_on(keys.import(import("first"))).unwrap();
        assert!(matches!(
            block_on(keys.import(import("second"))),
            Err(CoreError::DuplicateKey(name)) if name == "first"
        ));
        assert!(matches!(
            block_on(keys.import(KeyImport {
                private_key: Secret::new("ssh-ed25519 AAAA x"),
                ..import("pub")
            })),
            Err(CoreError::InvalidKey(termon_keys::KeyError::PublicKey))
        ));
    }

    #[test]
    fn deleting_a_key_removes_its_secrets_and_unlinks_hosts() {
        let core = AppCore::start_in_memory().unwrap();
        let key = block_on(core.keys().generate("ci".into())).unwrap();
        let host = block_on(core.hosts().create(
            HostDraft {
                hostname: "example.com".into(),
                auth_method: AuthMethod::PublicKey,
                key_id: Some(key.id),
                ..HostDraft::default()
            },
            PasswordChange::Keep,
        ))
        .unwrap();
        assert_eq!(host.key_id, Some(key.id));

        block_on(core.keys().delete(key.id)).unwrap();
        assert_eq!(block_on(core.keys().secrets(key.id)).unwrap().0, None);
        let hosts = block_on(core.hosts().catalog()).unwrap().hosts;
        assert_eq!(hosts[0].key_id, None);
    }
}
