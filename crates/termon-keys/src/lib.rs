//! SSH keys for Termon: the [`SshKey`] record, and turning user-supplied or
//! generated key material into one.
//!
//! This crate never persists anything. A [`KeyMaterial`] carries the private
//! key in zeroizing memory so the caller can hand it straight to the OS
//! credential store; only the public parts ([`SshKey`]) are stored in SQLite.

use std::fmt;

use serde::{Deserialize, Serialize};
use ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey};
use thiserror::Error;
use time::OffsetDateTime;
use zeroize::Zeroizing;

/// Longest accepted key name.
pub const MAX_NAME_CHARS: usize = 64;
/// Largest accepted private key file; real OpenSSH keys are far smaller.
pub const MAX_PRIVATE_KEY_BYTES: usize = 32 * 1024;

/// Declares a UUID-backed id newtype: `new` (UUIDv7, so ids sort by creation
/// time), `from_uuid`, `as_uuid`, `Display`, and serde as the bare UUID
/// string. Ids are stored and synced, so that format must never change.
#[macro_export]
macro_rules! uuid_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name($crate::__private::Uuid);

        impl $name {
            pub fn new() -> Self {
                Self($crate::__private::Uuid::now_v7())
            }

            pub fn from_uuid(uuid: $crate::__private::Uuid) -> Self {
                Self(uuid)
            }

            pub fn as_uuid(&self) -> $crate::__private::Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                self.0.fmt(f)
            }
        }

        // By hand rather than derived (`#[serde(transparent)]`), so callers
        // don't need serde themselves.
        impl $crate::__private::serde::Serialize for $name {
            fn serialize<S: $crate::__private::serde::Serializer>(
                &self,
                serializer: S,
            ) -> ::std::result::Result<S::Ok, S::Error> {
                $crate::__private::serde::Serialize::serialize(&self.0, serializer)
            }
        }

        impl<'de> $crate::__private::serde::Deserialize<'de> for $name {
            fn deserialize<D: $crate::__private::serde::Deserializer<'de>>(
                deserializer: D,
            ) -> ::std::result::Result<Self, D::Error> {
                <$crate::__private::Uuid as $crate::__private::serde::Deserialize>::deserialize(
                    deserializer,
                )
                .map(Self)
            }
        }
    };
}

/// What [`uuid_id!`] expands to needs; not part of the API.
#[doc(hidden)]
pub mod __private {
    pub use serde;
    pub use uuid::Uuid;
}

uuid_id!(
    /// Stable identity of an [`SshKey`].
    KeyId
);

/// A host name as trusted host keys are saved and matched: trimmed and
/// lowercased, since DNS names are case-insensitive.
pub fn normalize_host(host: &str) -> String {
    host.trim().to_lowercase()
}

/// A saved key: public metadata only. The private key (and its passphrase,
/// when remembered) live in the OS credential store under this key's id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshKey {
    pub id: KeyId,
    pub name: String,
    /// SSH algorithm name, e.g. `ssh-ed25519`.
    pub algorithm: String,
    /// `SHA256:…`, as printed by `ssh-keygen -l`.
    pub fingerprint: String,
    /// One line in `authorized_keys` format.
    pub public_key: String,
    /// The stored private key is passphrase-protected.
    pub encrypted: bool,
    /// The passphrase is remembered in the credential store.
    pub passphrase_saved: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl SshKey {
    /// Short algorithm label for display, e.g. `ED25519`.
    pub fn algorithm_label(&self) -> String {
        algorithm_label(&self.algorithm)
    }
}

fn algorithm_label(algorithm: &str) -> String {
    match algorithm {
        "ssh-ed25519" => "ED25519".into(),
        "ssh-rsa" => "RSA".into(),
        "ssh-dss" => "DSA".into(),
        other if other.starts_with("ecdsa-sha2-") => {
            format!(
                "ECDSA {}",
                other.trim_start_matches("ecdsa-sha2-").to_uppercase()
            )
        }
        other if other.starts_with("sk-") => "Security key".into(),
        other => other.to_uppercase(),
    }
}

