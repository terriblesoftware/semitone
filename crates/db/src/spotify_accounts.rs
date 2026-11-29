//! Linked Spotify accounts and their polling schedule.

use semitone_domain::{
    UserId,
    catalog::ExternalId,
    connection::{ConnectionStatus, SealedSecret},
};
use sqlx::PgExecutor;
use thiserror::Error;
use time::OffsetDateTime;

use crate::{DbError, enums::DbConnectionStatus, error::violated_constraint};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyAccount {
    pub user_id: UserId,
    pub spotify_user_id: ExternalId,
    pub display_name: Option<String>,
    pub access_token: SealedSecret,
    pub refresh_token: SealedSecret,
    pub access_expires_at: OffsetDateTime,
    pub status: ConnectionStatus,
    pub last_error: Option<String>,
    pub connected_at: OffsetDateTime,
    /// The newest recently-played entry already processed by gap filling.
    pub recent_cursor: Option<OffsetDateTime>,
    pub gap_filled_at: Option<OffsetDateTime>,
}

struct AccountRecord {
    user_id: i64,
    spotify_user_id: String,
    display_name: Option<String>,
    access_token: Vec<u8>,
    refresh_token: Vec<u8>,
    access_expires_at: OffsetDateTime,
    status: DbConnectionStatus,
    last_error: Option<String>,
    connected_at: OffsetDateTime,
    recent_cursor: Option<OffsetDateTime>,
    gap_filled_at: Option<OffsetDateTime>,
}

impl TryFrom<AccountRecord> for SpotifyAccount {
    type Error = DbError;

    fn try_from(r: AccountRecord) -> Result<Self, DbError> {
        Ok(Self {
            user_id: UserId::from_raw(r.user_id),
            spotify_user_id: ExternalId::parse(&r.spotify_user_id)
                .map_err(DbError::corrupt("spotify_account.spotify_user_id"))?,
            display_name: r.display_name,
            access_token: SealedSecret::from_bytes(r.access_token),
            refresh_token: SealedSecret::from_bytes(r.refresh_token),
            access_expires_at: r.access_expires_at,
            status: r.status.into(),
            last_error: r.last_error,
            connected_at: r.connected_at,
            recent_cursor: r.recent_cursor,
            gap_filled_at: r.gap_filled_at,
        })
    }
}

#[derive(Debug)]
pub struct LinkAccount<'a> {
    pub user_id: UserId,
    pub spotify_user_id: &'a ExternalId,
    pub display_name: Option<&'a str>,
    pub access_token: &'a SealedSecret,
    pub refresh_token: &'a SealedSecret,
    pub access_expires_at: OffsetDateTime,
}

