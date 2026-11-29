//! Bookmarked people: a private shortcut list, never a stream.

use semitone_domain::{UserId, account::User};
use sqlx::PgExecutor;
use time::OffsetDateTime;

use crate::{
    DbError,
    enums::{DbProfileVisibility, DbRole},
    error::violated_constraint,
    users::UserRecord,
};

/// Bookmarking oneself is meaningless, and refused.
#[derive(Debug, thiserror::Error)]
pub enum BookmarkError {
    #[error("you cannot bookmark yourself")]
    OwnProfile,
    #[error(transparent)]
    Db(#[from] DbError),
}

pub async fn add(
    executor: impl PgExecutor<'_>,
    user: UserId,
    target: UserId,
    at: OffsetDateTime,
) -> Result<(), BookmarkError> {
    sqlx::query!(
        "INSERT INTO bookmarks (user_id, target_id, created_at) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        user.get(),
        target.get(),
        at,
    )
    .execute(executor)
    .await
    .map_err(|err| match violated_constraint(&err) {
        Some("bookmarks_not_self") => BookmarkError::OwnProfile,
        _ => BookmarkError::Db(err.into()),
    })?;
    Ok(())
}

pub async fn remove(
    executor: impl PgExecutor<'_>,
    user: UserId,
    target: UserId,
) -> Result<(), DbError> {
    sqlx::query!(
        "DELETE FROM bookmarks WHERE user_id = $1 AND target_id = $2",
        user.get(),
        target.get()
    )
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn exists(
    executor: impl PgExecutor<'_>,
    user: UserId,
    target: UserId,
) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM bookmarks WHERE user_id = $1 AND target_id = $2) AS "exists!""#,
        user.get(),
        target.get(),
    )
    .fetch_one(executor)
    .await?)
}

/// The people `user` bookmarked, by name. Visibility is the caller's to
/// apply (it depends on the viewer, not on the bookmark).
pub async fn of(executor: impl PgExecutor<'_>, user: UserId) -> Result<Vec<User>, DbError> {
    sqlx::query_as!(
        UserRecord,
        r#"
        SELECT u.id, u.username, u.email, u.display_name, u.role AS "role: DbRole",
               u.disabled_at, u.created_at, u.time_zone,
               u.profile_visibility AS "profile_visibility: DbProfileVisibility"
        FROM bookmarks b JOIN users u ON u.id = b.target_id
        WHERE b.user_id = $1
        ORDER BY lower(coalesce(u.display_name, u.username)), u.id
        "#,
        user.get(),
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(User::try_from)
    .collect()
}
