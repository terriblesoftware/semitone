//! The shared catalog: persons, works, recordings, releases, source tracks.
//!
//! Find-or-create functions are only race-free while holding
//! [`crate::Lock::CatalogIngest`]; take it in any transaction that creates
//! catalog entries.

use semitone_domain::{
    PersonId, RecordingId, ReleaseId, SourceTrackId, WorkId,
    catalog::{
        ExternalId, Headline, ImageUrl, Isrc, PerformanceRole, PersonName, Provider, Title,
        WorkRole,
    },
    listening::ListeningTime,
};
use sqlx::PgExecutor;

use crate::{
    DbError,
    convert::{listening_time, millis},
    enums::{DbHeadline, DbPerformanceRole, DbProvider, DbWorkRole},
};

/// The engine's view of a source track: identity and length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceTrackSummary {
    pub id: SourceTrackId,
    pub duration: ListeningTime,
}

pub async fn find_source_track(
    executor: impl PgExecutor<'_>,
    provider: Provider,
    external_id: &ExternalId,
) -> Result<Option<SourceTrackSummary>, DbError> {
    let Some(row) = sqlx::query!(
        "SELECT id, duration FROM source_tracks WHERE provider = $1 AND external_id = $2",
        DbProvider::from(provider) as DbProvider,
        external_id.as_str(),
    )
    .fetch_optional(executor)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(SourceTrackSummary {
        id: SourceTrackId::from_raw(row.id),
        duration: listening_time(row.duration, "source_track.duration")?,
    }))
}

#[derive(Debug)]
pub struct NewSourceTrack<'a> {
    pub provider: Provider,
    pub external_id: &'a ExternalId,
    pub title: &'a Title,
    pub duration: ListeningTime,
    pub isrc: Option<&'a Isrc>,
    pub release: Option<ReleaseId>,
    pub recording: Option<RecordingId>,
}

pub async fn insert_source_track(
    executor: impl PgExecutor<'_>,
    new: &NewSourceTrack<'_>,
) -> Result<SourceTrackId, DbError> {
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO source_tracks (provider, external_id, title, duration, isrc, release_id, recording_id)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id
        "#,
        DbProvider::from(new.provider) as DbProvider,
        new.external_id.as_str(),
        new.title.as_str(),
        millis(new.duration),
        new.isrc.map(Isrc::as_str),
        new.release.map(ReleaseId::get),
        new.recording.map(RecordingId::get),
    )
    .fetch_one(executor)
    .await?;
    Ok(SourceTrackId::from_raw(id))
}

/// A recording already known under this ISRC, if any.
pub async fn recording_for_isrc(
    executor: impl PgExecutor<'_>,
    isrc: &Isrc,
) -> Result<Option<RecordingId>, DbError> {
    let id = sqlx::query_scalar!(
        r#"
        SELECT recording_id AS "recording_id!" FROM source_tracks
        WHERE isrc = $1 AND recording_id IS NOT NULL
        ORDER BY first_seen_at
        LIMIT 1
        "#,
        isrc.as_str(),
    )
    .fetch_optional(executor)
    .await?;
    Ok(id.map(RecordingId::from_raw))
}

/// The person linked to `external_id` at `provider`, created if new.
pub async fn find_or_create_person(
    executor: impl PgExecutor<'_>,
    provider: Provider,
    external_id: &ExternalId,
    name: &PersonName,
) -> Result<PersonId, DbError> {
    let id = sqlx::query_scalar!(
        r#"
        WITH existing AS (
            SELECT person_id FROM person_links WHERE provider = $1 AND external_id = $2
        ), created AS (
            INSERT INTO persons (name) SELECT $3 WHERE NOT EXISTS (SELECT 1 FROM existing)
            RETURNING id
        ), linked AS (
            INSERT INTO person_links (provider, external_id, person_id)
            SELECT $1, $2, id FROM created
        )
        SELECT coalesce((SELECT person_id FROM existing), (SELECT id FROM created)) AS "id!"
        "#,
        DbProvider::from(provider) as DbProvider,
        external_id.as_str(),
        name.as_str(),
    )
    .fetch_one(executor)
    .await?;
    Ok(PersonId::from_raw(id))
}

