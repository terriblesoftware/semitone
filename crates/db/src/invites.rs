//! The `invites` table.

use semitone_domain::{
    UserId,
    invite::{Invite, InviteCode, Redemption},
};
use sqlx::PgExecutor;
use time::OffsetDateTime;

use crate::DbError;

struct InviteRecord {
    code: String,
    created_by: i64,
    created_at: OffsetDateTime,
    expires_at: Option<OffsetDateTime>,
    used_by: Option<i64>,
    used_at: Option<OffsetDateTime>,
}

impl TryFrom<InviteRecord> for Invite {
    type Error = DbError;

    fn try_from(r: InviteRecord) -> Result<Self, DbError> {
        let redemption = match (r.used_by, r.used_at) {
            (Some(by), Some(at)) => Some(Redemption {
                by: UserId::from_raw(by),
                at,
            }),
            (None, None) => None,
            // Excluded by `invites_redemption_complete`.
            _ => {
                return Err(DbError::Corrupt {
                    entity: "invite.redemption",
                    reason: "used_by and used_at must both be set or both be null".into(),
                });
            }
        };
        Ok(Self {
            code: InviteCode::parse(&r.code).map_err(DbError::corrupt("invite.code"))?,
            created_by: UserId::from_raw(r.created_by),
            created_at: r.created_at,
            expires_at: r.expires_at,
            redemption,
        })
    }
}

pub async fn insert(executor: impl PgExecutor<'_>, invite: &Invite) -> Result<(), DbError> {
    let (used_by, used_at) = invite
        .redemption
        .map_or((None, None), |r| (Some(r.by.get()), Some(r.at)));
    sqlx::query!(
        r#"
        INSERT INTO invites (code, created_by, created_at, expires_at, used_by, used_at)
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        invite.code.as_str(),
        invite.created_by.get(),
        invite.created_at,
        invite.expires_at,
        used_by,
        used_at,
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// All invites, newest first.
pub async fn list(executor: impl PgExecutor<'_>) -> Result<Vec<Invite>, DbError> {
    sqlx::query_as!(
        InviteRecord,
        r#"
        SELECT code, created_by, created_at, expires_at, used_by, used_at
        FROM invites ORDER BY created_at DESC
        "#,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(Invite::try_from)
    .collect()
}

/// Atomically redeems `code` for `by` if it is still available at `at`.
/// Returns whether it was redeemed; `false` means unknown, used or expired.
pub async fn redeem(
    executor: impl PgExecutor<'_>,
    code: &InviteCode,
    by: UserId,
    at: OffsetDateTime,
) -> Result<bool, DbError> {
    let result = sqlx::query!(
        r#"
        UPDATE invites SET used_by = $2, used_at = $3
        WHERE code = $1
          AND used_by IS NULL
          AND (expires_at IS NULL OR expires_at > $3)
        "#,
        code.as_str(),
        by.get(),
        at,
    )
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Deletes `code` unless it has been redeemed (redeemed invites are history).
/// Returns whether an invite was deleted.
pub async fn delete_unredeemed(
    executor: impl PgExecutor<'_>,
    code: &InviteCode,
) -> Result<bool, DbError> {
    let result = sqlx::query!(
        "DELETE FROM invites WHERE code = $1 AND used_by IS NULL",
        code.as_str(),
    )
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}
