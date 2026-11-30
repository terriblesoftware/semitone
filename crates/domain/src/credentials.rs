//! Passwords and their hashes.
//!
//! Two distinct plaintext types exist on purpose:
//! - [`NewPassword`] is a password being *set*: it must satisfy the current
//!   password policy.
//! - [`PasswordAttempt`] is a password being *checked*: it must not be held to
//!   today's policy (older accounts may predate it), only bounded in size so
//!   it cannot be used to make hashing arbitrarily expensive.
//!
//! Neither implements `Display`, and both redact themselves in `Debug`.

use std::fmt;

use thiserror::Error;

/// Upper bound on any plaintext password, in bytes.
const MAX_PASSWORD_BYTES: usize = 1024;

/// A password that satisfies the password policy, about to be hashed and stored.
#[derive(Clone)]
pub struct NewPassword(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NewPasswordError {
    #[error("must be at least {} characters", NewPassword::MIN_CHARS)]
    TooShort,
    #[error("must be at most {MAX_PASSWORD_BYTES} bytes")]
    TooLong,
}

impl NewPassword {
    pub const MIN_CHARS: usize = 8;

    pub fn new(plaintext: String) -> Result<Self, NewPasswordError> {
        if plaintext.len() > MAX_PASSWORD_BYTES {
            Err(NewPasswordError::TooLong)
        } else if plaintext.chars().count() < Self::MIN_CHARS {
            Err(NewPasswordError::TooShort)
        } else {
            Ok(Self(plaintext))
        }
    }

    /// The plaintext, for handing to a password hasher. Never log or store it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for NewPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NewPassword([redacted])")
    }
}

/// A password typed into a login form, about to be verified.
#[derive(Clone)]
pub struct PasswordAttempt(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("must be at most {MAX_PASSWORD_BYTES} bytes")]
pub struct PasswordAttemptTooLong;

impl PasswordAttempt {
    pub fn new(plaintext: String) -> Result<Self, PasswordAttemptTooLong> {
        if plaintext.len() > MAX_PASSWORD_BYTES {
            Err(PasswordAttemptTooLong)
        } else {
            Ok(Self(plaintext))
        }
    }

    /// The plaintext, for handing to a password verifier. Never log or store it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PasswordAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PasswordAttempt([redacted])")
    }
}

/// A password hash in PHC string format (e.g. `$argon2id$v=19$...`).
///
/// The invariant is syntactic: the string parses as PHC. Which algorithm and
/// parameters produced it is the hasher's business.
#[derive(Clone, PartialEq, Eq)]
pub struct PasswordHash(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("not a PHC-format password hash: {0}")]
pub struct InvalidPasswordHash(String);

impl PasswordHash {
    pub fn parse(phc: String) -> Result<Self, InvalidPasswordHash> {
        phc::PasswordHash::new(&phc).map_err(|e| InvalidPasswordHash(e.to_string()))?;
        Ok(Self(phc))
    }

    #[must_use]
    pub fn as_phc(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PasswordHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PasswordHash([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_password_enforces_policy() {
        assert_eq!(
            NewPassword::new("short".into()).unwrap_err(),
            NewPasswordError::TooShort
        );
        assert!(NewPassword::new("eight ch".into()).is_ok());
        // Characters, not bytes, count toward the minimum.
        assert!(NewPassword::new("ééééééé".into()).is_err());
        assert_eq!(
            NewPassword::new("x".repeat(MAX_PASSWORD_BYTES + 1)).unwrap_err(),
            NewPasswordError::TooLong
        );
    }

    #[test]
    fn attempts_are_only_bounded_in_size() {
        assert!(PasswordAttempt::new(String::new()).is_ok());
        assert!(PasswordAttempt::new("x".repeat(MAX_PASSWORD_BYTES + 1)).is_err());
    }

    #[test]
    fn secrets_are_redacted_in_debug() {
        let password = NewPassword::new("correct horse".into()).unwrap();
        assert!(!format!("{password:?}").contains("horse"));
        let attempt = PasswordAttempt::new("battery staple".into()).unwrap();
        assert!(!format!("{attempt:?}").contains("staple"));
    }

    #[test]
    fn hash_must_be_phc() {
        assert!(PasswordHash::parse("hunter2".into()).is_err());
        let phc = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0$\
                   Gx3eHQ0FbBg6Uvv3M4Q8o6UsOn9BlnN6IXMxI3c4aAo";
        assert!(PasswordHash::parse(phc.into()).is_ok());
    }
}

/// An account at an OpenID provider: the provider's issuer identifier and
/// the account's stable subject there, each 1–255 characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExternalIdentity {
    issuer: String,
    subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("an external identity needs an issuer and a subject of 1–255 characters")]
pub struct InvalidExternalIdentity;

impl ExternalIdentity {
    pub fn new(issuer: &str, subject: &str) -> Result<Self, InvalidExternalIdentity> {
        let fits = |s: &str| (1..=255).contains(&s.chars().count());
        if fits(issuer) && fits(subject) {
            Ok(Self {
                issuer: issuer.to_owned(),
                subject: subject.to_owned(),
            })
        } else {
            Err(InvalidExternalIdentity)
        }
    }

    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }
}

/// How a new account will sign in.
#[derive(Debug)]
pub enum Credential {
    Password(NewPassword),
    /// An identity at an OpenID provider; the account has no password
    /// until its owner sets one.
    External(ExternalIdentity),
}
