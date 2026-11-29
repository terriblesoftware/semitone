//! PostgreSQL persistence for Semitone.
//!
//! Repository modules expose free functions generic over [`sqlx::PgExecutor`],
//! so every query runs equally against the pool or inside a [`Transaction`].
//! Rows are decoded into private record structs and converted into domain
//! types at the boundary; a row that violates a domain invariant surfaces as
//! [`DbError::Corrupt`] instead of leaking an invalid value upward.

mod convert;
mod database;
mod enums;
mod error;

pub mod api_tokens;
pub mod bookmarks;
pub mod browse;
pub mod catalog;
pub mod edits;
pub mod explore;
pub mod imports;
pub mod invites;
pub mod jellyfin;
pub mod jobs;
pub mod listening;
pub mod loves;
pub mod reports;
pub mod spotify_accounts;
pub mod stats;
pub mod tags;
pub mod users;

pub use database::{Database, Lock, Transaction};
pub use error::DbError;
/// The connection type repositories take, for callers that hold one.
pub use sqlx::PgConnection;

/// The embedded schema migrations, exposed for test harnesses.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();
