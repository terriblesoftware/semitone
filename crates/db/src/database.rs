use std::ops::{Deref, DerefMut};

use sqlx::{
    PgConnection, PgPool, PgTransaction,
    postgres::{PgConnectOptions, PgPoolOptions},
};

use crate::{DbError, MIGRATOR};

/// A handle to the database: a connection pool. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Database {
    pool: PgPool,
}

impl Database {
    /// Connects to `url` with a pool of at most `max_connections`.
    pub async fn connect(url: &str, max_connections: u32) -> Result<Self, DbError> {
        let options: PgConnectOptions = url.parse()?;
        let pool = PgPoolOptions::new()
            .max_connections(max_connections)
            .connect_with(options)
            .await?;
        Ok(Self { pool })
    }

    /// Wraps an existing pool (e.g. one provided by a test harness).
    #[must_use]
    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Brings the schema up to date.
    pub async fn migrate(&self) -> Result<(), DbError> {
        MIGRATOR.run(&self.pool).await?;
        Ok(())
    }

    /// The underlying pool, usable directly as an executor.
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// A pooled connection, for several reads in a row.
    pub async fn connection(&self) -> Result<sqlx::pool::PoolConnection<sqlx::Postgres>, DbError> {
        Ok(self.pool.acquire().await?)
    }

    pub async fn begin(&self) -> Result<Transaction, DbError> {
        Ok(Transaction(self.pool.begin().await?))
    }

    /// Round-trips a trivial query, for health checks.
    pub async fn ping(&self) -> Result<(), DbError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }
}

/// A database transaction. Dropping it without [`Transaction::commit`]
/// rolls it back. Dereferences to a connection, so `&mut *tx` is an executor.
#[derive(Debug)]
pub struct Transaction(PgTransaction<'static>);

/// Named, transaction-scoped advisory locks that serialise operations whose
/// invariants span many rows and so cannot be protected by row locks alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    /// Serialises registrations, so exactly one account becomes the founder.
    Registration,
    /// Serialises changes to who is an active admin, so the last active
    /// admin can never be demoted or disabled concurrently.
    AdminRoster,
    /// Serialises creating catalog entries for newly seen source tracks, so
    /// concurrent ingestion of the same artist or release cannot race.
    CatalogIngest,
}

impl Lock {
    /// A stable 64-bit key per lock. Never renumber existing locks.
    const fn key(self) -> i64 {
        // A fixed namespace in the high bits keeps clear of other apps that
        // might share the database.
        const NAMESPACE: i64 = 0x5E31_0000 << 32;
        NAMESPACE
            | match self {
                Self::Registration => 1,
                Self::AdminRoster => 2,
                Self::CatalogIngest => 3,
            }
    }
}

impl Transaction {
    /// Takes `lock`, waiting if another transaction holds it. Released
    /// automatically when this transaction commits or rolls back.
    pub async fn lock(&mut self, lock: Lock) -> Result<(), DbError> {
        sqlx::query!("SELECT pg_advisory_xact_lock($1)", lock.key())
            .execute(&mut *self.0)
            .await?;
        Ok(())
    }

    pub async fn commit(self) -> Result<(), DbError> {
        self.0.commit().await?;
        Ok(())
    }
}

impl Deref for Transaction {
    type Target = PgConnection;

    fn deref(&self) -> &PgConnection {
        &self.0
    }
}

impl DerefMut for Transaction {
    fn deref_mut(&mut self) -> &mut PgConnection {
        &mut self.0
    }
}
