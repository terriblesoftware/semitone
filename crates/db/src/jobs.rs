//! A small durable job queue on Postgres.
//!
//! Workers claim the next due job with `FOR UPDATE SKIP LOCKED`, pushing its
//! `run_at` forward by a lease: a crashed worker's job simply becomes due
//! again. A `dedupe_key` keeps at most one pending job per subject.

use serde_json::Value;
use sqlx::PgExecutor;
use time::OffsetDateTime;

use crate::DbError;

/// A job as stored: an opaque kind and payload interpreted by the app.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredJob {
    pub id: i64,
    pub kind: String,
    pub payload: Value,
    /// Including the current attempt.
    pub attempts: u32,
}

/// Queues a job unless one with the same `dedupe_key` is already pending.
/// Returns whether a job was queued.
pub async fn enqueue(
    executor: impl PgExecutor<'_>,
    kind: &str,
    payload: &Value,
    dedupe_key: Option<&str>,
    run_at: OffsetDateTime,
) -> Result<bool, DbError> {
    let result = sqlx::query!(
        r#"INSERT INTO jobs (kind, payload, dedupe_key, run_at) VALUES ($1, $2, $3, $4)
           ON CONFLICT (dedupe_key) DO NOTHING"#,
        kind,
        payload,
        dedupe_key,
        run_at,
    )
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Claims the next job due at `now`, leasing it until `lease_until`.
pub async fn claim(
    executor: impl PgExecutor<'_>,
    now: OffsetDateTime,
    lease_until: OffsetDateTime,
) -> Result<Option<StoredJob>, DbError> {
    let row = sqlx::query!(
        r#"UPDATE jobs SET run_at = $2, attempts = attempts + 1
           WHERE id = (
               SELECT id FROM jobs WHERE run_at <= $1
               ORDER BY run_at, id
               LIMIT 1
               FOR UPDATE SKIP LOCKED
           )
           RETURNING id, kind, payload, attempts"#,
        now,
        lease_until,
    )
    .fetch_optional(executor)
    .await?;
    Ok(row.map(|r| StoredJob {
        id: r.id,
        kind: r.kind,
        payload: r.payload,
        attempts: u32::try_from(r.attempts).unwrap_or(u32::MAX),
    }))
}

/// Removes a finished (or abandoned) job.
pub async fn finish(executor: impl PgExecutor<'_>, id: i64) -> Result<(), DbError> {
    sqlx::query!("DELETE FROM jobs WHERE id = $1", id)
        .execute(executor)
        .await?;
    Ok(())
}

/// Schedules another attempt at `run_at`, recording why this one failed.
pub async fn retry(
    executor: impl PgExecutor<'_>,
    id: i64,
    run_at: OffsetDateTime,
    error: &str,
) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE jobs SET run_at = $2, last_error = $3 WHERE id = $1",
        id,
        run_at,
        error
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// Runs a job again at `run_at` because it made progress and has more to do
/// (not because it failed): its attempt count starts over.
pub async fn continue_at(
    executor: impl PgExecutor<'_>,
    id: i64,
    run_at: OffsetDateTime,
) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE jobs SET run_at = $2, attempts = 0, last_error = NULL WHERE id = $1",
        id,
        run_at
    )
    .execute(executor)
    .await?;
    Ok(())
}
