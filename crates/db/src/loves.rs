//! Loved recordings and works.

use semitone_domain::{
    UserId,
    love::{LoveTarget, Loved},
};
use sqlx::PgExecutor;
use time::OffsetDateTime;

use crate::{DbError, stats::Limit};

/// Loves `target` (idempotently). Returns `false` if there is no such
/// current (unmerged) entry.
pub async fn love(
    executor: impl PgExecutor<'_>,
    user: UserId,
    target: LoveTarget,
    at: OffsetDateTime,
) -> Result<bool, DbError> {
    // One statement reports both "exists" and "loved" whether or not the
    // love was already there.
    let exists =
        match target {
            LoveTarget::Recording(id) => sqlx::query_scalar!(
                r#"WITH target AS (SELECT id FROM recordings WHERE id = $2 AND merged_into IS NULL),
                    loved AS (
                        INSERT INTO loved_recordings (user_id, recording_id, loved_at)
                        SELECT $1, id, $3 FROM target
                        ON CONFLICT DO NOTHING
                    )
               SELECT EXISTS (SELECT 1 FROM target) AS "exists!""#,
                user.get(),
                id.get(),
                at,
            )
            .fetch_one(executor)
            .await?,
            LoveTarget::Work(id) => {
                sqlx::query_scalar!(
                    r#"WITH target AS (SELECT id FROM works WHERE id = $2 AND merged_into IS NULL),
                    loved AS (
                        INSERT INTO loved_works (user_id, work_id, loved_at)
                        SELECT $1, id, $3 FROM target
                        ON CONFLICT DO NOTHING
                    )
               SELECT EXISTS (SELECT 1 FROM target) AS "exists!""#,
                    user.get(),
                    id.get(),
                    at,
                )
                .fetch_one(executor)
                .await?
            }
        };
    Ok(exists)
}

pub async fn unlove(
    executor: impl PgExecutor<'_>,
    user: UserId,
    target: LoveTarget,
) -> Result<(), DbError> {
    match target {
        LoveTarget::Recording(id) => {
            sqlx::query!(
                "DELETE FROM loved_recordings WHERE user_id = $1 AND recording_id = $2",
                user.get(),
                id.get()
            )
            .execute(executor)
            .await?;
        }
        LoveTarget::Work(id) => {
            sqlx::query!(
                "DELETE FROM loved_works WHERE user_id = $1 AND work_id = $2",
                user.get(),
                id.get()
            )
            .execute(executor)
            .await?;
        }
    }
    Ok(())
}

pub async fn is_loved(
    executor: impl PgExecutor<'_>,
    user: UserId,
    target: LoveTarget,
) -> Result<bool, DbError> {
    let loved = match target {
        LoveTarget::Recording(id) => sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM loved_recordings WHERE user_id = $1 AND recording_id = $2) AS "loved!""#,
            user.get(),
            id.get(),
        )
        .fetch_one(executor)
        .await?,
        LoveTarget::Work(id) => sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM loved_works WHERE user_id = $1 AND work_id = $2) AS "loved!""#,
            user.get(),
            id.get(),
        )
        .fetch_one(executor)
        .await?,
    };
    Ok(loved)
}

/// `user`'s loves, most recent first.
pub async fn loved_by(
    executor: impl PgExecutor<'_>,
    user: UserId,
    limit: Limit,
) -> Result<Vec<Loved>, DbError> {
    sqlx::query!(
        r#"
        SELECT 'recording' AS "kind!", r.id AS "id!", r.title::text AS "title!", l.loved_at AS "loved_at!",
               array(SELECT p.name::text FROM recording_headliners h JOIN persons p ON p.id = h.person_id
                     WHERE h.recording_id = r.id ORDER BY h.ordinal, p.id) AS "artists!"
        FROM loved_recordings l JOIN recordings r ON r.id = l.recording_id
        WHERE l.user_id = $1
        UNION ALL
        SELECT 'work', w.id, w.title::text, l.loved_at,
               array(SELECT p.name::text FROM work_credits c JOIN persons p ON p.id = c.person_id
                     WHERE c.work_id = w.id AND c.role = 'composer' ORDER BY c.ordinal, p.id)
        FROM loved_works l JOIN works w ON w.id = l.work_id
        WHERE l.user_id = $1
        ORDER BY 4 DESC, 1, 2
        LIMIT $2
        "#,
        user.get(),
        limit.get(),
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|row| {
        let target = LoveTarget::parse(&row.kind, row.id)
            .ok_or_else(|| DbError::Corrupt { entity: "love", reason: format!("unknown kind {:?}", row.kind) })?;
        Ok(Loved { target, title: row.title, artists: row.artists, loved_at: row.loved_at })
    })
    .collect()
}

/// Which of `recordings` `user` loves.
pub async fn loved_among(
    executor: impl PgExecutor<'_>,
    user: UserId,
    recordings: &[semitone_domain::RecordingId],
) -> Result<std::collections::HashSet<semitone_domain::RecordingId>, DbError> {
    let ids: Vec<i64> = recordings.iter().map(|r| r.get()).collect();
    Ok(sqlx::query_scalar!(
        "SELECT recording_id FROM loved_recordings WHERE user_id = $1 AND recording_id = ANY($2)",
        user.get(),
        &ids,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(semitone_domain::RecordingId::from_raw)
    .collect())
}