/// A validated private key, ready to be stored.
pub struct KeyMaterial {
    pub algorithm: String,
    pub fingerprint: String,
    pub public_key: String,
    pub encrypted: bool,
    /// OpenSSH PEM, exactly as it should be stored (still encrypted if it was).
    pub private_key: Zeroizing<String>,
}

impl fmt::Debug for KeyMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyMaterial")
            .field("algorithm", &self.algorithm)
            .field("fingerprint", &self.fingerprint)
            .field("encrypted", &self.encrypted)
            .field("private_key", &"<redacted>")
            .finish()
    }
}

/// Why key material was rejected, phrased for display.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeyError {
    #[error("Paste a private key or choose a key file.")]
    Empty,
    #[error("That key file is too large to be an SSH private key.")]
    TooLarge,
    #[error("That’s a public key. Termon needs the private key (the file without .pub).")]
    PublicKey,
    #[error(
        "Only OpenSSH-format keys are supported. Convert this one with `ssh-keygen -p -f <file>`."
    )]
    UnsupportedFormat,
    #[error("That doesn’t look like a valid private key.")]
    Invalid,
    #[error("The passphrase is incorrect.")]
    WrongPassphrase,
    #[error("Couldn’t generate a key: {0}")]
    Generate(String),
}

/// Trims and validates a key name, returning a display-ready message on failure.
pub fn validate_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        Err("Enter a name for the key.".into())
    } else if name.chars().count() > MAX_NAME_CHARS {
        Err(format!("Use {MAX_NAME_CHARS} characters or fewer."))
    } else if name.chars().any(char::is_control) {
        Err("Remove control characters.".into())
    } else {
        Ok(name.to_string())
    }
}

/// Validates an OpenSSH private key. When the key is encrypted and a
/// `passphrase` is given, the passphrase is checked; without one, an
/// encrypted key is accepted and the passphrase is asked for when connecting.
pub fn parse_private_key(text: &str, passphrase: Option<&str>) -> Result<KeyMaterial, KeyError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(KeyError::Empty);
    }
    if text.len() > MAX_PRIVATE_KEY_BYTES {
        return Err(KeyError::TooLarge);
    }
    if text.starts_with("ssh-") || text.starts_with("ecdsa-") || text.starts_with("sk-") {
        return Err(KeyError::PublicKey);
    }
    if text.starts_with("-----BEGIN") && !text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----") {
        return Err(KeyError::UnsupportedFormat);
    }
    let key = PrivateKey::from_openssh(text).map_err(|_| KeyError::Invalid)?;
    if key.is_encrypted()
        && let Some(passphrase) = passphrase.filter(|p| !p.is_empty())
    {
        key.decrypt(passphrase)
            .map_err(|_| KeyError::WrongPassphrase)?;
    }
    material(&key, Zeroizing::new(format!("{text}\n")))
}

/// The parts of a public key that identify it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKeyInfo {
    /// For example `ssh-ed25519`.
    pub algorithm: String,
    /// `<algorithm> <base64>`, without a comment.
    pub public_key: String,
    /// `SHA256:…`.
    pub fingerprint: String,
}

/// Reads an OpenSSH public key (`<algorithm> <base64> [comment]`).
pub fn parse_public_key(text: &str) -> Option<PublicKeyInfo> {
    let mut key = ssh_key::PublicKey::from_openssh(text.trim()).ok()?;
    key.set_comment("");
    Some(PublicKeyInfo {
        algorithm: key.algorithm().as_str().to_owned(),
        public_key: key.to_openssh().ok()?,
        fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
    })
}

/// Generates a new, unencrypted Ed25519 key.
pub fn generate_ed25519(comment: &str) -> Result<KeyMaterial, KeyError> {
    let mut rng = ssh_key::rand_core::UnwrapErr(ssh_key::getrandom::SysRng);
    let mut key = PrivateKey::random(&mut rng, Algorithm::Ed25519)
        .map_err(|error| KeyError::Generate(error.to_string()))?;
    key.set_comment(comment);
    let pem = key
        .to_openssh(LineEnding::LF)
        .map_err(|error| KeyError::Generate(error.to_string()))?;
    material(&key, Zeroizing::new(pem.as_str().to_owned()))
}