/// The release linked to `external_id` at `provider`, created if new.
pub async fn find_or_create_release(
    executor: impl PgExecutor<'_>,
    provider: Provider,
    external_id: &ExternalId,
    title: &Title,
    image: Option<&ImageUrl>,
) -> Result<ReleaseId, DbError> {
    let id = sqlx::query_scalar!(
        r#"
        WITH existing AS (
            SELECT release_id FROM release_links WHERE provider = $1 AND external_id = $2
        ), created AS (
            INSERT INTO releases (title, image_url) SELECT $3, $4 WHERE NOT EXISTS (SELECT 1 FROM existing)
            RETURNING id
        ), linked AS (
            INSERT INTO release_links (provider, external_id, release_id)
            SELECT $1, $2, id FROM created
        )
        SELECT coalesce((SELECT release_id FROM existing), (SELECT id FROM created)) AS "id!"
        "#,
        DbProvider::from(provider) as DbProvider,
        external_id.as_str(),
        title.as_str(),
        image.map(ImageUrl::as_str),
    )
    .fetch_one(executor)
    .await?;
    Ok(ReleaseId::from_raw(id))
}

pub async fn insert_work(
    executor: impl PgExecutor<'_>,
    title: &Title,
    headline: Headline,
) -> Result<WorkId, DbError> {
    let id = sqlx::query_scalar!(
        "INSERT INTO works (title, headline) VALUES ($1, $2) RETURNING id",
        title.as_str(),
        DbHeadline::from(headline) as DbHeadline,
    )
    .fetch_one(executor)
    .await?;
    Ok(WorkId::from_raw(id))
}

pub async fn insert_work_credit(
    executor: impl PgExecutor<'_>,
    work: WorkId,
    person: PersonId,
    role: WorkRole,
    ordinal: u8,
) -> Result<(), DbError> {
    sqlx::query!(
        "INSERT INTO work_credits (work_id, person_id, role, ordinal) VALUES ($1, $2, $3, $4)
         ON CONFLICT DO NOTHING",
        work.get(),
        person.get(),
        DbWorkRole::from(role) as DbWorkRole,
        i16::from(ordinal),
    )
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn insert_recording(
    executor: impl PgExecutor<'_>,
    work: WorkId,
    title: &Title,
    duration: Option<ListeningTime>,
) -> Result<RecordingId, DbError> {
    let id = sqlx::query_scalar!(
        "INSERT INTO recordings (work_id, title, duration) VALUES ($1, $2, $3) RETURNING id",
        work.get(),
        title.as_str(),
        duration.map(millis),
    )
    .fetch_one(executor)
    .await?;
    Ok(RecordingId::from_raw(id))
}

pub async fn insert_recording_credit(
    executor: impl PgExecutor<'_>,
    recording: RecordingId,
    person: PersonId,
    role: PerformanceRole,
    ordinal: u8,
) -> Result<(), DbError> {
    sqlx::query!(
        "INSERT INTO recording_credits (recording_id, person_id, role, ordinal) VALUES ($1, $2, $3, $4)
         ON CONFLICT DO NOTHING",
        recording.get(),
        person.get(),
        DbPerformanceRole::from(role) as DbPerformanceRole,
        i16::from(ordinal),
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// Whether `person` is credited as the composer of any work.
pub async fn is_composer(executor: impl PgExecutor<'_>, person: PersonId) -> Result<bool, DbError> {
    let known = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM work_credits WHERE person_id = $1 AND role = 'composer') AS "known!""#,
        person.get(),
    )
    .fetch_one(executor)
    .await?;
    Ok(known)
}
