//! The shared catalog: persons, works, recordings, releases, source tracks.
//!
//! Find-or-create functions are only race-free while holding
//! [`crate::Lock::CatalogIngest`]; take it in any transaction that creates
//! catalog entries.

use semitone_domain::{
    PerformanceId, PersonId, RecordingId, ReleaseId, SourceTrackId, WorkId,
    catalog::{
        CatalogNumber, ExternalId, Headline, ImageUrl, Isrc, Mbid, PerformanceRole, PersonName,
        Placement, Position, Provider, Title, WorkRole,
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
    pub recording_mbid: Option<Mbid>,
    pub release: Option<ReleaseId>,
    pub recording: Option<RecordingId>,
}

pub async fn insert_source_track(
    executor: impl PgExecutor<'_>,
    new: &NewSourceTrack<'_>,
) -> Result<SourceTrackId, DbError> {
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO source_tracks (provider, external_id, title, duration, isrc, release_id, recording_id, recording_mbid)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        RETURNING id
        "#,
        DbProvider::from(new.provider) as DbProvider,
        new.external_id.as_str(),
        new.title.as_str(),
        millis(new.duration),
        new.isrc.map(Isrc::as_str),
        new.release.map(ReleaseId::get),
        new.recording.map(RecordingId::get),
        new.recording_mbid.map(Mbid::as_uuid),
    )
    .fetch_one(executor)
    .await?;
    Ok(SourceTrackId::from_raw(id))
}

