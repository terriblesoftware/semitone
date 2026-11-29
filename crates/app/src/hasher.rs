//! Password hashing with Argon2id.
//!
//! Hashing is deliberately expensive, so it runs on the blocking thread pool
//! rather than stalling the async runtime.

use std::{fmt, sync::Arc};

use argon2::{Argon2, PasswordHasher as _, PasswordVerifier as _, password_hash};
use semitone_domain::credentials::{NewPassword, PasswordAttempt, PasswordHash};
use tokio::task;

use crate::{InternalError, entropy};

#[derive(Clone)]
pub(crate) struct PasswordHasher(Arc<Inner>);

struct Inner {
    /// Argon2id v19 with the crate's defaults (OWASP-recommended baseline).
    argon2: Argon2<'static>,
    /// A hash of a random password nobody knows. Verifying against it when an
    /// account does not exist makes "no such user" and "wrong password" take
    /// the same time, so sign-in timing does not reveal which usernames exist.
    decoy: PasswordHash,
}

impl PasswordHasher {
    pub(crate) fn new() -> Result<Self, InternalError> {
        let argon2 = Argon2::default();
        let secret: [u8; 32] = entropy::bytes()?;
        let decoy = hash_with(&argon2, &secret)?;
        Ok(Self(Arc::new(Inner { argon2, decoy })))
    }

    pub(crate) async fn hash(&self, password: NewPassword) -> Result<PasswordHash, InternalError> {
        let inner = Arc::clone(&self.0);
        task::spawn_blocking(move || hash_with(&inner.argon2, password.expose().as_bytes())).await?
    }

    /// Checks `attempt` against `hash`. With no hash (unknown account), checks
    /// against the decoy instead, which always fails but costs the same.
    pub(crate) async fn verify(
        &self,
        attempt: PasswordAttempt,
        hash: Option<PasswordHash>,
    ) -> Result<bool, InternalError> {
        let inner = Arc::clone(&self.0);
        task::spawn_blocking(move || {
            let (target, real) = match &hash {
                Some(hash) => (hash, true),
                None => (&inner.decoy, false),
            };
            match inner
                .argon2
                .verify_password(attempt.expose().as_bytes(), target.as_phc())
            {
                Ok(()) => Ok(real),
                Err(password_hash::Error::PasswordInvalid) => Ok(false),
                Err(other) => Err(InternalError::Hashing(other.to_string())),
            }
        })
        .await?
    }
}

fn hash_with(argon2: &Argon2<'_>, password: &[u8]) -> Result<PasswordHash, InternalError> {
    let phc = argon2
        .hash_password(password)
        .map_err(|e| InternalError::Hashing(e.to_string()))?
        .to_string();
    PasswordHash::parse(phc).map_err(|e| InternalError::Hashing(e.to_string()))
}

impl fmt::Debug for PasswordHasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordHasher").finish_non_exhaustive()
    }
}
