//! Access to the OS credential store: Keychain on macOS, the Secret Service
//! (GNOME Keyring, KWallet) on Linux.
//!
//! Termon keeps every password, private key and passphrase here and nowhere
//! else; SQLite only records *that* a secret exists. Secrets travel as
//! [`Secret`], which zeroizes on drop and never prints its contents.
//!
//! Calls may block (the OS can show an unlock prompt), so run them off the UI
//! thread.

use std::{collections::HashMap, fmt, sync::Mutex};

use thiserror::Error;
use uuid::Uuid;
use zeroize::Zeroizing;

/// Service name under which Termon's entries are filed in the credential store.
pub const SERVICE: &str = "dev.termon.Termon";

/// The service name used before the rename from Terminus to Termon. Entries
/// there are moved to [`SERVICE`] once ([`move_secrets`]).
pub const LEGACY_SERVICE: &str = "dev.terminus.Terminus";

/// A secret value. Zeroized on drop; `Debug` is redacted.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// The secret text. Keep the borrow short; never log it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Zeroizing<String>> for Secret {
    fn from(value: Zeroizing<String>) -> Self {
        Self(value)
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// What a stored secret belongs to. The id is the only identifying data that
/// reaches the credential store; host names and users never do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretSlot {
    HostPassword(Uuid),
    PrivateKey(Uuid),
    KeyPassphrase(Uuid),
    /// The sync vault key, by key id.
    SyncKey(Uuid),
    /// The Anthropic API key the AI agent may use.
    AgentApiKey,
}

impl SecretSlot {
    /// The account name used in the credential store.
    pub fn account(&self) -> String {
        match self {
            SecretSlot::HostPassword(id) => format!("host/{id}/password"),
            SecretSlot::PrivateKey(id) => format!("key/{id}/private"),
            SecretSlot::KeyPassphrase(id) => format!("key/{id}/passphrase"),
            SecretSlot::SyncKey(id) => format!("sync/{id}/key"),
            SecretSlot::AgentApiKey => "agent/anthropic-api-key".into(),
        }
    }
}

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("The system keychain is locked or access was denied.")]
    Denied,
    #[error(
        "No system keychain is available. On Linux, install and unlock GNOME Keyring or KWallet."
    )]
    Unavailable,
    #[error("The system keychain failed: {0}")]
    Platform(String),
}

/// A place secrets can be kept.
pub trait SecretStore: Send + Sync + 'static {
    fn set(&self, slot: SecretSlot, secret: &Secret) -> Result<(), SecretError>;
    /// `Ok(None)` when nothing is stored for `slot`.
    fn get(&self, slot: SecretSlot) -> Result<Option<Secret>, SecretError>;
    /// Removing a secret that isn't there succeeds.
    fn delete(&self, slot: SecretSlot) -> Result<(), SecretError>;
}

/// The OS credential store, under one service name.
#[derive(Debug)]
pub struct KeyringStore {
    service: &'static str,
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self { service: SERVICE }
    }
}

impl KeyringStore {
    /// Entries filed under the pre-rename service name.
    pub fn legacy() -> Self {
        Self {
            service: LEGACY_SERVICE,
        }
    }

    fn entry(&self, slot: SecretSlot) -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new(self.service, &slot.account()).map_err(map_error)
    }
}

/// Moves the given secrets from one store to another: copies each one that
/// exists in `from` (unless `to` already has it), then deletes it from
/// `from`. Stops at the first error, leaving that secret where it was.
/// Returns how many were moved.
pub fn move_secrets(
    from: &dyn SecretStore,
    to: &dyn SecretStore,
    slots: impl IntoIterator<Item = SecretSlot>,
) -> Result<usize, SecretError> {
    let mut moved = 0;
    for slot in slots {
        let Some(secret) = from.get(slot)? else {
            continue;
        };
        if to.get(slot)?.is_none() {
            to.set(slot, &secret)?;
        }
        from.delete(slot)?;
        moved += 1;
    }
    Ok(moved)
}

