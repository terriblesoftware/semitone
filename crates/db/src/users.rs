//! The `users` table.

use semitone_domain::{
    UserId,
    account::{AccountStatus, DisplayName, EmailAddress, ProfileVisibility, Role, User, Username},
    credentials::PasswordHash,
    registration::Community,
    time_zone::TimeZoneName,
};
use sqlx::PgExecutor;
use thiserror::Error;
use time::OffsetDateTime;

use crate::{
    DbError,
    enums::{DbProfileVisibility, DbRole},
    error::violated_constraint,
};

/// A user row exactly as stored. Never leaves this crate.
pub(crate) struct UserRecord {
    pub(crate) id: i64,
    pub(crate) username: String,
    pub(crate) email: Option<String>,
    pub(crate) display_name: Option<String>,
    pub(crate) role: DbRole,
    pub(crate) disabled_at: Option<OffsetDateTime>,
    pub(crate) created_at: OffsetDateTime,
    pub(crate) time_zone: String,
    pub(crate) profile_visibility: DbProfileVisibility,
}

impl TryFrom<UserRecord> for User {
    type Error = DbError;

    fn try_from(r: UserRecord) -> Result<Self, DbError> {
        Ok(Self {
            id: UserId::from_raw(r.id),
            username: Username::parse(&r.username).map_err(DbError::corrupt("user.username"))?,
            email: r
                .email
                .as_deref()
                .map(EmailAddress::parse)
                .transpose()
                .map_err(DbError::corrupt("user.email"))?,
            display_name: r
                .display_name
                .as_deref()
                .map(DisplayName::parse)
                .transpose()
                .map_err(DbError::corrupt("user.display_name"))?,
            role: r.role.into(),
            status: r
                .disabled_at
                .map_or(AccountStatus::Active, |since| AccountStatus::Disabled {
                    since,
                }),
            created_at: r.created_at,
            time_zone: TimeZoneName::parse(&r.time_zone)
                .map_err(DbError::corrupt("user.time_zone"))?,
            visibility: r.profile_visibility.into(),
        })
    }
}

fn decode_hash(phc: String) -> Result<PasswordHash, DbError> {
    PasswordHash::parse(phc).map_err(DbError::corrupt("user.password_hash"))
}

/// Everything needed to create an account.
#[derive(Debug)]
pub struct NewUser<'a> {
    pub username: &'a Username,
    pub email: Option<&'a EmailAddress>,
    pub password_hash: &'a PasswordHash,
    pub role: Role,
}

#[derive(Debug, Error)]
pub enum InsertUserError {
    #[error("username is already taken")]
    UsernameTaken,
    #[error("email address is already in use")]
    EmailTaken,
    #[error(transparent)]
    Db(#[from] DbError),
}

pub async fn insert(
    executor: impl PgExecutor<'_>,
    new: &NewUser<'_>,
) -> Result<User, InsertUserError> {
    let result = sqlx::query_as!(
        UserRecord,
        r#"
        INSERT INTO users (username, email, password_hash, role)
        VALUES ($1, $2, $3, $4)
        RETURNING id, username, email, display_name, role AS "role: DbRole",
                  disabled_at, created_at, time_zone, profile_visibility AS "profile_visibility: DbProfileVisibility"
        "#,
        new.username.as_str(),
        new.email.map(EmailAddress::as_str),
        new.password_hash.as_phc(),
        DbRole::from(new.role) as DbRole,
    )
    .fetch_one(executor)
    .await;

    match result {
        Ok(record) => Ok(record.try_into()?),
        Err(err) => Err(match violated_constraint(&err) {
            Some("users_username_key") => InsertUserError::UsernameTaken,
            Some("users_email_key") => InsertUserError::EmailTaken,
            _ => InsertUserError::Db(err.into()),
        }),
    }
}

pub async fn find(executor: impl PgExecutor<'_>, id: UserId) -> Result<Option<User>, DbError> {
    sqlx::query_as!(
        UserRecord,
        r#"
        SELECT id, username, email, display_name, role AS "role: DbRole",
               disabled_at, created_at, time_zone, profile_visibility AS "profile_visibility: DbProfileVisibility"
        FROM users WHERE id = $1
        "#,
        id.get(),
    )
    .fetch_optional(executor)
    .await?
    .map(User::try_from)
    .transpose()
}

/// Finds a user by username, case-insensitively.
pub async fn find_by_username(
    executor: impl PgExecutor<'_>,
    username: &Username,
) -> Result<Option<User>, DbError> {
    sqlx::query_as!(
        UserRecord,
        r#"
        SELECT id, username, email, display_name, role AS "role: DbRole",
               disabled_at, created_at, time_zone, profile_visibility AS "profile_visibility: DbProfileVisibility"
        FROM users WHERE lower(username) = $1
        "#,
        username.canonical(),
    )
    .fetch_optional(executor)
    .await?
    .map(User::try_from)
    .transpose()
}

/// Finds a user together with their password hash, for signing in.
pub async fn find_credentials(
    executor: impl PgExecutor<'_>,
    username: &Username,
) -> Result<Option<(User, PasswordHash)>, DbError> {
    let Some(row) = sqlx::query!(
        r#"
        SELECT id, username, email, display_name, role AS "role: DbRole",
               disabled_at, created_at, time_zone, profile_visibility AS "profile_visibility: DbProfileVisibility", password_hash
        FROM users WHERE lower(username) = $1
        "#,
        username.canonical(),
    )
    .fetch_optional(executor)
    .await?
    else {
        return Ok(None);
    };

    let user = User::try_from(UserRecord {
        id: row.id,
        username: row.username,
        email: row.email,
        display_name: row.display_name,
        role: row.role,
        disabled_at: row.disabled_at,
        created_at: row.created_at,
        time_zone: row.time_zone,
        profile_visibility: row.profile_visibility,
    })?;
    Ok(Some((user, decode_hash(row.password_hash)?)))
}

pub async fn password_hash(
    executor: impl PgExecutor<'_>,
    id: UserId,
) -> Result<Option<PasswordHash>, DbError> {
    sqlx::query_scalar!("SELECT password_hash FROM users WHERE id = $1", id.get())
        .fetch_optional(executor)
        .await?
        .map(decode_hash)
        .transpose()
}

/// All users, oldest first.
pub async fn list(executor: impl PgExecutor<'_>) -> Result<Vec<User>, DbError> {
    sqlx::query_as!(
        UserRecord,
        r#"
        SELECT id, username, email, display_name, role AS "role: DbRole",
               disabled_at, created_at, time_zone, profile_visibility AS "profile_visibility: DbProfileVisibility"
        FROM users ORDER BY created_at, id
        "#,
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(User::try_from)
    .collect()
}

pub async fn community(executor: impl PgExecutor<'_>) -> Result<Community, DbError> {
    let any = sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM users) AS "any!""#)
        .fetch_one(executor)
        .await?;
    Ok(if any {
        Community::Established
    } else {
        Community::Empty
    })
}

/// The number of active admins. Hold [`crate::Lock::AdminRoster`] when the
/// answer guards a change to the roster.
pub async fn count_active_admins(executor: impl PgExecutor<'_>) -> Result<u64, DbError> {
    let count = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM users WHERE role = 'admin' AND disabled_at IS NULL"#
    )
    .fetch_one(executor)
    .await?;
    // `count(*)` is never negative.
    Ok(count.unsigned_abs())
}

