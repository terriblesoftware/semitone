//! Applying catalog edits, and the edit history.
//!
//! [`apply`] executes an edit as a compare-and-set: each statement only
//! matches rows still holding the edit's `from` value, so a stale edit
//! changes nothing and is reported as a [`ApplyError::Conflict`]. Run it in
//! the same transaction as [`record`], so history and catalog never diverge.

use std::collections::BTreeSet;

use semitone_domain::{
    EditId, PerformanceId, PersonId, RecordingId, SourceTrackId, UserId, WorkId,
    account::Username,
    catalog::{
        CatalogNumber, Headline, Mbid, PerformanceRole, PersonName, Placement, Title, WorkRole,
    },
    edit::{
        CatalogEdit, EditAuthor, EditReason, EditRecord, EditSource, EntityKind, EntityRef,
        MergeTarget,
    },
};
use serde_json::Value;
use sqlx::{PgConnection, PgExecutor, types::Json};
use thiserror::Error;
use time::OffsetDateTime;

use crate::{
    DbError,
    enums::{DbEditSource, DbEntityKind, DbHeadline, DbPerformanceRole, DbWorkRole},
    error::violated_constraint,
};

// ---------------------------------------------------------------------------
// Applying
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum ApplyError {
    /// The current state no longer matches what the edit expects to change.
    #[error("the catalog changed since this edit was prepared")]
    Conflict,
    #[error("{0:?} does not exist")]
    NotFound(EntityRef),
    /// The entity was merged away; edit the entity it was merged into.
    #[error("{0:?} was merged into another entity")]
    Merged(EntityRef),
    /// The change would make a work part of itself.
    #[error("a work cannot become part of itself")]
    Cycle,
    /// A recording would belong to a performance of another work.
    #[error("a recording can only belong to a performance of its own work")]
    OutsidePerformance,
    /// The edit is not applied through this function (e.g. creation).
    #[error("this kind of edit cannot be applied directly")]
    Unsupported,
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for ApplyError {
    fn from(err: sqlx::Error) -> Self {
        match violated_constraint(&err) {
            Some("works_no_cycles") => Self::Cycle,
            Some("recordings_performance_within_work") => Self::OutsidePerformance,
            _ => Self::Db(err.into()),
        }
    }
}

/// Applies `edit` to the catalog.
pub async fn apply(conn: &mut PgConnection, edit: &CatalogEdit) -> Result<(), ApplyError> {
    match edit {
        CatalogEdit::RenamePerson { person, from, to } => {
            rename_person(conn, *person, from, to).await
        }
        CatalogEdit::RenameWork { work, from, to } => rename_work(conn, *work, from, to).await,
        CatalogEdit::SetCatalogNumber { work, from, to } => {
            set_catalog_number(conn, *work, from.as_ref(), to.as_ref()).await
        }
        CatalogEdit::SetHeadline { work, from, to } => set_headline(conn, *work, *from, *to).await,
        CatalogEdit::SetPlacement { work, from, to } => {
            set_placement(conn, *work, *from, *to).await
        }
        CatalogEdit::SetWorkCredit {
            work,
            person,
            role,
            present,
        } => set_work_credit(conn, *work, *person, *role, *present).await,
        CatalogEdit::SetRecordingCredit {
            recording,
            person,
            role,
            present,
        } => set_recording_credit(conn, *recording, *person, *role, *present).await,
        CatalogEdit::RenameRecording {
            recording,
            from,
            to,
        } => rename_recording(conn, *recording, from, to).await,
        CatalogEdit::MoveRecording {
            recording,
            from,
            to,
        } => move_recording(conn, *recording, *from, *to).await,
        CatalogEdit::MatchSourceTrack { track, from, to } => {
            match_source_track(conn, *track, *from, *to).await
        }
        CatalogEdit::SetLocked { entity, locked } => set_locked(conn, *entity, *locked).await,
        CatalogEdit::LinkMusicBrainz { entity, from, to } => {
            link_musicbrainz(conn, *entity, *from, *to).await
        }
        CatalogEdit::Merge(target) => merge(conn, *target).await,
        CatalogEdit::RenamePerformance {
            performance,
            from,
            to,
        } => rename_performance(conn, *performance, from, to).await,
        CatalogEdit::SetPerformance {
            recording,
            from,
            to,
        } => set_performance(conn, *recording, *from, *to).await,
        CatalogEdit::CreateWork { .. } | CatalogEdit::CreatePerformance { .. } => {
            Err(ApplyError::Unsupported)
        }
    }
}

async fn rename_person(
    conn: &mut PgConnection,
    person: PersonId,
    from: &PersonName,
    to: &PersonName,
) -> Result<(), ApplyError> {
    let r = sqlx::query!(
        "UPDATE persons SET name = $3 WHERE id = $1 AND name = $2 AND merged_into IS NULL",
        person.get(),
        from.as_str(),
        to.as_str(),
    )
    .execute(&mut *conn)
    .await?;
    expect_changed(conn, r.rows_affected(), EntityRef::Person(person)).await
}

async fn rename_work(
    conn: &mut PgConnection,
    work: WorkId,
    from: &Title,
    to: &Title,
) -> Result<(), ApplyError> {
    let r = sqlx::query!(
        "UPDATE works SET title = $3 WHERE id = $1 AND title = $2 AND merged_into IS NULL",
        work.get(),
        from.as_str(),
        to.as_str(),
    )
    .execute(&mut *conn)
    .await?;
    expect_changed(conn, r.rows_affected(), EntityRef::Work(work)).await
}

async fn set_catalog_number(
    conn: &mut PgConnection,
    work: WorkId,
    from: Option<&CatalogNumber>,
    to: Option<&CatalogNumber>,
) -> Result<(), ApplyError> {
    let r = sqlx::query!(
        r#"UPDATE works SET catalog_number = $3
           WHERE id = $1 AND catalog_number IS NOT DISTINCT FROM $2 AND merged_into IS NULL"#,
        work.get(),
        from.map(CatalogNumber::as_str),
        to.map(CatalogNumber::as_str),
    )
    .execute(&mut *conn)
    .await?;
    expect_changed(conn, r.rows_affected(), EntityRef::Work(work)).await
}

async fn set_headline(
    conn: &mut PgConnection,
    work: WorkId,
    from: Headline,
    to: Headline,
) -> Result<(), ApplyError> {
    let r = sqlx::query!(
        "UPDATE works SET headline = $3 WHERE id = $1 AND headline = $2 AND merged_into IS NULL",
        work.get(),
        DbHeadline::from(from) as DbHeadline,
        DbHeadline::from(to) as DbHeadline,
    )
    .execute(&mut *conn)
    .await?;
    expect_changed(conn, r.rows_affected(), EntityRef::Work(work)).await
}

async fn set_placement(
    conn: &mut PgConnection,
    work: WorkId,
    from: Option<Placement>,
    to: Option<Placement>,
) -> Result<(), ApplyError> {
    if let Some(to) = to {
        ensure_live(conn, EntityRef::Work(to.parent)).await?;
    }
    let r = sqlx::query!(
        r#"UPDATE works SET parent_id = $4, position = $5
           WHERE id = $1 AND merged_into IS NULL
             AND parent_id IS NOT DISTINCT FROM $2 AND position IS NOT DISTINCT FROM $3"#,
        work.get(),
        from.map(|p| p.parent.get()),
        from.map(|p| i32::from(p.position.get())),
        to.map(|p| p.parent.get()),
        to.map(|p| i32::from(p.position.get())),
    )
    .execute(&mut *conn)
    .await?;
    expect_changed(conn, r.rows_affected(), EntityRef::Work(work)).await
}

async fn set_work_credit(
    conn: &mut PgConnection,
    work: WorkId,
    person: PersonId,
    role: WorkRole,
    present: bool,
) -> Result<(), ApplyError> {
    ensure_live(conn, EntityRef::Work(work)).await?;
    ensure_live(conn, EntityRef::Person(person)).await?;
    let role = DbWorkRole::from(role);
    let changed = if present {
        sqlx::query!(
            r#"INSERT INTO work_credits (work_id, person_id, role, ordinal)
               SELECT $1, $2, $3, coalesce(max(ordinal) + 1, 0) FROM work_credits WHERE work_id = $1
               ON CONFLICT DO NOTHING"#,
            work.get(),
            person.get(),
            role as DbWorkRole,
        )
        .execute(&mut *conn)
        .await?
    } else {
        sqlx::query!(
            "DELETE FROM work_credits WHERE work_id = $1 AND person_id = $2 AND role = $3",
            work.get(),
            person.get(),
            role as DbWorkRole,
        )
        .execute(&mut *conn)
        .await?
    };
    conflict_unless_one(changed.rows_affected())
}

async fn set_recording_credit(
    conn: &mut PgConnection,
    recording: RecordingId,
    person: PersonId,
    role: PerformanceRole,
    present: bool,
) -> Result<(), ApplyError> {
    ensure_live(conn, EntityRef::Recording(recording)).await?;
    ensure_live(conn, EntityRef::Person(person)).await?;
    let role = DbPerformanceRole::from(role);
    let changed = if present {
        sqlx::query!(
            r#"INSERT INTO recording_credits (recording_id, person_id, role, ordinal)
               SELECT $1, $2, $3, coalesce(max(ordinal) + 1, 0)
               FROM recording_credits WHERE recording_id = $1
               ON CONFLICT DO NOTHING"#,
            recording.get(),
            person.get(),
            role as DbPerformanceRole,
        )
        .execute(&mut *conn)
        .await?
    } else {
        sqlx::query!(
            "DELETE FROM recording_credits WHERE recording_id = $1 AND person_id = $2 AND role = $3",
            recording.get(),
            person.get(),
            role as DbPerformanceRole,
        )
        .execute(&mut *conn)
        .await?
    };
    conflict_unless_one(changed.rows_affected())
}

async fn rename_recording(
    conn: &mut PgConnection,
    recording: RecordingId,
    from: &Title,
    to: &Title,
) -> Result<(), ApplyError> {
    let r = sqlx::query!(
        "UPDATE recordings SET title = $3 WHERE id = $1 AND title = $2 AND merged_into IS NULL",
        recording.get(),
        from.as_str(),
        to.as_str(),
    )
    .execute(&mut *conn)
    .await?;
    expect_changed(conn, r.rows_affected(), EntityRef::Recording(recording)).await
}

async fn move_recording(
    conn: &mut PgConnection,
    recording: RecordingId,
    from: WorkId,
    to: WorkId,
) -> Result<(), ApplyError> {
    ensure_live(conn, EntityRef::Work(to)).await?;
    let r = sqlx::query!(
        "UPDATE recordings SET work_id = $3 WHERE id = $1 AND work_id = $2 AND merged_into IS NULL",
        recording.get(),
        from.get(),
        to.get(),
    )
    .execute(&mut *conn)
    .await?;
    expect_changed(conn, r.rows_affected(), EntityRef::Recording(recording)).await
}

async fn rename_performance(
    conn: &mut PgConnection,
    performance: PerformanceId,
    from: &Title,
    to: &Title,
) -> Result<(), ApplyError> {
    let r = sqlx::query!(
        "UPDATE performances SET title = $3 WHERE id = $1 AND title = $2",
        performance.get(),
        from.as_str(),
        to.as_str(),
    )
    .execute(&mut *conn)
    .await?;
    expect_changed(conn, r.rows_affected(), EntityRef::Performance(performance)).await
}

/// Groups `recording` into `to`; the database refuses a performance of
/// another work (`recordings_performance_within_work`).
async fn set_performance(
    conn: &mut PgConnection,
    recording: RecordingId,
    from: Option<PerformanceId>,
    to: Option<PerformanceId>,
) -> Result<(), ApplyError> {
    if let Some(to) = to {
        ensure_live(conn, EntityRef::Performance(to)).await?;
    }
    let r = sqlx::query!(
        r#"UPDATE recordings SET performance_id = $3
           WHERE id = $1 AND performance_id IS NOT DISTINCT FROM $2 AND merged_into IS NULL"#,
        recording.get(),
        from.map(PerformanceId::get),
        to.map(PerformanceId::get),
    )
    .execute(&mut *conn)
    .await?;
    expect_changed(conn, r.rows_affected(), EntityRef::Recording(recording)).await
}

async fn match_source_track(
    conn: &mut PgConnection,
    track: SourceTrackId,
    from: Option<RecordingId>,
    to: Option<RecordingId>,
) -> Result<(), ApplyError> {
    if let Some(to) = to {
        ensure_live(conn, EntityRef::Recording(to)).await?;
    }
    let r = sqlx::query!(
        "UPDATE source_tracks SET recording_id = $3 WHERE id = $1 AND recording_id IS NOT DISTINCT FROM $2",
        track.get(),
        from.map(RecordingId::get),
        to.map(RecordingId::get),
    )
    .execute(&mut *conn)
    .await?;
    expect_changed(conn, r.rows_affected(), EntityRef::SourceTrack(track)).await
}

async fn link_musicbrainz(
    conn: &mut PgConnection,
    entity: EntityRef,
    from: Option<Mbid>,
    to: Option<Mbid>,
) -> Result<(), ApplyError> {
    let (id, from, to) = (
        entity.raw_id(),
        from.map(Mbid::as_uuid),
        to.map(Mbid::as_uuid),
    );
    let result = match entity {
        EntityRef::Person(_) => {
            sqlx::query!(
                "UPDATE persons SET mbid = $3 WHERE id = $1 AND mbid IS NOT DISTINCT FROM $2 AND merged_into IS NULL",
                id,
                from,
                to
            )
            .execute(&mut *conn)
            .await
        }
        EntityRef::Work(_) => {
            sqlx::query!(
                "UPDATE works SET mbid = $3 WHERE id = $1 AND mbid IS NOT DISTINCT FROM $2 AND merged_into IS NULL",
                id,
                from,
                to
            )
            .execute(&mut *conn)
            .await
        }
        EntityRef::Recording(_) => {
            sqlx::query!(
                "UPDATE recordings SET mbid = $3 WHERE id = $1 AND mbid IS NOT DISTINCT FROM $2 AND merged_into IS NULL",
                id,
                from,
                to
            )
            .execute(&mut *conn)
            .await
        }
        EntityRef::Release(_) | EntityRef::SourceTrack(_) | EntityRef::Performance(_) => {
            return Err(ApplyError::Unsupported);
        }
    };
    match result {
        Ok(r) => expect_changed(conn, r.rows_affected(), entity).await,
        // Another entity already holds this MBID: they should be merged instead.
        Err(err) if violated_constraint(&err).is_some_and(|c| c.ends_with("_mbid_key")) => {
            Err(ApplyError::Conflict)
        }
        Err(err) => Err(err.into()),
    }
}

async fn set_locked(
    conn: &mut PgConnection,
    entity: EntityRef,
    locked: bool,
) -> Result<(), ApplyError> {
    let id = entity.raw_id();
    let r = match entity {
        EntityRef::Person(_) => {
            sqlx::query!(
                "UPDATE persons SET locked = $2 WHERE id = $1 AND locked <> $2 AND merged_into IS NULL",
                id,
                locked
            )
            .execute(&mut *conn)
            .await?
        }
        EntityRef::Work(_) => {
            sqlx::query!(
                "UPDATE works SET locked = $2 WHERE id = $1 AND locked <> $2 AND merged_into IS NULL",
                id,
                locked
            )
            .execute(&mut *conn)
            .await?
        }
        EntityRef::Recording(_) => {
            sqlx::query!(
                "UPDATE recordings SET locked = $2 WHERE id = $1 AND locked <> $2 AND merged_into IS NULL",
                id,
                locked
            )
            .execute(&mut *conn)
            .await?
        }
        EntityRef::Performance(_) => {
            sqlx::query!(
                "UPDATE performances SET locked = $2 WHERE id = $1 AND locked <> $2",
                id,
                locked
            )
            .execute(&mut *conn)
            .await?
        }
        EntityRef::Release(_) | EntityRef::SourceTrack(_) => return Err(ApplyError::Unsupported),
    };
    expect_changed(conn, r.rows_affected(), entity).await
}

/// Moves every reference from one entity to another, then leaves the merged
/// entity behind as a redirect (and re-points older redirects to it).
async fn merge(conn: &mut PgConnection, target: MergeTarget) -> Result<(), ApplyError> {
    if target.is_reflexive() {
        return Err(ApplyError::Conflict);
    }
    let [from, into] = target.entities();
    ensure_live(conn, from).await?;
    ensure_live(conn, into).await?;
    match target {
        MergeTarget::Works { from, into } => merge_works(conn, from, into).await,
        MergeTarget::Recordings { from, into } => merge_recordings(conn, from, into).await,
        MergeTarget::Persons { from, into } => merge_persons(conn, from, into).await,
    }
}

async fn merge_works(
    conn: &mut PgConnection,
    from: WorkId,
    into: WorkId,
) -> Result<(), ApplyError> {
    let (from, into) = (from.get(), into.get());
    // Performances of the merged work become performances of the survivor.
    sqlx::query!(
        "UPDATE performances SET work_id = $2 WHERE work_id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE recordings SET work_id = $2 WHERE work_id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    // Movements follow; this fails (as a cycle) if `into` lies inside `from`.
    sqlx::query!(
        "UPDATE works SET parent_id = $2 WHERE parent_id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO work_credits (work_id, person_id, role, ordinal)
           SELECT $2, person_id, role, ordinal FROM work_credits WHERE work_id = $1
           ON CONFLICT DO NOTHING"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!("DELETE FROM work_credits WHERE work_id = $1", from)
        .execute(&mut *conn)
        .await?;
    // Loves follow, keeping the earliest when someone loved both.
    sqlx::query!(
        r#"WITH moved AS (DELETE FROM loved_works WHERE work_id = $1 RETURNING user_id, loved_at)
           INSERT INTO loved_works (user_id, work_id, loved_at) SELECT user_id, $2, loved_at FROM moved
           ON CONFLICT (user_id, work_id) DO UPDATE SET loved_at = least(loved_works.loved_at, excluded.loved_at)"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    // Identity the survivor lacks is inherited (the merged row releases it first).
    sqlx::query!(
        r#"WITH released AS (
               UPDATE works SET mbid = NULL, catalog_number = NULL, parent_id = NULL, position = NULL
               WHERE id = $1
               RETURNING (SELECT mbid FROM works WHERE id = $1) AS mbid,
                         (SELECT catalog_number FROM works WHERE id = $1) AS catalog_number
           )
           UPDATE works SET mbid = coalesce(works.mbid, released.mbid),
                            catalog_number = coalesce(works.catalog_number, released.catalog_number)
           FROM released WHERE works.id = $2"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    // Tag votes follow; where someone voted on both, the survivor's vote stands.
    sqlx::query!(
        r#"DELETE FROM tag_votes a USING tag_votes b
           WHERE a.work_id = $1 AND b.work_id = $2 AND a.user_id = b.user_id AND a.tag_id = b.tag_id"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE tag_votes SET work_id = $2 WHERE work_id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE works SET merged_into = $2 WHERE merged_into = $1 OR id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn merge_recordings(
    conn: &mut PgConnection,
    from: RecordingId,
    into: RecordingId,
) -> Result<(), ApplyError> {
    let (from, into) = (from.get(), into.get());
    sqlx::query!(
        "UPDATE source_tracks SET recording_id = $2 WHERE recording_id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO recording_credits (recording_id, person_id, role, ordinal)
           SELECT $2, person_id, role, ordinal FROM recording_credits WHERE recording_id = $1
           ON CONFLICT DO NOTHING"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "DELETE FROM recording_credits WHERE recording_id = $1",
        from
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"WITH moved AS (DELETE FROM loved_recordings WHERE recording_id = $1 RETURNING user_id, loved_at)
           INSERT INTO loved_recordings (user_id, recording_id, loved_at) SELECT user_id, $2, loved_at FROM moved
           ON CONFLICT (user_id, recording_id) DO UPDATE
               SET loved_at = least(loved_recordings.loved_at, excluded.loved_at)"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"WITH released AS (
               UPDATE recordings SET mbid = NULL WHERE id = $1
               RETURNING (SELECT mbid FROM recordings WHERE id = $1) AS mbid
           )
           UPDATE recordings SET mbid = coalesce(recordings.mbid, released.mbid)
           FROM released WHERE recordings.id = $2"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    // Tag votes follow; where someone voted on both, the survivor's vote stands.
    sqlx::query!(
        r#"DELETE FROM tag_votes a USING tag_votes b
           WHERE a.recording_id = $1 AND b.recording_id = $2 AND a.user_id = b.user_id AND a.tag_id = b.tag_id"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE tag_votes SET recording_id = $2 WHERE recording_id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE recordings SET merged_into = $2 WHERE merged_into = $1 OR id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn merge_persons(
    conn: &mut PgConnection,
    from: PersonId,
    into: PersonId,
) -> Result<(), ApplyError> {
    let (from, into) = (from.get(), into.get());
    sqlx::query!(
        "UPDATE person_links SET person_id = $2 WHERE person_id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO work_credits (work_id, person_id, role, ordinal)
           SELECT work_id, $2, role, ordinal FROM work_credits WHERE person_id = $1
           ON CONFLICT DO NOTHING"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!("DELETE FROM work_credits WHERE person_id = $1", from)
        .execute(&mut *conn)
        .await?;
    sqlx::query!(
        r#"INSERT INTO recording_credits (recording_id, person_id, role, ordinal)
           SELECT recording_id, $2, role, ordinal FROM recording_credits WHERE person_id = $1
           ON CONFLICT DO NOTHING"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!("DELETE FROM recording_credits WHERE person_id = $1", from)
        .execute(&mut *conn)
        .await?;
    sqlx::query!(
        r#"WITH released AS (
               UPDATE persons SET mbid = NULL WHERE id = $1
               RETURNING (SELECT mbid FROM persons WHERE id = $1) AS mbid
           )
           UPDATE persons SET mbid = coalesce(persons.mbid, released.mbid)
           FROM released WHERE persons.id = $2"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    // Tag votes follow; where someone voted on both, the survivor's vote stands.
    sqlx::query!(
        r#"DELETE FROM tag_votes a USING tag_votes b
           WHERE a.person_id = $1 AND b.person_id = $2 AND a.user_id = b.user_id AND a.tag_id = b.tag_id"#,
        from,
        into,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE tag_votes SET person_id = $2 WHERE person_id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE persons SET merged_into = $2 WHERE merged_into = $1 OR id = $1",
        from,
        into
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Whether an entity exists, and if so whether it was merged away.
enum Liveness {
    Missing,
    Merged,
    Live,
}

async fn liveness(conn: &mut PgConnection, entity: EntityRef) -> Result<Liveness, sqlx::Error> {
    let id = entity.raw_id();
    let merged: Option<Option<i64>> = match entity {
        EntityRef::Person(_) => {
            sqlx::query_scalar!("SELECT merged_into FROM persons WHERE id = $1", id)
                .fetch_optional(&mut *conn)
                .await?
        }
        EntityRef::Work(_) => {
            sqlx::query_scalar!("SELECT merged_into FROM works WHERE id = $1", id)
                .fetch_optional(&mut *conn)
                .await?
        }
        EntityRef::Recording(_) => {
            sqlx::query_scalar!("SELECT merged_into FROM recordings WHERE id = $1", id)
                .fetch_optional(&mut *conn)
                .await?
        }
        EntityRef::Release(_) => {
            sqlx::query_scalar!("SELECT merged_into FROM releases WHERE id = $1", id)
                .fetch_optional(&mut *conn)
                .await?
        }
        EntityRef::SourceTrack(_) => {
            sqlx::query_scalar!(
                r#"SELECT NULL::bigint AS "merged_into" FROM source_tracks WHERE id = $1"#,
                id
            )
            .fetch_optional(&mut *conn)
            .await?
        }
        EntityRef::Performance(_) => {
            sqlx::query_scalar!(
                r#"SELECT NULL::bigint AS "merged_into" FROM performances WHERE id = $1"#,
                id
            )
            .fetch_optional(&mut *conn)
            .await?
        }
    };
    Ok(match merged {
        None => Liveness::Missing,
        Some(Some(_)) => Liveness::Merged,
        Some(None) => Liveness::Live,
    })
}

async fn ensure_live(conn: &mut PgConnection, entity: EntityRef) -> Result<(), ApplyError> {
    match liveness(conn, entity).await? {
        Liveness::Live => Ok(()),
        Liveness::Merged => Err(ApplyError::Merged(entity)),
        Liveness::Missing => Err(ApplyError::NotFound(entity)),
    }
}

/// Interprets "no row changed": the entity is gone, merged, or (if it is
/// live) its state no longer matches the edit.
async fn expect_changed(
    conn: &mut PgConnection,
    rows: u64,
    entity: EntityRef,
) -> Result<(), ApplyError> {
    if rows == 1 {
        return Ok(());
    }
    ensure_live(conn, entity).await?;
    Err(ApplyError::Conflict)
}

fn conflict_unless_one(rows: u64) -> Result<(), ApplyError> {
    if rows == 1 {
        Ok(())
    } else {
        Err(ApplyError::Conflict)
    }
}

/// Whether any of `entities` is locked.
pub async fn any_locked(
    conn: &mut PgConnection,
    entities: &BTreeSet<EntityRef>,
) -> Result<bool, DbError> {
    let ids = |kind: EntityKind| -> Vec<i64> {
        entities
            .iter()
            .filter(|e| e.kind() == kind)
            .map(|e| e.raw_id())
            .collect()
    };
    let locked = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM persons WHERE id = ANY($1) AND locked)
               OR EXISTS (SELECT 1 FROM works WHERE id = ANY($2) AND locked)
               OR EXISTS (SELECT 1 FROM recordings WHERE id = ANY($3) AND locked)
               OR EXISTS (SELECT 1 FROM performances WHERE id = ANY($4) AND locked) AS "locked!""#,
        &ids(EntityKind::Person),
        &ids(EntityKind::Work),
        &ids(EntityKind::Recording),
        &ids(EntityKind::Performance),
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(locked)
}

// ---------------------------------------------------------------------------
// Recording history
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct NewEdit<'a> {
    pub source: EditSource,
    pub actor: Option<UserId>,
    pub edit: &'a CatalogEdit,
    pub reason: Option<&'a EditReason>,
    /// The edit this one reverts, if it is a revert.
    pub reverts: Option<EditId>,
}

#[derive(Debug, Error)]
pub enum RecordError {
    #[error("that edit has already been reverted")]
    AlreadyReverted,
    #[error(transparent)]
    Db(#[from] DbError),
}

/// Appends an applied edit to the history.
pub async fn record(conn: &mut PgConnection, new: &NewEdit<'_>) -> Result<EditId, RecordError> {
    let summary: String = new.edit.to_string().chars().take(500).collect();
    let result = sqlx::query_scalar!(
        r#"INSERT INTO edits (source, actor_id, operation, inverse, summary, reason, reverts)
           VALUES ($1, $2, $3, $4, $5, $6, $7)
           RETURNING id"#,
        DbEditSource::from(new.source) as DbEditSource,
        new.actor.map(UserId::get),
        Json(new.edit) as _,
        new.edit.inverse().map(Json) as _,
        summary,
        new.reason.map(EditReason::as_str),
        new.reverts.map(EditId::get),
    )
    .fetch_one(&mut *conn)
    .await;
    let id = match result {
        Ok(id) => EditId::from_raw(id),
        Err(err) if violated_constraint(&err) == Some("edits_reverts_key") => {
            return Err(RecordError::AlreadyReverted);
        }
        Err(err) => return Err(RecordError::Db(err.into())),
    };

    let (kinds, ids): (Vec<DbEntityKind>, Vec<i64>) = new
        .edit
        .entities()
        .into_iter()
        .map(|e| (DbEntityKind::from(e.kind()), e.raw_id()))
        .unzip();
    sqlx::query!(
        r#"INSERT INTO edit_entities (edit_id, entity_kind, entity_id)
           SELECT $1, * FROM unnest($2::entity_kind[], $3::bigint[])"#,
        id.get(),
        &kinds as &[DbEntityKind],
        &ids,
    )
    .execute(&mut *conn)
    .await
    .map_err(DbError::from)?;
    Ok(id)
}

// ---------------------------------------------------------------------------
// Reading history
// ---------------------------------------------------------------------------

struct EditRow {
    id: i64,
    source: DbEditSource,
    actor_id: Option<i64>,
    username: Option<String>,
    operation: Value,
    revertible: bool,
    reason: Option<String>,
    reverts: Option<i64>,
    reverted_by: Option<i64>,
    created_at: OffsetDateTime,
}

impl TryFrom<EditRow> for EditRecord {
    type Error = DbError;

    fn try_from(r: EditRow) -> Result<Self, DbError> {
        let author = match (EditSource::from(r.source), r.actor_id, r.username) {
            (EditSource::MusicBrainz, _, _) => EditAuthor::MusicBrainz,
            (EditSource::User, Some(id), Some(username)) => EditAuthor::User {
                id: UserId::from_raw(id),
                username: Username::parse(&username).map_err(DbError::corrupt("edit.author"))?,
            },
            (EditSource::User, _, _) => EditAuthor::DeletedUser,
        };
        Ok(Self {
            id: EditId::from_raw(r.id),
            author,
            edit: serde_json::from_value(r.operation)
                .map_err(DbError::corrupt("edit.operation"))?,
            revertible: r.revertible,
            reason: r.reason,
            reverts: r.reverts.map(EditId::from_raw),
            reverted_by: r.reverted_by.map(EditId::from_raw),
            created_at: r.created_at,
        })
    }
}

/// The most recent edits across the catalog.
pub async fn recent(executor: impl PgExecutor<'_>, limit: i64) -> Result<Vec<EditRecord>, DbError> {
    sqlx::query_as!(
        EditRow,
        r#"SELECT e.id, e.source AS "source: DbEditSource", e.actor_id, u.username::text AS username,
                  e.operation, e.inverse IS NOT NULL AS "revertible!", e.reason, e.reverts,
                  (SELECT r.id FROM edits r WHERE r.reverts = e.id) AS reverted_by,
                  e.created_at
           FROM edits e LEFT JOIN users u ON u.id = e.actor_id
           ORDER BY e.id DESC LIMIT $1"#,
        limit,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(EditRecord::try_from)
    .collect()
}

/// The edits that touched `entity`, newest first.
pub async fn for_entity(
    executor: impl PgExecutor<'_>,
    entity: EntityRef,
    limit: i64,
) -> Result<Vec<EditRecord>, DbError> {
    sqlx::query_as!(
        EditRow,
        r#"SELECT e.id, e.source AS "source: DbEditSource", e.actor_id, u.username::text AS username,
                  e.operation, e.inverse IS NOT NULL AS "revertible!", e.reason, e.reverts,
                  (SELECT r.id FROM edits r WHERE r.reverts = e.id) AS reverted_by,
                  e.created_at
           FROM edit_entities ee
           JOIN edits e ON e.id = ee.edit_id
           LEFT JOIN users u ON u.id = e.actor_id
           WHERE ee.entity_kind = $1 AND ee.entity_id = $2
           ORDER BY e.id DESC LIMIT $3"#,
        DbEntityKind::from(entity.kind()) as DbEntityKind,
        entity.raw_id(),
        limit,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(EditRecord::try_from)
    .collect()
}

/// What reverting an edit needs to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevertTarget {
    /// The edit that undoes it, if it can be undone.
    pub inverse: Option<CatalogEdit>,
    pub already_reverted: bool,
}

pub async fn revert_target(
    executor: impl PgExecutor<'_>,
    id: EditId,
) -> Result<Option<RevertTarget>, DbError> {
    let Some(row) = sqlx::query!(
        r#"SELECT inverse, EXISTS (SELECT 1 FROM edits r WHERE r.reverts = e.id) AS "already_reverted!"
           FROM edits e WHERE e.id = $1"#,
        id.get()
    )
    .fetch_optional(executor)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(RevertTarget {
        inverse: row
            .inverse
            .map(serde_json::from_value)
            .transpose()
            .map_err(DbError::corrupt("edit.inverse"))?,
        already_reverted: row.already_reverted,
    }))
}

/// How many edits `actor` made since `since` (for edit quotas).
pub async fn count_by_actor_since(
    executor: impl PgExecutor<'_>,
    actor: UserId,
    since: OffsetDateTime,
) -> Result<u32, DbError> {
    let count = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM edits WHERE actor_id = $1 AND created_at >= $2"#,
        actor.get(),
        since,
    )
    .fetch_one(executor)
    .await?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}
