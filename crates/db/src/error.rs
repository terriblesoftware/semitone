use std::fmt::Display;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("database query failed")]
    Query(#[from] sqlx::Error),
    #[error("database migration failed")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// A stored row could not be represented as a domain value. Indicates a
    /// schema/domain mismatch or manual tampering; never user error.
    #[error("stored {entity} violates a domain invariant: {reason}")]
    Corrupt {
        entity: &'static str,
        reason: String,
    },
}

impl DbError {
    /// Builds a `map_err` adapter for invariant failures when decoding `entity`.
    pub(crate) fn corrupt<E: Display>(entity: &'static str) -> impl FnOnce(E) -> Self {
        move |err| Self::Corrupt {
            entity,
            reason: err.to_string(),
        }
    }
}

/// The name of the constraint `err` violated, if it is a constraint violation.
pub(crate) fn violated_constraint(err: &sqlx::Error) -> Option<&str> {
    err.as_database_error()?.constraint()
}