pub async fn update_role(
    executor: impl PgExecutor<'_>,
    id: UserId,
    role: Role,
) -> Result<Option<User>, DbError> {
    sqlx::query_as!(
        UserRecord,
        r#"
        UPDATE users SET role = $2 WHERE id = $1
        RETURNING id, username, email, display_name, role AS "role: DbRole",
                  disabled_at, created_at, time_zone, profile_visibility AS "profile_visibility: DbProfileVisibility"
        "#,
        id.get(),
        DbRole::from(role) as DbRole,
    )
    .fetch_optional(executor)
    .await?
    .map(User::try_from)
    .transpose()
}

pub async fn update_status(
    executor: impl PgExecutor<'_>,
    id: UserId,
    status: AccountStatus,
) -> Result<Option<User>, DbError> {
    let disabled_at = match status {
        AccountStatus::Active => None,
        AccountStatus::Disabled { since } => Some(since),
    };
    sqlx::query_as!(
        UserRecord,
        r#"
        UPDATE users SET disabled_at = $2 WHERE id = $1
        RETURNING id, username, email, display_name, role AS "role: DbRole",
                  disabled_at, created_at, time_zone, profile_visibility AS "profile_visibility: DbProfileVisibility"
        "#,
        id.get(),
        disabled_at,
    )
    .fetch_optional(executor)
    .await?
    .map(User::try_from)
    .transpose()
}

pub async fn update_display_name(
    executor: impl PgExecutor<'_>,
    id: UserId,
    display_name: Option<&DisplayName>,
) -> Result<Option<User>, DbError> {
    sqlx::query_as!(
        UserRecord,
        r#"
        UPDATE users SET display_name = $2 WHERE id = $1
        RETURNING id, username, email, display_name, role AS "role: DbRole",
                  disabled_at, created_at, time_zone, profile_visibility AS "profile_visibility: DbProfileVisibility"
        "#,
        id.get(),
        display_name.map(DisplayName::as_str),
    )
    .fetch_optional(executor)
    .await?
    .map(User::try_from)
    .transpose()
}

/// Returns whether the user existed.
pub async fn update_password_hash(
    executor: impl PgExecutor<'_>,
    id: UserId,
    hash: &PasswordHash,
) -> Result<bool, DbError> {
    let result = sqlx::query!(
        "UPDATE users SET password_hash = $2 WHERE id = $1",
        id.get(),
        hash.as_phc(),
    )
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn update_time_zone(
    executor: impl PgExecutor<'_>,
    id: UserId,
    time_zone: &TimeZoneName,
) -> Result<bool, DbError> {
    let result = sqlx::query!(
        "UPDATE users SET time_zone = $2 WHERE id = $1",
        id.get(),
        time_zone.as_str()
    )
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn update_visibility(
    executor: impl PgExecutor<'_>,
    id: UserId,
    visibility: ProfileVisibility,
) -> Result<bool, DbError> {
    let result = sqlx::query!(
        "UPDATE users SET profile_visibility = $2 WHERE id = $1",
        id.get(),
        DbProfileVisibility::from(visibility) as DbProfileVisibility,
    )
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}
