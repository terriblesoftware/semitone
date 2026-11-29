//! Tags and votes on works, people and recordings.

use semitone_domain::{
    UserId,
    tag::{AppliedTag, TagKind, TagName, Tagged, Vote},
};
use sqlx::{PgConnection, PgExecutor};
use time::OffsetDateTime;

use crate::{DbError, enums::DbTagKind, error::violated_constraint};

/// Whether `target` exists and has not been merged away.
async fn target_exists(executor: impl PgExecutor<'_>, target: Tagged) -> Result<bool, DbError> {
    let (work, person, recording) = target.columns();
    Ok(sqlx::query_scalar!(
        r#"SELECT CASE
               WHEN $1::bigint IS NOT NULL THEN EXISTS (SELECT 1 FROM works WHERE id = $1 AND merged_into IS NULL)
               WHEN $2::bigint IS NOT NULL THEN EXISTS (SELECT 1 FROM persons WHERE id = $2 AND merged_into IS NULL)
               ELSE EXISTS (SELECT 1 FROM recordings WHERE id = $3 AND merged_into IS NULL)
           END AS "exists!""#,
        work,
        person,
        recording,
    )
    .fetch_one(executor)
    .await?)
}

/// Records `user`'s `vote` for tag `name` on `target`, creating the tag
/// (as `kind`) if it is new; an existing tag keeps its kind. Returns
/// `false` if the target does not exist (or was merged).
pub async fn vote(
    conn: &mut PgConnection,
    user: UserId,
    target: Tagged,
    name: &TagName,
    kind: TagKind,
    vote: Vote,
    at: OffsetDateTime,
) -> Result<bool, DbError> {
    if !target_exists(&mut *conn, target).await? {
        return Ok(false);
    }
    let tag = sqlx::query_scalar!(
        r#"INSERT INTO tags (name, kind, created_at) VALUES ($1, $2, $3)
           ON CONFLICT ON CONSTRAINT tags_name_key DO UPDATE SET name = excluded.name
           RETURNING id"#,
        name.as_str() as &str,
        DbTagKind::from(kind) as DbTagKind,
        at,
    )
    .fetch_one(&mut *conn)
    .await?;
    let (work, person, recording) = target.columns();
    sqlx::query!(
        r#"DELETE FROM tag_votes
           WHERE tag_id = $1 AND user_id = $2
             AND (work_id = $3 OR person_id = $4 OR recording_id = $5)"#,
        tag,
        user.get(),
        work,
        person,
        recording,
    )
    .execute(&mut *conn)
    .await?;
    let inserted = sqlx::query!(
        r#"INSERT INTO tag_votes (tag_id, user_id, work_id, person_id, recording_id, vote, voted_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7)"#,
        tag,
        user.get(),
        work,
        person,
        recording,
        vote.weight(),
        at,
    )
    .execute(&mut *conn)
    .await;
    match inserted {
        Ok(_) => Ok(true),
        // A simultaneous identical vote won the race: the outcome stands.
        Err(err)
            if violated_constraint(&err)
                .is_some_and(|c| c.starts_with("tag_votes_") && c.ends_with("_key")) =>
        {
            Ok(true)
        }
        Err(err) => Err(err.into()),
    }
}

/// Withdraws `user`'s vote for tag `name` on `target`.
pub async fn withdraw(
    executor: impl PgExecutor<'_>,
    user: UserId,
    target: Tagged,
    name: &TagName,
) -> Result<(), DbError> {
    let (work, person, recording) = target.columns();
    sqlx::query!(
        r#"DELETE FROM tag_votes v USING tags t
           WHERE t.id = v.tag_id AND t.name = $1 AND v.user_id = $2
             AND (v.work_id = $3 OR v.person_id = $4 OR v.recording_id = $5)"#,
        name.as_str() as &str,
        user.get(),
        work,
        person,
        recording,
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// The tags on `target` that apply (positive score among active accounts)
/// or that `viewer` voted on, best first.
pub async fn on(
    executor: impl PgExecutor<'_>,
    target: Tagged,
    viewer: Option<UserId>,
) -> Result<Vec<AppliedTag>, DbError> {
    let (work, person, recording) = target.columns();
    sqlx::query!(
        r#"
        SELECT t.name::text AS "name!", t.kind AS "kind!: DbTagKind",
               coalesce(sum(v.vote) FILTER (WHERE u.disabled_at IS NULL), 0)::bigint AS "score!",
               max(v.vote) FILTER (WHERE v.user_id = $4) AS mine
        FROM tag_votes v
        JOIN tags t ON t.id = v.tag_id
        JOIN users u ON u.id = v.user_id
        WHERE v.work_id = $1 OR v.person_id = $2 OR v.recording_id = $3
        GROUP BY t.id
        HAVING coalesce(sum(v.vote) FILTER (WHERE u.disabled_at IS NULL), 0) > 0 OR bool_or(v.user_id = $4)
        ORDER BY 3 DESC, t.name
        "#,
        work,
        person,
        recording,
        viewer.map(UserId::get),
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|row| {
        Ok(AppliedTag {
            name: TagName::parse(&row.name).map_err(DbError::corrupt("tag.name"))?,
            kind: row.kind.into(),
            score: row.score,
            mine: row.mine.and_then(Vote::from_weight),
        })
    })
    .collect()
}
