//! Staged imports of providers' listening-history exports.

use semitone_domain::{
    ImportId, UserId,
    catalog::{ExternalId, Provider},
    listening::{ImportStatus, ListeningTime},
};
use sqlx::PgExecutor;
use time::OffsetDateTime;

use crate::{
    DbError,
    convert::{listening_time, millis},
    enums::{DbImportStatus, DbProvider},
};

/// One stream to import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedEntry {
    pub id: i64,
    pub track: ExternalId,
    pub ended_at: OffsetDateTime,
    pub played: ListeningTime,
}

/// Stages an import of `entries` (track, ended at, played) for `user`.
pub async fn create(
    executor: impl PgExecutor<'_>,
    user: UserId,
    provider: Provider,
    entries: &[(ExternalId, OffsetDateTime, ListeningTime)],
) -> Result<ImportId, DbError> {
    let tracks: Vec<&str> = entries.iter().map(|(t, _, _)| t.as_str()).collect();
    let ended: Vec<OffsetDateTime> = entries.iter().map(|(_, e, _)| *e).collect();
    let played: Vec<i64> = entries.iter().map(|(_, _, p)| millis(*p)).collect();
    let id = sqlx::query_scalar!(
        r#"WITH created AS (
               INSERT INTO history_imports (user_id, provider, entries) VALUES ($1, $2, $3) RETURNING id
           ), staged AS (
               INSERT INTO history_import_entries (import_id, external_id, ended_at, played)
               SELECT created.id, t.track, t.ended_at, t.played
               FROM created, unnest($4::text[], $5::timestamptz[], $6::bigint[]) AS t (track, ended_at, played)
           )
           SELECT id AS "id!" FROM created"#,
        user.get(),
        DbProvider::from(provider) as DbProvider,
        i32::try_from(entries.len()).unwrap_or(i32::MAX),
        &tracks as &[&str],
        &ended,
        &played,
    )
    .fetch_one(executor)
    .await?;
    Ok(ImportId::from_raw(id))
}

/// The owner and status of an import.
pub async fn owner(
    executor: impl PgExecutor<'_>,
    id: ImportId,
) -> Result<Option<(UserId, ImportStatus)>, DbError> {
    let row = sqlx::query!(
        r#"SELECT user_id, status AS "status: DbImportStatus" FROM history_imports WHERE id = $1"#,
        id.get()
    )
    .fetch_optional(executor)
    .await?;
    Ok(row.map(|r| (UserId::from_raw(r.user_id), r.status.into())))
}

/// The next staged entries, oldest first.
pub async fn next_entries(
    executor: impl PgExecutor<'_>,
    id: ImportId,
    limit: i64,
) -> Result<Vec<StagedEntry>, DbError> {
    sqlx::query!(
        r#"SELECT id, external_id::text AS "external_id!", ended_at, played
           FROM history_import_entries WHERE import_id = $1 ORDER BY id LIMIT $2"#,
        id.get(),
        limit,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|r| {
        Ok(StagedEntry {
            id: r.id,
            track: ExternalId::parse(&r.external_id)
                .map_err(DbError::corrupt("import_entry.external_id"))?,
            ended_at: r.ended_at,
            played: listening_time(r.played, "import_entry.played")?,
        })
    })
    .collect()
}

/// Records the outcome of one staged entry and removes it.
pub async fn settle_entry(
    executor: impl PgExecutor<'_>,
    entry: i64,
    imported: bool,
) -> Result<(), DbError> {
    sqlx::query!(
        r#"WITH settled AS (DELETE FROM history_import_entries WHERE id = $1 RETURNING import_id)
           UPDATE history_imports SET imported = imported + $2::int, skipped = skipped + 1 - $2::int
           WHERE id = (SELECT import_id FROM settled)"#,
        entry,
        i32::from(imported),
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// Ends an import: remaining entries (if any) count as skipped.
pub async fn finish(executor: impl PgExecutor<'_>, id: ImportId) -> Result<(), DbError> {
    sqlx::query!(
        r#"WITH dropped AS (DELETE FROM history_import_entries WHERE import_id = $1 RETURNING 1)
           UPDATE history_imports
           SET skipped = skipped + (SELECT count(*) FROM dropped)::int, status = 'done', finished_at = now()
           WHERE id = $1 AND status = 'running'"#,
        id.get(),
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// How an import is going, for its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSummary {
    pub id: ImportId,
    pub provider: Provider,
    pub status: ImportStatus,
    pub entries: u32,
    pub imported: u32,
    pub skipped: u32,
    pub created_at: OffsetDateTime,
}

pub async fn for_user(
    executor: impl PgExecutor<'_>,
    user: UserId,
    limit: i64,
) -> Result<Vec<ImportSummary>, DbError> {
    let count = |n: i32| u32::try_from(n).unwrap_or(0);
    Ok(sqlx::query!(
        r#"SELECT id, provider AS "provider: DbProvider", status AS "status: DbImportStatus",
                  entries, imported, skipped, created_at
           FROM history_imports WHERE user_id = $1 ORDER BY created_at DESC LIMIT $2"#,
        user.get(),
        limit,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|r| ImportSummary {
        id: ImportId::from_raw(r.id),
        provider: r.provider.into(),
        status: r.status.into(),
        entries: count(r.entries),
        imported: count(r.imported),
        skipped: count(r.skipped),
        created_at: r.created_at,
    })
    .collect())
}
