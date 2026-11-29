//! Links between Semitone accounts and external music services.

use std::fmt;

/// Whether a connection can still be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionStatus {
    Active,
    /// The service rejected our credentials (e.g. access was revoked by the
    /// user). Polling stops until the user reconnects.
    Revoked,
}

/// An encrypted secret (e.g. an OAuth token) as stored at rest: opaque
/// bytes only the application's key can open. Never decrypted outside the
/// application layer.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedSecret(Vec<u8>);

impl SealedSecret {
    /// Wraps ciphertext produced by the application's sealing key, or read
    /// back from storage.
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for SealedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SealedSecret({} bytes)", self.0.len())
    }
}
