//! Staged imports of providers' listening-history exports.

use semitone_domain::{
    ImportId, UserId,
    catalog::{ExternalId, Provider},
    catalog::{Mbid, PersonName, Title},
    listening::{ImportSource, ImportStatus, ImportedPlay, ListeningTime},
};
use sqlx::{PgConnection, PgExecutor};
use time::OffsetDateTime;

use crate::{
    DbError,
    convert::{listening_time, millis},
    enums::{DbImportSource, DbImportStatus, DbProvider},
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
               INSERT INTO history_imports (user_id, provider, source, entries)
               VALUES ($1, $2, 'spotify', $3) RETURNING id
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
        r#"WITH dropped AS (DELETE FROM history_import_entries WHERE import_id = $1 RETURNING 1),
                dropped_plays AS (DELETE FROM history_import_plays WHERE import_id = $1 RETURNING 1)
           UPDATE history_imports
           SET skipped = skipped + (SELECT count(*) FROM dropped)::int + (SELECT count(*) FROM dropped_plays)::int,
               status = 'done', finished_at = now(), next_page = NULL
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
    pub source: ImportSource,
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
        r#"SELECT id, provider AS "provider: DbProvider", source AS "source: DbImportSource",
                  status AS "status: DbImportStatus",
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
        source: r.source.into(),
        provider: r.provider.into(),
        status: r.status.into(),
        entries: count(r.entries),
        imported: count(r.imported),
        skipped: count(r.skipped),
        created_at: r.created_at,
    })
    .collect())
}

// ---------------------------------------------------------------------------
// Plays named by metadata (ListenBrainz, Last.fm)
// ---------------------------------------------------------------------------

/// Starts an import of plays from `source`. With `remote_user`, the history
/// is still to be fetched, from page 1.
pub async fn create_plays(
    conn: &mut PgConnection,
    user: UserId,
    source: ImportSource,
    remote_user: Option<&str>,
    plays: &[ImportedPlay],
) -> Result<ImportId, DbError> {
    let id = sqlx::query_scalar!(
        r#"INSERT INTO history_imports (user_id, provider, source, entries, remote_user, next_page)
           VALUES ($1, 'submission', $2, 0, $3, CASE WHEN $3::text IS NULL THEN NULL ELSE 1 END)
           RETURNING id"#,
        user.get(),
        DbImportSource::from(source) as DbImportSource,
        remote_user,
    )
    .fetch_one(&mut *conn)
    .await?;
    let id = ImportId::from_raw(id);
    stage_plays(conn, id, plays, remote_user.map(|_| 1)).await?;
    Ok(id)
}

/// Adds `plays` to an import, and records the next page to fetch (`None`
/// once the whole history is staged).
pub async fn stage_plays(
    executor: impl PgExecutor<'_>,
    import: ImportId,
    plays: &[ImportedPlay],
    next_page: Option<u32>,
) -> Result<(), DbError> {
    let started: Vec<OffsetDateTime> = plays.iter().map(|p| p.started_at).collect();
    let artists: Vec<&str> = plays.iter().map(|p| p.artist.as_str()).collect();
    let titles: Vec<&str> = plays.iter().map(|p| p.title.as_str()).collect();
    let releases: Vec<Option<&str>> = plays
        .iter()
        .map(|p| p.release.as_ref().map(Title::as_str))
        .collect();
    let durations: Vec<Option<i64>> = plays.iter().map(|p| p.duration.map(millis)).collect();
    let recordings: Vec<Option<uuid::Uuid>> = plays
        .iter()
        .map(|p| p.recording.map(Mbid::as_uuid))
        .collect();
    sqlx::query!(
        r#"WITH staged AS (
               INSERT INTO history_import_plays (import_id, started_at, artist, title, release, duration, recording_mbid)
               SELECT $1, t.started_at, t.artist, t.title, t.release, t.duration, t.recording
               FROM unnest($2::timestamptz[], $3::text[], $4::text[], $5::text[], $6::bigint[], $7::uuid[])
                    AS t (started_at, artist, title, release, duration, recording)
               RETURNING 1
           )
           UPDATE history_imports SET entries = entries + (SELECT count(*) FROM staged)::int, next_page = $8
           WHERE id = $1"#,
        import.get(),
        &started,
        &artists as &[&str],
        &titles as &[&str],
        &releases as &[Option<&str>],
        &durations as &[Option<i64>],
        &recordings as &[Option<uuid::Uuid>],
        next_page.and_then(|p| i32::try_from(p).ok()),
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// The remote user and page still to fetch, if any.
pub async fn pending_page(
    executor: impl PgExecutor<'_>,
    import: ImportId,
) -> Result<Option<(String, u32)>, DbError> {
    let row = sqlx::query!(
        "SELECT remote_user, next_page FROM history_imports WHERE id = $1",
        import.get()
    )
    .fetch_optional(executor)
    .await?;
    Ok(row.and_then(|r| Some((r.remote_user?, u32::try_from(r.next_page?).ok()?))))
}

/// A staged play awaiting import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedPlay {
    pub id: i64,
    pub play: ImportedPlay,
}

/// The next staged plays, oldest first.
pub async fn next_plays(
    executor: impl PgExecutor<'_>,
    import: ImportId,
    limit: i64,
) -> Result<Vec<StagedPlay>, DbError> {
    sqlx::query!(
        r#"SELECT id, started_at, artist::text AS "artist!", title::text AS "title!", release::text AS release,
                  duration, recording_mbid
           FROM history_import_plays WHERE import_id = $1 ORDER BY started_at, id LIMIT $2"#,
        import.get(),
        limit,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|r| {
        Ok(StagedPlay {
            id: r.id,
            play: ImportedPlay {
                started_at: r.started_at,
                artist: PersonName::parse(&r.artist).map_err(DbError::corrupt("import_play.artist"))?,
                title: Title::parse(&r.title).map_err(DbError::corrupt("import_play.title"))?,
                release: r.release.as_deref().map(Title::parse).transpose().map_err(DbError::corrupt("import_play.release"))?,
                duration: r.duration.map(|d| listening_time(d, "import_play.duration")).transpose()?,
                recording: r.recording_mbid.map(Mbid::from_uuid),
            },
        })
    })
    .collect()
}

/// Records the outcome of one staged play and removes it.
pub async fn settle_play(
    executor: impl PgExecutor<'_>,
    play: i64,
    imported: bool,
) -> Result<(), DbError> {
    sqlx::query!(
        r#"WITH settled AS (DELETE FROM history_import_plays WHERE id = $1 RETURNING import_id)
           UPDATE history_imports SET imported = imported + $2::int, skipped = skipped + 1 - $2::int
           WHERE id = (SELECT import_id FROM settled)"#,
        play,
        i32::from(imported),
    )
    .execute(executor)
    .await?;
    Ok(())
}
