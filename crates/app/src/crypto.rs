//! Sealing secrets at rest with XChaCha20-Poly1305.
//!
//! Each sealed value is `nonce (24 bytes) ‖ ciphertext ‖ tag (16 bytes)`
//! under the instance's [`SealingKey`]. The random 192-bit nonce makes
//! collisions negligible without any nonce bookkeeping. Every value is bound
//! to its [`Purpose`] as associated data, so ciphertext moved to another
//! row, user or field fails to open instead of being silently accepted.

use std::fmt;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chacha20poly1305::{
    Key, XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use semitone_domain::{UserId, connection::SealedSecret};
use thiserror::Error;

use crate::{InternalError, entropy};

const NONCE_BYTES: usize = 24;

/// The instance's 256-bit key for sealing secrets, configured as base64
/// (e.g. generated with `head -c 32 /dev/urandom | base64`).
#[derive(Clone)]
pub struct SealingKey([u8; 32]);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a sealing key must be exactly 32 bytes, base64-encoded")]
pub struct InvalidSealingKey;

impl SealingKey {
    pub fn from_base64(encoded: &str) -> Result<Self, InvalidSealingKey> {
        let bytes = STANDARD
            .decode(encoded.trim())
            .map_err(|_| InvalidSealingKey)?;
        Ok(Self(bytes.try_into().map_err(|_| InvalidSealingKey)?))
    }

    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for SealingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealingKey([redacted])")
    }
}

/// What a sealed secret is, and whose. Never reorder or reword existing
/// purposes: their text is part of every stored ciphertext.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    SpotifyAccessToken(UserId),
    SpotifyRefreshToken(UserId),
    /// A Jellyfin server's API key, bound to the server's key handle.
    JellyfinApiKey(uuid::Uuid),
}

impl Purpose {
    fn associated_data(self) -> String {
        match self {
            Self::SpotifyAccessToken(user) => format!("semitone/v1/spotify-access-token/{user}"),
            Self::SpotifyRefreshToken(user) => format!("semitone/v1/spotify-refresh-token/{user}"),
            Self::JellyfinApiKey(handle) => format!("semitone/v1/jellyfin-api-key/{handle}"),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Sealer(XChaCha20Poly1305);

impl Sealer {
    pub(crate) fn new(key: &SealingKey) -> Self {
        Self(XChaCha20Poly1305::new(&Key::from(key.0)))
    }

    pub(crate) fn seal(
        &self,
        purpose: Purpose,
        plaintext: &[u8],
    ) -> Result<SealedSecret, InternalError> {
        let nonce: [u8; NONCE_BYTES] = entropy::bytes()?;
        let aad = purpose.associated_data();
        let ciphertext = self
            .0
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| InternalError::Sealing("encryption failed".into()))?;
        let mut sealed = Vec::with_capacity(NONCE_BYTES + ciphertext.len());
        sealed.extend_from_slice(&nonce);
        sealed.extend_from_slice(&ciphertext);
        Ok(SealedSecret::from_bytes(sealed))
    }

    pub(crate) fn open(
        &self,
        purpose: Purpose,
        sealed: &SealedSecret,
    ) -> Result<Vec<u8>, InternalError> {
        let (nonce, ciphertext) = sealed
            .as_bytes()
            .split_first_chunk::<NONCE_BYTES>()
            .ok_or_else(|| InternalError::Sealing("sealed value is too short".into()))?;
        let aad = purpose.associated_data();
        self.0
            .decrypt(
                &XNonce::from(*nonce),
                Payload {
                    msg: ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                InternalError::Sealing(format!(
                    "cannot open {purpose:?}: wrong key, wrong purpose or tampered ciphertext"
                ))
            })
    }

    /// Seals a UTF-8 secret.
    pub(crate) fn seal_str(
        &self,
        purpose: Purpose,
        plaintext: &str,
    ) -> Result<SealedSecret, InternalError> {
        self.seal(purpose, plaintext.as_bytes())
    }

    /// Opens a secret sealed with [`Self::seal_str`].
    pub(crate) fn open_str(
        &self,
        purpose: Purpose,
        sealed: &SealedSecret,
    ) -> Result<String, InternalError> {
        String::from_utf8(self.open(purpose, sealed)?)
            .map_err(|_| InternalError::Sealing(format!("{purpose:?} is not UTF-8")))
    }
}

impl fmt::Debug for Sealer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sealer")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealer() -> Sealer {
        Sealer::new(&SealingKey::from_bytes([42; 32]))
    }

    #[test]
    fn round_trips() {
        let purpose = Purpose::SpotifyRefreshToken(UserId::from_raw(1));
        let sealed = sealer().seal_str(purpose, "refresh-me").unwrap();
        assert_eq!(
            sealed.as_bytes().len(),
            NONCE_BYTES + "refresh-me".len() + 16
        );
        assert_eq!(sealer().open_str(purpose, &sealed).unwrap(), "refresh-me");
    }

    #[test]
    fn nonces_differ_per_seal() {
        let purpose = Purpose::SpotifyAccessToken(UserId::from_raw(1));
        let a = sealer().seal_str(purpose, "same").unwrap();
        let b = sealer().seal_str(purpose, "same").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn ciphertext_is_bound_to_its_purpose_and_key() {
        let sealed = sealer()
            .seal_str(Purpose::SpotifyRefreshToken(UserId::from_raw(1)), "t")
            .unwrap();
        // Another user's row, or another field, does not open.
        assert!(
            sealer()
                .open(Purpose::SpotifyRefreshToken(UserId::from_raw(2)), &sealed)
                .is_err()
        );
        assert!(
            sealer()
                .open(Purpose::SpotifyAccessToken(UserId::from_raw(1)), &sealed)
                .is_err()
        );
        // Another key does not open.
        let other = Sealer::new(&SealingKey::from_bytes([7; 32]));
        assert!(
            other
                .open(Purpose::SpotifyRefreshToken(UserId::from_raw(1)), &sealed)
                .is_err()
        );
        // Tampering is detected.
        let mut bytes = sealed.as_bytes().to_vec();
        *bytes.last_mut().unwrap() ^= 1;
        assert!(
            sealer()
                .open(
                    Purpose::SpotifyRefreshToken(UserId::from_raw(1)),
                    &SealedSecret::from_bytes(bytes)
                )
                .is_err()
        );
    }

    #[test]
    fn keys_parse_from_base64() {
        let encoded = STANDARD.encode([5u8; 32]);
        assert!(SealingKey::from_base64(&encoded).is_ok());
        assert!(SealingKey::from_base64(&STANDARD.encode([5u8; 31])).is_err());
        assert!(SealingKey::from_base64("not base64!").is_err());
        assert!(!format!("{:?}", SealingKey::from_bytes([5; 32])).contains('5'));
    }
}