#[derive(Debug, Error)]
pub enum LinkError {
    #[error("this Spotify account is already linked to another user")]
    LinkedElsewhere,
    #[error(transparent)]
    Db(#[from] DbError),
}

/// Links (or re-links) a Spotify account to a user, reactivating polling.
pub async fn link(
    executor: impl PgExecutor<'_>,
    link: &LinkAccount<'_>,
) -> Result<SpotifyAccount, LinkError> {
    let result = sqlx::query_as!(
        AccountRecord,
        r#"
        INSERT INTO spotify_accounts
            (user_id, spotify_user_id, display_name, access_token, refresh_token, access_expires_at)
        VALUES ($1, $2, $3, $4, $5, $6)
        ON CONFLICT (user_id) DO UPDATE SET
            spotify_user_id = EXCLUDED.spotify_user_id,
            display_name = EXCLUDED.display_name,
            access_token = EXCLUDED.access_token,
            refresh_token = EXCLUDED.refresh_token,
            access_expires_at = EXCLUDED.access_expires_at,
            status = 'active',
            last_error = NULL,
            next_poll_at = now(),
            connected_at = now()
        RETURNING user_id, spotify_user_id, display_name, access_token, refresh_token,
                  access_expires_at, status AS "status: DbConnectionStatus", last_error, connected_at,
                  recent_cursor, gap_filled_at
        "#,
        link.user_id.get(),
        link.spotify_user_id.as_str(),
        link.display_name,
        link.access_token.as_bytes(),
        link.refresh_token.as_bytes(),
        link.access_expires_at,
    )
    .fetch_one(executor)
    .await;

    match result {
        Ok(record) => Ok(record.try_into()?),
        Err(err) if violated_constraint(&err) == Some("spotify_accounts_spotify_user_key") => {
            Err(LinkError::LinkedElsewhere)
        }
        Err(err) => Err(LinkError::Db(err.into())),
    }
}

pub async fn find(
    executor: impl PgExecutor<'_>,
    user: UserId,
) -> Result<Option<SpotifyAccount>, DbError> {
    sqlx::query_as!(
        AccountRecord,
        r#"
        SELECT user_id, spotify_user_id, display_name, access_token, refresh_token,
               access_expires_at, status AS "status: DbConnectionStatus", last_error, connected_at,
                  recent_cursor, gap_filled_at
        FROM spotify_accounts WHERE user_id = $1
        "#,
        user.get(),
    )
    .fetch_optional(executor)
    .await?
    .map(SpotifyAccount::try_from)
    .transpose()
}

/// Returns whether an account was unlinked.
pub async fn unlink(executor: impl PgExecutor<'_>, user: UserId) -> Result<bool, DbError> {
    let result = sqlx::query!(
        "DELETE FROM spotify_accounts WHERE user_id = $1",
        user.get()
    )
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Claims up to `limit` active accounts due for polling at `now`, leasing
/// them until `lease_until` so no other poller picks them up meanwhile.
/// A crashed poller's lease simply expires and the account becomes due again.
pub async fn claim_due(
    executor: impl PgExecutor<'_>,
    now: OffsetDateTime,
    lease_until: OffsetDateTime,
    limit: i64,
) -> Result<Vec<SpotifyAccount>, DbError> {
    sqlx::query_as!(
        AccountRecord,
        r#"
        UPDATE spotify_accounts SET next_poll_at = $2
        WHERE user_id IN (
            SELECT user_id FROM spotify_accounts
            WHERE status = 'active' AND next_poll_at <= $1
            ORDER BY next_poll_at
            LIMIT $3
            FOR UPDATE SKIP LOCKED
        )
        RETURNING user_id, spotify_user_id, display_name, access_token, refresh_token,
                  access_expires_at, status AS "status: DbConnectionStatus", last_error, connected_at,
                  recent_cursor, gap_filled_at
        "#,
        now,
        lease_until,
        limit,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(SpotifyAccount::try_from)
    .collect()
}

pub async fn store_tokens(
    executor: impl PgExecutor<'_>,
    user: UserId,
    access_token: &SealedSecret,
    refresh_token: &SealedSecret,
    access_expires_at: OffsetDateTime,
) -> Result<(), DbError> {
    sqlx::query!(
        r#"
        UPDATE spotify_accounts
        SET access_token = $2, refresh_token = $3, access_expires_at = $4
        WHERE user_id = $1
        "#,
        user.get(),
        access_token.as_bytes(),
        refresh_token.as_bytes(),
        access_expires_at,
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// Sets when the account is next polled, recording the outcome of this poll.
pub async fn reschedule(
    executor: impl PgExecutor<'_>,
    user: UserId,
    next_poll_at: OffsetDateTime,
    last_error: Option<&str>,
) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE spotify_accounts SET next_poll_at = $2, last_error = $3 WHERE user_id = $1",
        user.get(),
        next_poll_at,
        last_error,
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// Stops polling an account whose credentials Spotify no longer accepts.
pub async fn mark_revoked(
    executor: impl PgExecutor<'_>,
    user: UserId,
    reason: &str,
) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE spotify_accounts SET status = 'revoked', last_error = $2 WHERE user_id = $1",
        user.get(),
        reason,
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// Records that gap filling ran at `at`, having read up to `cursor`.
pub async fn store_gap_fill(
    executor: impl PgExecutor<'_>,
    user: UserId,
    cursor: Option<OffsetDateTime>,
    at: OffsetDateTime,
) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE spotify_accounts SET recent_cursor = coalesce($2, recent_cursor), gap_filled_at = $3 WHERE user_id = $1",
        user.get(),
        cursor,
        at,
    )
    .execute(executor)
    .await?;
    Ok(())
}