/// The live recording linked to MusicBrainz recording `mbid`, if any.
pub async fn recording_for_mbid(
    executor: impl PgExecutor<'_>,
    mbid: Mbid,
) -> Result<Option<RecordingId>, DbError> {
    let id = sqlx::query_scalar!(
        "SELECT id FROM recordings WHERE mbid = $1 AND merged_into IS NULL ORDER BY id LIMIT 1",
        mbid.as_uuid()
    )
    .fetch_optional(executor)
    .await?;
    Ok(id.map(RecordingId::from_raw))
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

/// Creates a whole work.
pub async fn insert_work(
    executor: impl PgExecutor<'_>,
    title: &Title,
    catalog_number: Option<&CatalogNumber>,
    headline: Headline,
) -> Result<WorkId, DbError> {
    let id = sqlx::query_scalar!(
        "INSERT INTO works (title, catalog_number, headline) VALUES ($1, $2, $3) RETURNING id",
        title.as_str(),
        catalog_number.map(CatalogNumber::as_str),
        DbHeadline::from(headline) as DbHeadline,
    )
    .fetch_one(executor)
    .await?;
    Ok(WorkId::from_raw(id))
}

/// Creates a movement of `parent`.
pub async fn insert_movement(
    executor: impl PgExecutor<'_>,
    parent: WorkId,
    title: &Title,
    position: Option<Position>,
) -> Result<WorkId, DbError> {
    let id = sqlx::query_scalar!(
        "INSERT INTO works (title, parent_id, position) VALUES ($1, $2, $3) RETURNING id",
        title.as_str(),
        parent.get(),
        position.map(|p| i32::from(p.get())),
    )
    .fetch_one(executor)
    .await?;
    Ok(WorkId::from_raw(id))
}

/// A whole work titled `title` that one of `people` is already credited on
/// (as composer of the work, or performer of one of its recordings), so
/// that movements arriving as separate tracks gather under one work.
pub async fn find_whole_work(
    executor: impl PgExecutor<'_>,
    title: &Title,
    people: &[PersonId],
) -> Result<Option<WorkId>, DbError> {
    let ids: Vec<i64> = people.iter().map(|p| p.get()).collect();
    let id = sqlx::query_scalar!(
        r#"SELECT w.id FROM works w
           WHERE w.parent_id IS NULL AND w.merged_into IS NULL AND w.title = $1
             AND (EXISTS (SELECT 1 FROM work_credits c WHERE c.work_id = w.id AND c.person_id = ANY($2))
               OR EXISTS (SELECT 1 FROM work_ancestors a
                          JOIN recordings r ON r.work_id = a.work_id
                          JOIN recording_credits c ON c.recording_id = r.id
                          WHERE a.ancestor_id = w.id AND c.person_id = ANY($2)))
           ORDER BY w.id LIMIT 1"#,
        title.as_str(),
        &ids,
    )
    .fetch_optional(executor)
    .await?;
    Ok(id.map(WorkId::from_raw))
}

/// The movement of `parent` at `position` (when known) or titled `title`.
pub async fn find_movement(
    executor: impl PgExecutor<'_>,
    parent: WorkId,
    title: &Title,
    position: Option<Position>,
) -> Result<Option<WorkId>, DbError> {
    let id = sqlx::query_scalar!(
        r#"SELECT id FROM works
           WHERE parent_id = $1 AND merged_into IS NULL
             AND (position = $3 OR ($3::int IS NULL AND title = $2))
           ORDER BY id LIMIT 1"#,
        parent.get(),
        title.as_str(),
        position.map(|p| i32::from(p.get())),
    )
    .fetch_optional(executor)
    .await?;
    Ok(id.map(WorkId::from_raw))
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

/// Inserts a performance of `work`, which must be a current whole work
/// (`None` otherwise).
pub async fn insert_performance(
    executor: impl PgExecutor<'_>,
    work: WorkId,
    title: &Title,
) -> Result<Option<PerformanceId>, DbError> {
    let id = sqlx::query_scalar!(
        r#"INSERT INTO performances (work_id, title)
           SELECT id, $2 FROM works WHERE id = $1 AND merged_into IS NULL AND parent_id IS NULL
           RETURNING id"#,
        work.get(),
        title.as_str(),
    )
    .fetch_optional(executor)
    .await?;
    Ok(id.map(PerformanceId::from_raw))
}

/// The performance of `work` that already has a recording on `release`:
/// how an album's movement tracks are grouped into one performance.
pub async fn performance_on_release(
    executor: impl PgExecutor<'_>,
    work: WorkId,
    release: ReleaseId,
) -> Result<Option<PerformanceId>, DbError> {
    let id = sqlx::query_scalar!(
        r#"SELECT p.id FROM performances p
           JOIN recordings r ON r.performance_id = p.id
           JOIN source_tracks st ON st.recording_id = r.id
           WHERE p.work_id = $1 AND st.release_id = $2
           ORDER BY p.id LIMIT 1"#,
        work.get(),
        release.get(),
    )
    .fetch_optional(executor)
    .await?;
    Ok(id.map(PerformanceId::from_raw))
}

pub async fn set_recording_performance(
    executor: impl PgExecutor<'_>,
    recording: RecordingId,
    performance: PerformanceId,
) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE recordings SET performance_id = $2 WHERE id = $1",
        recording.get(),
        performance.get()
    )
    .execute(executor)
    .await?;
    Ok(())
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

// ---------------------------------------------------------------------------
// MusicBrainz identities
// ---------------------------------------------------------------------------

/// The live entity linked to `mbid`, if any.
pub async fn find_person_by_mbid(
    executor: impl PgExecutor<'_>,
    mbid: Mbid,
) -> Result<Option<PersonId>, DbError> {
    let id = sqlx::query_scalar!(
        "SELECT id FROM persons WHERE mbid = $1 AND merged_into IS NULL",
        mbid.as_uuid()
    )
    .fetch_optional(executor)
    .await?;
    Ok(id.map(PersonId::from_raw))
}

pub async fn find_work_by_mbid(
    executor: impl PgExecutor<'_>,
    mbid: Mbid,
) -> Result<Option<WorkId>, DbError> {
    let id = sqlx::query_scalar!(
        "SELECT id FROM works WHERE mbid = $1 AND merged_into IS NULL",
        mbid.as_uuid()
    )
    .fetch_optional(executor)
    .await?;
    Ok(id.map(WorkId::from_raw))
}

pub async fn find_recording_by_mbid(
    executor: impl PgExecutor<'_>,
    mbid: Mbid,
) -> Result<Option<RecordingId>, DbError> {
    let id = sqlx::query_scalar!(
        "SELECT id FROM recordings WHERE mbid = $1 AND merged_into IS NULL",
        mbid.as_uuid()
    )
    .fetch_optional(executor)
    .await?;
    Ok(id.map(RecordingId::from_raw))
}

/// Creates a person known from MusicBrainz.
pub async fn insert_person(
    executor: impl PgExecutor<'_>,
    name: &PersonName,
    mbid: Option<Mbid>,
) -> Result<PersonId, DbError> {
    let id = sqlx::query_scalar!(
        "INSERT INTO persons (name, mbid) VALUES ($1, $2) RETURNING id",
        name.as_str(),
        mbid.map(Mbid::as_uuid),
    )
    .fetch_one(executor)
    .await?;
    Ok(PersonId::from_raw(id))
}

/// A work's identity and place in the tree, as enrichment needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkState {
    pub id: WorkId,
    pub mbid: Option<Mbid>,
    pub headline: Headline,
    pub placement: Option<Placement>,
    pub locked: bool,
}

/// The whole work a work belongs to (itself, if it is one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootWork {
    pub id: WorkId,
    pub title: String,
    pub mbid: Option<Mbid>,
    pub headline: Headline,
    pub has_composer: bool,
}

pub async fn root_work(
    executor: impl PgExecutor<'_>,
    work: WorkId,
) -> Result<Option<RootWork>, DbError> {
    let Some(w) = sqlx::query!(
        r#"SELECT root.id, root.title::text AS "title!", root.mbid, root.headline AS "headline: DbHeadline",
                  EXISTS (SELECT 1 FROM work_credits c WHERE c.work_id = root.id AND c.role = 'composer')
                      AS "has_composer!"
           FROM work_roots wr JOIN works root ON root.id = wr.root_id AND root.merged_into IS NULL
           WHERE wr.work_id = $1"#,
        work.get()
    )
    .fetch_optional(executor)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(RootWork {
        id: WorkId::from_raw(w.id),
        title: w.title,
        mbid: w.mbid.map(Mbid::from_uuid),
        headline: w.headline.into(),
        has_composer: w.has_composer,
    }))
}

