//! Personal API tokens, for players that submit listens.
//!
//! A token is 256 random bits shown to its owner exactly once, prefixed
//! `smt_` so it is recognisable (and scannable) wherever it ends up. Only
//! its SHA-256 hash is stored: for secrets this strong a fast hash is the
//! right tool, and it keeps lookups a single indexed equality.

use std::fmt;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest as _, Sha256};
use thiserror::Error;

const PREFIX: &str = "smt_";

/// A token in plaintext. Never stored; never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiToken(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("not a Semitone API token")]
pub struct InvalidApiToken;

/// The stored form of a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ApiTokenHash([u8; 32]);

impl ApiToken {
    pub const ENTROPY_BYTES: usize = 32;

    #[must_use]
    pub fn from_entropy(entropy: [u8; Self::ENTROPY_BYTES]) -> Self {
        Self(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(entropy)))
    }

    /// Parses a token as a client presents it.
    pub fn parse(input: &str) -> Result<Self, InvalidApiToken> {
        let input = input.trim();
        let body = input.strip_prefix(PREFIX).ok_or(InvalidApiToken)?;
        let valid = body.len() == 43
            && body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        valid.then(|| Self(input.to_owned())).ok_or(InvalidApiToken)
    }

    #[must_use]
    pub fn hash(&self) -> ApiTokenHash {
        ApiTokenHash(Sha256::digest(self.0.as_bytes()).into())
    }

    /// The plaintext, for showing to its owner once.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiToken([redacted])")
    }
}

impl ApiTokenHash {
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_round_trip_and_hash_stably() {
        let token = ApiToken::from_entropy([9; ApiToken::ENTROPY_BYTES]);
        assert!(token.expose().starts_with("smt_"));
        let parsed = ApiToken::parse(&format!("  {}\n", token.expose())).unwrap();
        assert_eq!(parsed, token);
        assert_eq!(parsed.hash(), token.hash());
        assert_ne!(ApiToken::from_entropy([8; 32]).hash(), token.hash());
        assert!(!format!("{token:?}").contains(&token.expose()[4..]));
    }

    #[test]
    fn rejects_other_strings() {
        for bad in [
            "",
            "smt_",
            "abc",
            "smt_tooshort",
            &format!("xyz_{}", "a".repeat(43)),
        ] {
            assert!(ApiToken::parse(bad).is_err(), "{bad:?}");
        }
    }
}
