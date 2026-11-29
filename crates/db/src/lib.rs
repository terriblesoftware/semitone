//! PostgreSQL persistence for Semitone.
//!
//! Repository modules expose free functions generic over [`sqlx::PgExecutor`],
//! so every query runs equally against the pool or inside a [`Transaction`].
//! Rows are decoded into private record structs and converted into domain
//! types at the boundary; a row that violates a domain invariant surfaces as
//! [`DbError::Corrupt`] instead of leaking an invalid value upward.

mod database;
mod error;
mod role;

pub mod invites;
pub mod users;

pub use database::{Database, Lock, Transaction};
pub use error::DbError;

/// The embedded schema migrations, exposed for test harnesses.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();
