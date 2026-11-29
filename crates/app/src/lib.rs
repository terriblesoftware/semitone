//! Semitone's application layer.
//!
//! Each public method on [`App`] is one use case. Use cases accept
//! already-parsed domain values (interfaces parse; the application decides),
//! enforce authorization and cross-entity invariants, and own transaction
//! boundaries. Every use case has its own error enum naming exactly the ways
//! it can fail, plus an opaque [`InternalError`] for faults that are never the
//! caller's doing.

mod accounts;
mod admin;
mod entropy;
mod error;
mod hasher;

use semitone_db::Database;
use semitone_domain::registration::RegistrationPolicy;

pub use accounts::{ChangePasswordError, RegisterError, Registration, SignInError};
pub use admin::{AdminError, StatusChange};
pub use error::InternalError;

use crate::hasher::PasswordHasher;

/// Instance-level settings that shape application behaviour.
#[derive(Debug, Clone)]
pub struct Settings {
    pub registration: RegistrationPolicy,
}

/// The application: shared, cheaply cloneable state behind every use case.
#[derive(Debug, Clone)]
pub struct App {
    db: Database,
    settings: Settings,
    hasher: PasswordHasher,
}

impl App {
    pub fn new(db: Database, settings: Settings) -> Result<Self, InternalError> {
        Ok(Self {
            db,
            settings,
            hasher: PasswordHasher::new()?,
        })
    }

    #[must_use]
    pub fn database(&self) -> &Database {
        &self.db
    }

    #[must_use]
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Whether the application can reach its dependencies.
    pub async fn health(&self) -> Result<(), InternalError> {
        Ok(self.db.ping().await?)
    }
}