pub async fn work_state(
    executor: impl PgExecutor<'_>,
    id: WorkId,
) -> Result<Option<WorkState>, DbError> {
    let Some(w) = sqlx::query!(
        r#"SELECT mbid, headline AS "headline: DbHeadline", parent_id, position, locked
           FROM works WHERE id = $1 AND merged_into IS NULL"#,
        id.get()
    )
    .fetch_optional(executor)
    .await?
    else {
        return Ok(None);
    };
    let placement = match (w.parent_id, w.position) {
        (Some(parent), position) => Some(Placement {
            parent: WorkId::from_raw(parent),
            position: position
                .and_then(|p| u16::try_from(p).ok())
                .and_then(|p| Position::new(p).ok())
                .unwrap_or(Position::FIRST),
        }),
        (None, _) => None,
    };
    Ok(Some(WorkState {
        id,
        mbid: w.mbid.map(Mbid::from_uuid),
        headline: w.headline.into(),
        placement,
        locked: w.locked,
    }))
}

/// What enrichment starts from: a source track and the recording it maps to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrichmentSubject {
    /// How to find the track in MusicBrainz: the recording the provider
    /// named, or its ISRC.
    pub lookup: EnrichmentLookup,
    pub recording: RecordingId,
    pub recording_mbid: Option<Mbid>,
    pub work: WorkId,
}

/// How a source track can be found in MusicBrainz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnrichmentLookup {
    Recording(Mbid),
    Isrc(Isrc),
}

/// Tracks that can be looked up in MusicBrainz (they carry an ISRC or a
/// recording id) whose recording is not yet linked to MusicBrainz.
pub async fn unenriched_source_tracks(
    executor: impl PgExecutor<'_>,
) -> Result<Vec<SourceTrackId>, DbError> {
    let ids = sqlx::query_scalar!(
        r#"SELECT st.id FROM source_tracks st
           JOIN recordings r ON r.id = st.recording_id AND r.merged_into IS NULL
           WHERE (st.isrc IS NOT NULL OR st.recording_mbid IS NOT NULL) AND r.mbid IS NULL
           ORDER BY st.id"#
    )
    .fetch_all(executor)
    .await?;
    Ok(ids.into_iter().map(SourceTrackId::from_raw).collect())
}

pub async fn enrichment_subject(
    executor: impl PgExecutor<'_>,
    track: SourceTrackId,
) -> Result<Option<EnrichmentSubject>, DbError> {
    let Some(row) = sqlx::query!(
        r#"SELECT st.isrc::text AS isrc, st.recording_mbid AS hint, r.id AS recording, r.mbid, r.work_id
           FROM source_tracks st JOIN recordings r ON r.id = st.recording_id AND r.merged_into IS NULL
           WHERE st.id = $1 AND (st.isrc IS NOT NULL OR st.recording_mbid IS NOT NULL)"#,
        track.get()
    )
    .fetch_optional(executor)
    .await?
    else {
        return Ok(None);
    };
    let lookup = match (row.hint, row.isrc) {
        (Some(hint), _) => EnrichmentLookup::Recording(Mbid::from_uuid(hint)),
        (None, Some(isrc)) => EnrichmentLookup::Isrc(
            Isrc::parse(&isrc).map_err(DbError::corrupt("source_track.isrc"))?,
        ),
        (None, None) => return Ok(None),
    };
    Ok(Some(EnrichmentSubject {
        lookup,
        recording: RecordingId::from_raw(row.recording),
        recording_mbid: row.mbid.map(Mbid::from_uuid),
        work: WorkId::from_raw(row.work_id),
    }))
}

/// Someone credited on a recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreditedPerson {
    pub id: PersonId,
    pub name: String,
    pub mbid: Option<Mbid>,
    pub role: PerformanceRole,
}

pub async fn recording_credits(
    executor: impl PgExecutor<'_>,
    recording: RecordingId,
) -> Result<Vec<CreditedPerson>, DbError> {
    Ok(sqlx::query!(
        r#"SELECT p.id, p.name::text AS "name!", p.mbid, c.role AS "role: DbPerformanceRole"
           FROM recording_credits c JOIN persons p ON p.id = c.person_id
           WHERE c.recording_id = $1 ORDER BY c.ordinal"#,
        recording.get()
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|r| CreditedPerson {
        id: PersonId::from_raw(r.id),
        name: r.name,
        mbid: r.mbid.map(Mbid::from_uuid),
        role: r.role.into(),
    })
    .collect())
}

/// Whether `person` is credited with `role` on `work`.
pub async fn has_work_credit(
    executor: impl PgExecutor<'_>,
    work: WorkId,
    person: PersonId,
    role: WorkRole,
) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM work_credits WHERE work_id = $1 AND person_id = $2 AND role = $3) AS "exists!""#,
        work.get(),
        person.get(),
        DbWorkRole::from(role) as DbWorkRole,
    )
    .fetch_one(executor)
    .await?)
}