impl SecretStore for KeyringStore {
    fn set(&self, slot: SecretSlot, secret: &Secret) -> Result<(), SecretError> {
        self.entry(slot)?
            .set_password(secret.expose())
            .map_err(map_error)?;
        tracing::debug!(account = %slot.account(), "secret stored");
        Ok(())
    }

    fn get(&self, slot: SecretSlot) -> Result<Option<Secret>, SecretError> {
        match self.entry(slot)?.get_password() {
            Ok(value) => Ok(Some(Secret::new(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(map_error(error)),
        }
    }

    fn delete(&self, slot: SecretSlot) -> Result<(), SecretError> {
        match self.entry(slot)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(map_error(error)),
        }
    }
}

fn map_error(error: keyring::Error) -> SecretError {
    match error {
        keyring::Error::NoStorageAccess(_) => SecretError::Denied,
        keyring::Error::NoDefaultStore => SecretError::Unavailable,
        // The platform message never contains the secret itself.
        other => SecretError::Platform(other.to_string()),
    }
}

/// An in-process store, for tests and for running without a keychain.
#[derive(Debug, Default)]
pub struct MemoryStore {
    secrets: Mutex<HashMap<SecretSlot, Secret>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SecretSlot, Secret>> {
        self.secrets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl SecretStore for MemoryStore {
    fn set(&self, slot: SecretSlot, secret: &Secret) -> Result<(), SecretError> {
        self.lock().insert(slot, secret.clone());
        Ok(())
    }

    fn get(&self, slot: SecretSlot) -> Result<Option<Secret>, SecretError> {
        Ok(self.lock().get(&slot).cloned())
    }

    fn delete(&self, slot: SecretSlot) -> Result<(), SecretError> {
        self.lock().remove(&slot);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_secrets_copies_then_deletes_and_keeps_newer_ones() {
        let old = MemoryStore::new();
        let new = MemoryStore::new();
        let (a, b, c) = (
            SecretSlot::HostPassword(Uuid::new_v4()),
            SecretSlot::PrivateKey(Uuid::new_v4()),
            SecretSlot::KeyPassphrase(Uuid::new_v4()),
        );
        old.set(a, &Secret::new("pw")).unwrap();
        old.set(b, &Secret::new("old key")).unwrap();
        new.set(b, &Secret::new("new key")).unwrap();

        assert_eq!(move_secrets(&old, &new, [a, b, c]).unwrap(), 2);
        assert_eq!(new.get(a).unwrap().unwrap().expose(), "pw");
        assert_eq!(
            new.get(b).unwrap().unwrap().expose(),
            "new key",
            "never overwritten"
        );
        assert_eq!(new.get(c).unwrap(), None);
        assert_eq!(old.get(a).unwrap(), None);
        assert_eq!(old.get(b).unwrap(), None);
        assert_eq!(
            move_secrets(&old, &new, [a, b, c]).unwrap(),
            0,
            "idempotent"
        );
    }

    #[test]
    fn secrets_never_print() {
        let secret = Secret::new("hunter2");
        assert_eq!(format!("{secret:?}"), "Secret(<redacted>)");
        assert_eq!(secret.expose(), "hunter2");
    }

    #[test]
    fn accounts_carry_only_ids() {
        let id = Uuid::nil();
        assert_eq!(
            SecretSlot::HostPassword(id).account(),
            "host/00000000-0000-0000-0000-000000000000/password"
        );
        assert_ne!(
            SecretSlot::PrivateKey(id).account(),
            SecretSlot::KeyPassphrase(id).account()
        );
    }

    #[test]
    fn memory_store_sets_gets_and_deletes() {
        let store = MemoryStore::new();
        let slot = SecretSlot::HostPassword(Uuid::now_v7());
        assert!(store.get(slot).unwrap().is_none());
        store.set(slot, &Secret::new("pw")).unwrap();
        assert_eq!(store.get(slot).unwrap().unwrap().expose(), "pw");
        store.delete(slot).unwrap();
        store.delete(slot).unwrap();
        assert!(store.get(slot).unwrap().is_none());
    }
}