fn material(key: &PrivateKey, private_key: Zeroizing<String>) -> Result<KeyMaterial, KeyError> {
    let public_key = key
        .public_key()
        .to_openssh()
        .map_err(|_| KeyError::Invalid)?;
    Ok(KeyMaterial {
        algorithm: key.algorithm().as_str().to_owned(),
        fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        public_key,
        encrypted: key.is_encrypted(),
        private_key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_serialize_as_a_bare_uuid_string() {
        use uuid::Uuid;
        let uuid = Uuid::parse_str("0193a5b2-7c1e-7d4f-9a3b-2c1d0e9f8a7b").unwrap();
        let id = KeyId::from_uuid(uuid);
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"0193a5b2-7c1e-7d4f-9a3b-2c1d0e9f8a7b\"");
        assert_eq!(json, serde_json::to_string(&uuid).unwrap());
        assert_eq!(serde_json::from_str::<KeyId>(&json).unwrap(), id);
        assert_eq!(id.to_string(), uuid.to_string());
    }

    #[test]
    fn hosts_are_normalized_for_matching() {
        assert_eq!(normalize_host("  Web.Example.COM "), "web.example.com");
    }

    #[test]
    fn generated_keys_round_trip_through_the_parser() {
        let generated = generate_ed25519("test@termon").unwrap();
        assert_eq!(generated.algorithm, "ssh-ed25519");
        assert!(generated.fingerprint.starts_with("SHA256:"));
        assert!(generated.public_key.starts_with("ssh-ed25519 "));
        assert!(generated.public_key.ends_with("test@termon"));
        assert!(!generated.encrypted);

        let parsed = parse_private_key(&generated.private_key, None).unwrap();
        assert_eq!(parsed.fingerprint, generated.fingerprint);
        assert_eq!(parsed.public_key, generated.public_key);
    }

    #[test]
    fn encrypted_keys_check_the_passphrase() {
        let mut rng = ssh_key::rand_core::UnwrapErr(ssh_key::getrandom::SysRng);
        let key = PrivateKey::random(&mut rng, Algorithm::Ed25519).unwrap();
        let encrypted = key.encrypt(&mut rng, "correct horse").unwrap();
        let pem = encrypted.to_openssh(LineEnding::LF).unwrap();

        let accepted = parse_private_key(&pem, None).unwrap();
        assert!(accepted.encrypted, "accepted; passphrase asked on connect");
        assert!(parse_private_key(&pem, Some("correct horse")).is_ok());
        assert_eq!(
            parse_private_key(&pem, Some("wrong")).unwrap_err(),
            KeyError::WrongPassphrase
        );
    }

    #[test]
    fn rejects_what_is_not_an_openssh_private_key() {
        assert_eq!(parse_private_key("  ", None).unwrap_err(), KeyError::Empty);
        assert_eq!(
            parse_private_key("ssh-ed25519 AAAAC3Nza user@host", None).unwrap_err(),
            KeyError::PublicKey
        );
        assert_eq!(
            parse_private_key("-----BEGIN RSA PRIVATE KEY-----\nabc\n", None).unwrap_err(),
            KeyError::UnsupportedFormat
        );
        assert_eq!(
            parse_private_key(
                "-----BEGIN OPENSSH PRIVATE KEY-----\nnope\n-----END OPENSSH PRIVATE KEY-----",
                None
            )
            .unwrap_err(),
            KeyError::Invalid
        );
    }

    #[test]
    fn material_debug_never_prints_the_private_key() {
        let generated = generate_ed25519("x").unwrap();
        let debug = format!("{generated:?}");
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("OPENSSH PRIVATE KEY"));
    }

    #[test]
    fn names_and_labels() {
        assert_eq!(validate_name("  laptop  ").unwrap(), "laptop");
        assert!(validate_name("").is_err());
        assert_eq!(algorithm_label("ssh-ed25519"), "ED25519");
        assert_eq!(algorithm_label("ecdsa-sha2-nistp256"), "ECDSA NISTP256");
    }
}
