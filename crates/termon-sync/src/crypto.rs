//! The vault key, passphrase key derivation (Argon2id) and sealing
//! (XChaCha20-Poly1305 with a random 192-bit nonce per message).

use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, Generate, KeyInit, Payload},
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::SyncError;

const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
/// The shortest sync passphrase accepted. It guards data on someone else's
/// computer, so it has to stand up to offline guessing.
pub const MIN_PASSPHRASE_CHARS: usize = 12;

/// A 256-bit key. Zeroized on drop, never printed.
pub struct VaultKey(Zeroizing<[u8; KEY_LEN]>);

impl std::fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VaultKey(<redacted>)")
    }
}

impl VaultKey {
    /// A new random key from the OS CSPRNG.
    pub fn generate() -> Result<Self, SyncError> {
        let bytes = <[u8; KEY_LEN]>::try_generate().map_err(|_| SyncError::Crypto)?;
        Ok(Self(Zeroizing::new(bytes)))
    }

    pub fn to_base64(&self) -> Zeroizing<String> {
        Zeroizing::new(STANDARD.encode(self.0.as_slice()))
    }

    pub fn from_base64(text: &str) -> Result<Self, SyncError> {
        let bytes = Zeroizing::new(
            STANDARD
                .decode(text.trim())
                .map_err(|_| SyncError::Corrupt("saved sync key".into()))?,
        );
        Self::from_slice(&bytes).ok_or_else(|| SyncError::Corrupt("saved sync key".into()))
    }

    /// A key from its raw bytes; `None` unless exactly 256 bits. The caller
    /// zeroizes `bytes`.
    pub(crate) fn from_slice(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != KEY_LEN {
            return None;
        }
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        key.copy_from_slice(bytes);
        Some(Self(key))
    }

    fn cipher(&self) -> Result<XChaCha20Poly1305, SyncError> {
        XChaCha20Poly1305::new_from_slice(self.0.as_slice()).map_err(|_| SyncError::Crypto)
    }

    /// `nonce ‖ ciphertext+tag`, bound to `aad`.
    pub(crate) fn seal(&self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, SyncError> {
        let nonce = XNonce::try_generate().map_err(|_| SyncError::Crypto)?;
        let sealed = self
            .cipher()?
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| SyncError::Crypto)?;
        let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
        out.extend_from_slice(nonce.as_slice());
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    /// Opens what [`VaultKey::seal`] made; `None` if it was made with another
    /// key or `aad`, or altered.
    pub(crate) fn open(&self, sealed: &[u8], aad: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        if sealed.len() < NONCE_LEN {
            return None;
        }
        let (nonce, body) = sealed.split_at(NONCE_LEN);
        let nonce = XNonce::try_from(nonce).ok()?;
        self.cipher()
            .ok()?
            .decrypt(&nonce, Payload { msg: body, aad })
            .ok()
            .map(Zeroizing::new)
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// Argon2id costs, stored beside the salt. Bounded both ways: a folder can't
/// make a device spend minutes or gigabytes, nor weaken the derivation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    /// Memory in KiB.
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl KdfParams {
    /// 64 MiB, 3 passes, 1 lane.
    pub const RECOMMENDED: KdfParams = KdfParams {
        m_cost: 64 * 1024,
        t_cost: 3,
        p_cost: 1,
    };

    fn check(&self) -> Result<Params, SyncError> {
        let sane = (19 * 1024..=1024 * 1024).contains(&self.m_cost)
            && (2..=10).contains(&self.t_cost)
            && (1..=8).contains(&self.p_cost);
        if !sane {
            return Err(SyncError::Corrupt("key derivation settings".into()));
        }
        Params::new(self.m_cost, self.t_cost, self.p_cost, Some(KEY_LEN))
            .map_err(|_| SyncError::Corrupt("key derivation settings".into()))
    }

    /// The key-encryption key for `passphrase`.
    pub(crate) fn derive(&self, passphrase: &str, salt: &[u8]) -> Result<VaultKey, SyncError> {
        let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, self.check()?);
        let mut out = Zeroizing::new([0u8; KEY_LEN]);
        argon
            .hash_password_into(passphrase.as_bytes(), salt, out.as_mut_slice())
            .map_err(|_| SyncError::Crypto)?;
        Ok(VaultKey(out))
    }
}

/// Refuses passphrases too short to protect data offline.
pub fn check_passphrase(passphrase: &str) -> Result<(), SyncError> {
    if passphrase.trim().chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(SyncError::WeakPassphrase);
    }
    Ok(())
}

pub(crate) fn random_salt() -> Result<[u8; 16], SyncError> {
    <[u8; 16]>::try_generate().map_err(|_| SyncError::Crypto)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_data_opens_only_with_the_same_key_and_context() {
        let key = VaultKey::generate().unwrap();
        let other = VaultKey::generate().unwrap();
        let sealed = key.seal(b"hosts", b"device-a").unwrap();
        assert_ne!(&sealed[NONCE_LEN..], b"hosts");
        assert_eq!(key.open(&sealed, b"device-a").unwrap().as_slice(), b"hosts");
        assert!(key.open(&sealed, b"device-b").is_none(), "context is bound");
        assert!(other.open(&sealed, b"device-a").is_none());
        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(key.open(&tampered, b"device-a").is_none());
        // A fresh nonce each time.
        assert_ne!(sealed, key.seal(b"hosts", b"device-a").unwrap());
        assert!(format!("{key:?}").contains("redacted"));
        let copy = VaultKey::from_base64(&key.to_base64()).unwrap();
        assert_eq!(copy.as_bytes(), key.as_bytes());
    }

    #[test]
    fn derivation_is_deterministic_and_bounded() {
        let salt = [7u8; 16];
        let params = KdfParams::RECOMMENDED;
        let a = params.derive("correct horse battery", &salt).unwrap();
        let b = params.derive("correct horse battery", &salt).unwrap();
        let c = params.derive("correct horse battery!", &salt).unwrap();
        assert_eq!(a.as_bytes(), b.as_bytes());
        assert_ne!(a.as_bytes(), c.as_bytes());
        for weak in [
            KdfParams {
                m_cost: 8,
                ..params
            },
            KdfParams {
                t_cost: 1,
                ..params
            },
            KdfParams {
                m_cost: u32::MAX,
                ..params
            },
            KdfParams {
                t_cost: 1000,
                ..params
            },
        ] {
            assert!(weak.derive("correct horse battery", &salt).is_err());
        }
        assert_eq!(check_passphrase("short"), Err(SyncError::WeakPassphrase));
        assert!(check_passphrase("long enough passphrase").is_ok());
    }
}
