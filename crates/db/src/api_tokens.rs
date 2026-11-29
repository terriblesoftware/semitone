//! Personal API tokens (stored as hashes only).

use semitone_domain::{ApiTokenId, UserId, api_token::ApiTokenHash};
use sqlx::PgExecutor;
use time::OffsetDateTime;

use crate::DbError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiTokenSummary {
    pub id: ApiTokenId,
    pub name: String,
    pub created_at: OffsetDateTime,
    pub last_used_at: Option<OffsetDateTime>,
}

pub async fn create(
    executor: impl PgExecutor<'_>,
    user: UserId,
    name: &str,
    hash: &ApiTokenHash,
) -> Result<ApiTokenId, DbError> {
    let id = sqlx::query_scalar!(
        "INSERT INTO api_tokens (user_id, name, token_hash) VALUES ($1, $2, $3) RETURNING id",
        user.get(),
        name,
        hash.as_bytes().as_slice(),
    )
    .fetch_one(executor)
    .await?;
    Ok(ApiTokenId::from_raw(id))
}

/// The owner of the token with `hash`, recording that it was used.
pub async fn use_token(
    executor: impl PgExecutor<'_>,
    hash: &ApiTokenHash,
) -> Result<Option<UserId>, DbError> {
    let user = sqlx::query_scalar!(
        "UPDATE api_tokens SET last_used_at = now() WHERE token_hash = $1 RETURNING user_id",
        hash.as_bytes().as_slice(),
    )
    .fetch_optional(executor)
    .await?;
    Ok(user.map(UserId::from_raw))
}

pub async fn for_user(
    executor: impl PgExecutor<'_>,
    user: UserId,
) -> Result<Vec<ApiTokenSummary>, DbError> {
    Ok(sqlx::query!(
        r#"SELECT id, name::text AS "name!", created_at, last_used_at
           FROM api_tokens WHERE user_id = $1 ORDER BY created_at DESC"#,
        user.get()
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|r| ApiTokenSummary {
        id: ApiTokenId::from_raw(r.id),
        name: r.name,
        created_at: r.created_at,
        last_used_at: r.last_used_at,
    })
    .collect())
}

/// Deletes one of `user`'s tokens. Returns whether it existed.
pub async fn revoke(
    executor: impl PgExecutor<'_>,
    user: UserId,
    id: ApiTokenId,
) -> Result<bool, DbError> {
    let result = sqlx::query!(
        "DELETE FROM api_tokens WHERE id = $1 AND user_id = $2",
        id.get(),
        user.get()
    )
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}
