//! Registered Jellyfin servers and the users linked to them.

use semitone_domain::{
    JellyfinServerId, UserId,
    catalog::{ExternalId, Title},
    connection::SealedSecret,
};
use sqlx::PgExecutor;
use thiserror::Error;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DbError, error::violated_constraint};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JellyfinServer {
    pub id: JellyfinServerId,
    pub name: String,
    pub base_url: String,
    /// Binds the sealed API key to this server.
    pub key_handle: Uuid,
    pub api_key: SealedSecret,
}

#[derive(Debug, Error)]
pub enum AddServerError {
    #[error("that server is already registered")]
    Duplicate,
    #[error(transparent)]
    Db(#[from] DbError),
}

pub async fn add_server(
    executor: impl PgExecutor<'_>,
    name: &Title,
    base_url: &str,
    key_handle: Uuid,
    api_key: &SealedSecret,
) -> Result<JellyfinServerId, AddServerError> {
    let result = sqlx::query_scalar!(
        "INSERT INTO jellyfin_servers (name, base_url, key_handle, api_key) VALUES ($1, $2, $3, $4) RETURNING id",
        name.as_str(),
        base_url,
        key_handle,
        api_key.as_bytes(),
    )
    .fetch_one(executor)
    .await;
    match result {
        Ok(id) => Ok(JellyfinServerId::from_raw(id)),
        Err(err) if violated_constraint(&err) == Some("jellyfin_servers_url_key") => {
            Err(AddServerError::Duplicate)
        }
        Err(err) => Err(AddServerError::Db(err.into())),
    }
}

pub async fn servers(executor: impl PgExecutor<'_>) -> Result<Vec<JellyfinServer>, DbError> {
    Ok(sqlx::query!(
        r#"SELECT id, name::text AS "name!", base_url, key_handle, api_key FROM jellyfin_servers ORDER BY name"#
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|r| JellyfinServer {
        id: JellyfinServerId::from_raw(r.id),
        name: r.name,
        base_url: r.base_url,
        key_handle: r.key_handle,
        api_key: SealedSecret::from_bytes(r.api_key),
    })
    .collect())
}

pub async fn server_exists(
    executor: impl PgExecutor<'_>,
    id: JellyfinServerId,
) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM jellyfin_servers WHERE id = $1) AS "exists!""#,
        id.get()
    )
    .fetch_one(executor)
    .await?)
}

pub async fn server_url(
    executor: impl PgExecutor<'_>,
    id: JellyfinServerId,
) -> Result<Option<String>, DbError> {
    Ok(sqlx::query_scalar!(
        "SELECT base_url FROM jellyfin_servers WHERE id = $1",
        id.get()
    )
    .fetch_optional(executor)
    .await?)
}

/// Removes a server, unlinking everyone on it. Returns whether it existed.
pub async fn remove_server(
    executor: impl PgExecutor<'_>,
    id: JellyfinServerId,
) -> Result<bool, DbError> {
    let result = sqlx::query!("DELETE FROM jellyfin_servers WHERE id = $1", id.get())
        .execute(executor)
        .await?;
    Ok(result.rows_affected() == 1)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JellyfinLink {
    pub user: UserId,
    pub server: JellyfinServerId,
    pub server_name: String,
    pub jellyfin_user: ExternalId,
    pub jellyfin_username: String,
    pub linked_at: OffsetDateTime,
}

#[derive(Debug, Error)]
pub enum LinkError {
    #[error("that Jellyfin account is already linked to another user")]
    LinkedElsewhere,
    #[error(transparent)]
    Db(#[from] DbError),
}

/// Links (or re-links) `user` to a Jellyfin account.
pub async fn link(
    executor: impl PgExecutor<'_>,
    user: UserId,
    server: JellyfinServerId,
    jellyfin_user: &ExternalId,
    jellyfin_username: &str,
) -> Result<(), LinkError> {
    let result = sqlx::query!(
        r#"INSERT INTO jellyfin_links (user_id, server_id, jellyfin_user_id, jellyfin_username)
           VALUES ($1, $2, $3, $4)
           ON CONFLICT (user_id) DO UPDATE SET
               server_id = EXCLUDED.server_id, jellyfin_user_id = EXCLUDED.jellyfin_user_id,
               jellyfin_username = EXCLUDED.jellyfin_username, linked_at = now()"#,
        user.get(),
        server.get(),
        jellyfin_user.as_str(),
        jellyfin_username,
    )
    .execute(executor)
    .await;
    match result {
        Ok(_) => Ok(()),
        Err(err) if violated_constraint(&err) == Some("jellyfin_links_account_key") => {
            Err(LinkError::LinkedElsewhere)
        }
        Err(err) => Err(LinkError::Db(err.into())),
    }
}

pub async fn unlink(executor: impl PgExecutor<'_>, user: UserId) -> Result<bool, DbError> {
    let result = sqlx::query!("DELETE FROM jellyfin_links WHERE user_id = $1", user.get())
        .execute(executor)
        .await?;
    Ok(result.rows_affected() == 1)
}

struct LinkRow {
    user_id: i64,
    server_id: i64,
    server_name: String,
    jellyfin_user_id: String,
    jellyfin_username: String,
    linked_at: OffsetDateTime,
}

impl TryFrom<LinkRow> for JellyfinLink {
    type Error = DbError;

    fn try_from(r: LinkRow) -> Result<Self, DbError> {
        Ok(Self {
            user: UserId::from_raw(r.user_id),
            server: JellyfinServerId::from_raw(r.server_id),
            server_name: r.server_name,
            jellyfin_user: ExternalId::parse(&r.jellyfin_user_id)
                .map_err(DbError::corrupt("jellyfin_link.user"))?,
            jellyfin_username: r.jellyfin_username,
            linked_at: r.linked_at,
        })
    }
}

pub async fn link_for_user(
    executor: impl PgExecutor<'_>,
    user: UserId,
) -> Result<Option<JellyfinLink>, DbError> {
    sqlx::query_as!(
        LinkRow,
        r#"SELECT l.user_id, l.server_id, s.name::text AS "server_name!", l.jellyfin_user_id::text AS "jellyfin_user_id!",
                  l.jellyfin_username, l.linked_at
           FROM jellyfin_links l JOIN jellyfin_servers s ON s.id = l.server_id
           WHERE l.user_id = $1"#,
        user.get()
    )
    .fetch_optional(executor)
    .await?
    .map(JellyfinLink::try_from)
    .transpose()
}

pub async fn links_on(
    executor: impl PgExecutor<'_>,
    server: JellyfinServerId,
) -> Result<Vec<JellyfinLink>, DbError> {
    sqlx::query_as!(
        LinkRow,
        r#"SELECT l.user_id, l.server_id, s.name::text AS "server_name!", l.jellyfin_user_id::text AS "jellyfin_user_id!",
                  l.jellyfin_username, l.linked_at
           FROM jellyfin_links l JOIN jellyfin_servers s ON s.id = l.server_id
           WHERE l.server_id = $1"#,
        server.get()
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(JellyfinLink::try_from)
    .collect()
}
