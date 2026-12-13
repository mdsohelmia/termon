use std::future::Future;

use termon_hosts::{GroupId, Host, HostDraft, HostGroup, HostId};
use termon_secrets::{Secret, SecretSlot};
use termon_storage::HostRepository;

use crate::{AppCore, CoreError};

/// A consistent snapshot of every host and group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostCatalog {
    pub hosts: Vec<Host>,
    pub groups: Vec<HostGroup>,
}

/// What to do with a host's saved password when saving the host.
#[derive(Debug, Clone, Default)]
pub enum PasswordChange {
    /// Leave whatever is saved as it is.
    #[default]
    Keep,
    /// Save (or replace) the password in the OS credential store.
    Set(Secret),
    /// Forget the saved password.
    Remove,
}

/// Host management. Validation happens here, so every entry point (forms,
/// import, sync) enforces the same rules before anything is persisted.
#[derive(Clone)]
pub struct HostService {
    core: AppCore,
    repo: HostRepository,
}

impl HostService {
    pub(crate) fn new(core: AppCore, repo: HostRepository) -> Self {
        Self { core, repo }
    }

    pub fn catalog(&self) -> impl Future<Output = Result<HostCatalog, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move {
            Ok(HostCatalog {
                hosts: repo.list_hosts().await?,
                groups: repo.list_groups().await?,
            })
        })
    }

    /// Validates and saves a new host, then its password (if any). If the
    /// password can't be stored, the host isn't kept either.
    pub fn create(
        &self,
        draft: HostDraft,
        password: PasswordChange,
    ) -> impl Future<Output = Result<Host, CoreError>> + use<> {
        let repo = self.repo.clone();
        let core = self.core.clone();
        self.core.run(async move {
            let input = draft.validate().map_err(CoreError::Invalid)?;
            let host = repo.create_host(&input).await?;
            if let PasswordChange::Set(secret) = password {
                let slot = SecretSlot::HostPassword(host.id.as_uuid());
                if let Err(error) = core
                    .with_secrets(move |store| store.set(slot, &secret))
                    .await
                {
                    repo.delete_host(host.id).await.ok();
                    return Err(error);
                }
                repo.set_password_saved(host.id, true).await?;
                return Ok(repo.get_host(host.id).await?);
            }
            Ok(host)
        })
    }

    /// Validates and saves changes to an existing host, then its password.
    /// The host is saved first, so a failed save leaves the password as it
    /// was; if the password then can't be changed, the host's edits stay and
    /// the error is returned.
    pub fn update(
        &self,
        id: HostId,
        draft: HostDraft,
        password: PasswordChange,
    ) -> impl Future<Output = Result<Host, CoreError>> + use<> {
        let repo = self.repo.clone();
        let core = self.core.clone();
        self.core.run(async move {
            let input = draft.validate().map_err(CoreError::Invalid)?;
            let host = repo.update_host(id, &input).await?;
            let slot = SecretSlot::HostPassword(id.as_uuid());
            match password {
                PasswordChange::Keep => return Ok(host),
                PasswordChange::Set(secret) => {
                    core.with_secrets(move |store| store.set(slot, &secret))
                        .await?;
                    if let Err(error) = repo.set_password_saved(id, true).await {
                        // Don't leave a password the host doesn't know about.
                        if !host.password_saved {
                            core.with_secrets(move |store| store.delete(slot))
                                .await
                                .ok();
                        }
                        return Err(error.into());
                    }
                }
                PasswordChange::Remove => {
                    core.with_secrets(move |store| store.delete(slot)).await?;
                    repo.set_password_saved(id, false).await?;
                }
            }
            Ok(repo.get_host(id).await?)
        })
    }

    /// The saved password for a host, read from the OS credential store.
    pub fn password(
        &self,
        id: HostId,
    ) -> impl Future<Output = Result<Option<Secret>, CoreError>> + use<> {
        let core = self.core.clone();
        let slot = SecretSlot::HostPassword(id.as_uuid());
        self.core
            .run(async move { core.with_secrets(move |store| store.get(slot)).await })
    }

    pub fn duplicate(&self, id: HostId) -> impl Future<Output = Result<Host, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core
            .run(async move { Ok(repo.duplicate_host(id).await?) })
    }

    /// Deletes a host and forgets its saved password.
    pub fn delete(&self, id: HostId) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let repo = self.repo.clone();
        let core = self.core.clone();
        self.core.run(async move {
            repo.delete_host(id).await?;
            let slot = SecretSlot::HostPassword(id.as_uuid());
            if let Err(error) = core.with_secrets(move |store| store.delete(slot)).await {
                // The host is gone; a stale keychain entry is harmless but worth noting.
                tracing::warn!(%error, "removing a deleted host's password failed");
            }
            Ok(())
        })
    }

    pub fn set_favorite(
        &self,
        id: HostId,
        favorite: bool,
    ) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core
            .run(async move { Ok(repo.set_favorite(id, favorite).await?) })
    }

    pub fn create_group(
        &self,
        name: String,
    ) -> impl Future<Output = Result<HostGroup, CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core.run(async move {
            let name = HostGroup::validate_name(&name).map_err(CoreError::InvalidGroupName)?;
            Ok(repo.create_group(&name).await?)
        })
    }

    pub fn delete_group(&self, id: GroupId) -> impl Future<Output = Result<(), CoreError>> + use<> {
        let repo = self.repo.clone();
        self.core
            .run(async move { Ok(repo.delete_group(id).await?) })
    }
}

#[cfg(test)]
mod tests {
    use futures_lite::future::block_on;
    use termon_hosts::HostField;

    use super::*;

    #[test]
    fn create_validates_before_persisting() {
        let core = AppCore::start_in_memory().unwrap();
        let hosts = core.hosts();

        let error = block_on(hosts.create(HostDraft::default(), PasswordChange::Keep)).unwrap_err();
        match error {
            CoreError::Invalid(errors) => assert_eq!(errors[0].field, HostField::Hostname),
            other => panic!("unexpected {other:?}"),
        }
        assert!(block_on(hosts.catalog()).unwrap().hosts.is_empty());

        let draft = HostDraft {
            hostname: "example.com".into(),
            ..HostDraft::default()
        };
        let host = block_on(hosts.create(draft, PasswordChange::Keep)).unwrap();
        assert_eq!(block_on(hosts.catalog()).unwrap().hosts, vec![host]);
    }

    #[test]
    fn group_names_are_validated_and_unique() {
        let core = AppCore::start_in_memory().unwrap();
        let hosts = core.hosts();
        assert!(matches!(
            block_on(hosts.create_group("   ".into())),
            Err(CoreError::InvalidGroupName(_))
        ));
        block_on(hosts.create_group("Prod".into())).unwrap();
        assert!(matches!(
            block_on(hosts.create_group("prod".into())),
            Err(CoreError::DuplicateGroup(_))
        ));
    }

    #[test]
    fn editing_a_host_keeps_its_connection_timeouts() {
        let core = AppCore::start_in_memory().unwrap();
        let hosts = core.hosts();
        // As if set on another device and synced in.
        let draft = HostDraft {
            hostname: "example.com".into(),
            connect_timeout_secs: 45,
            keepalive_interval_secs: 0,
            ..HostDraft::default()
        };
        let host = block_on(hosts.create(draft, PasswordChange::Keep)).unwrap();

        // The edit form starts from the saved host.
        let draft = HostDraft {
            name: "renamed".into(),
            ..HostDraft::from(&host)
        };
        let edited = block_on(hosts.update(host.id, draft, PasswordChange::Keep)).unwrap();
        assert_eq!(edited.name, "renamed");
        assert_eq!(edited.connection, host.connection);
        assert_eq!(edited.connection.connect_timeout_secs, 45);
    }

    #[test]
    fn a_failed_update_leaves_the_password_alone() {
        let core = AppCore::start_in_memory().unwrap();
        let hosts = core.hosts();
        let draft = HostDraft {
            hostname: "example.com".into(),
            ..HostDraft::default()
        };
        let host = block_on(hosts.create(draft.clone(), PasswordChange::Keep)).unwrap();

        // A group that doesn't exist fails the update (foreign key).
        let broken = HostDraft {
            group_id: Some(GroupId::new()),
            ..draft.clone()
        };
        assert!(
            block_on(hosts.update(host.id, broken, PasswordChange::Set(Secret::new("pw"))))
                .is_err()
        );
        let after = core
            .runtime()
            .block_on(core.inner.database.hosts().get_host(host.id))
            .unwrap();
        assert!(!after.password_saved);
        assert!(block_on(hosts.password(host.id)).unwrap().is_none());

        // Nor does a host that's gone.
        let gone = HostId::new();
        assert!(matches!(
            block_on(hosts.update(gone, draft, PasswordChange::Set(Secret::new("pw")))),
            Err(CoreError::NotFound("host"))
        ));
        assert!(block_on(hosts.password(gone)).unwrap().is_none());
    }

    #[test]
    fn missing_host_maps_to_not_found() {
        let core = AppCore::start_in_memory().unwrap();
        assert!(matches!(
            block_on(core.hosts().delete(HostId::new())),
            Err(CoreError::NotFound("host"))
        ));
    }

    #[test]
    fn passwords_live_in_the_secret_store_and_follow_the_host() {
        let core = AppCore::start_in_memory().unwrap();
        let hosts = core.hosts();
        let draft = HostDraft {
            hostname: "example.com".into(),
            ..HostDraft::default()
        };
        let host =
            block_on(hosts.create(draft.clone(), PasswordChange::Set(Secret::new("hunter2"))))
                .unwrap();
        assert!(host.password_saved);
        assert_eq!(
            block_on(hosts.password(host.id)).unwrap().unwrap().expose(),
            "hunter2"
        );

        let host = block_on(hosts.update(host.id, draft.clone(), PasswordChange::Keep)).unwrap();
        assert!(host.password_saved, "Keep leaves the password alone");

        let host = block_on(hosts.update(host.id, draft, PasswordChange::Remove)).unwrap();
        assert!(!host.password_saved);
        assert!(block_on(hosts.password(host.id)).unwrap().is_none());

        let other = block_on(hosts.create(
            HostDraft {
                hostname: "b.example.com".into(),
                ..HostDraft::default()
            },
            PasswordChange::Set(Secret::new("pw")),
        ))
        .unwrap();
        block_on(hosts.delete(other.id)).unwrap();
        assert!(
            block_on(hosts.password(other.id)).unwrap().is_none(),
            "deleting a host forgets its password"
        );
    }
}
