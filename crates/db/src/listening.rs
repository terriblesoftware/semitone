//! Listens and the playback engine's persisted state.

use semitone_domain::{
    ListenId, SourceTrackId, UserId,
    catalog::Provider,
    listening::{ListenOrigin, ListeningTime},
    playback::{ActiveListen, PlayingTrack},
};
use sqlx::{Acquire as _, PgConnection, PgExecutor};
use time::OffsetDateTime;

use crate::{
    DbError,
    convert::{listening_time, millis},
    enums::{DbListenOrigin, DbProvider},
    error::violated_constraint,
};

#[derive(Debug, Clone, Copy)]
pub struct NewListen {
    pub user: UserId,
    pub source_track: SourceTrackId,
    pub provider: Provider,
    pub started_at: OffsetDateTime,
    pub ended_at: OffsetDateTime,
    pub played: ListeningTime,
    pub track_duration: ListeningTime,
    pub scrobbled: bool,
    pub origin: ListenOrigin,
    /// Whether `played` is an estimate rather than a measurement.
    pub estimated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    Inserted(ListenId),
    /// Rejected by `listens_no_overlap`: the provider already has a listen
    /// for this user covering part of this span.
    Overlapping,
}

/// Records a listen. **Measurements replace estimates**: recording a
/// measured listen first removes any *estimated* listens it overlaps (e.g.
/// gap-filled plays now covered by an exact history import). Overlaps with
/// other measured listens are refused, under a savepoint, so a refused
/// listen leaves everything as it was.
pub async fn record(conn: &mut PgConnection, listen: &NewListen) -> Result<Recorded, DbError> {
    let mut savepoint = conn.begin().await?;
    if !listen.estimated {
        sqlx::query!(
            r#"DELETE FROM listens
               WHERE user_id = $1 AND provider = $2 AND estimated
                 AND tstzrange(started_at, ended_at) && tstzrange($3, $4)"#,
            listen.user.get(),
            DbProvider::from(listen.provider) as DbProvider,
            listen.started_at,
            listen.ended_at,
        )
        .execute(&mut *savepoint)
        .await?;
    }
    let result = sqlx::query_scalar!(
        r#"
        INSERT INTO listens
            (user_id, source_track_id, provider, started_at, ended_at, played, track_duration, scrobbled,
             origin, estimated)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        RETURNING id
        "#,
        listen.user.get(),
        listen.source_track.get(),
        DbProvider::from(listen.provider) as DbProvider,
        listen.started_at,
        listen.ended_at,
        millis(listen.played),
        millis(listen.track_duration),
        listen.scrobbled,
        DbListenOrigin::from(listen.origin) as DbListenOrigin,
        listen.estimated,
    )
    .fetch_one(&mut *savepoint)
    .await;

    match result {
        Ok(id) => {
            savepoint.commit().await?;
            Ok(Recorded::Inserted(ListenId::from_raw(id)))
        }
        Err(err) if violated_constraint(&err) == Some("listens_no_overlap") => {
            savepoint.rollback().await?;
            Ok(Recorded::Overlapping)
        }
        Err(err) => Err(err.into()),
    }
}

/// The engine's state for `user` at `provider`, if a listen is in progress.
pub async fn load_session(
    executor: impl PgExecutor<'_>,
    user: UserId,
    provider: Provider,
) -> Result<Option<ActiveListen>, DbError> {
    let Some(row) = sqlx::query!(
        r#"
        SELECT source_track_id, track_duration, started_at, played, position, playing, observed_at
        FROM playback_sessions WHERE user_id = $1 AND provider = $2
        "#,
        user.get(),
        DbProvider::from(provider) as DbProvider,
    )
    .fetch_optional(executor)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(ActiveListen {
        track: PlayingTrack {
            track: SourceTrackId::from_raw(row.source_track_id),
            duration: listening_time(row.track_duration, "playback_session.track_duration")?,
        },
        started_at: row.started_at,
        played: listening_time(row.played, "playback_session.played")?,
        position: listening_time(row.position, "playback_session.position")?,
        playing: row.playing,
        observed_at: row.observed_at,
    }))
}

/// Stores the engine's state, or clears it when nothing is in progress.
pub async fn store_session(
    executor: impl PgExecutor<'_>,
    user: UserId,
    provider: Provider,
    session: Option<&ActiveListen>,
) -> Result<(), DbError> {
    let provider = DbProvider::from(provider);
    match session {
        None => {
            sqlx::query!(
                "DELETE FROM playback_sessions WHERE user_id = $1 AND provider = $2",
                user.get(),
                provider as DbProvider,
            )
            .execute(executor)
            .await?;
        }
        Some(active) => {
            sqlx::query!(
                r#"
                INSERT INTO playback_sessions
                    (user_id, provider, source_track_id, track_duration, started_at, played,
                     position, playing, observed_at)
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
                ON CONFLICT (user_id, provider) DO UPDATE SET
                    source_track_id = EXCLUDED.source_track_id,
                    track_duration = EXCLUDED.track_duration,
                    started_at = EXCLUDED.started_at,
                    played = EXCLUDED.played,
                    position = EXCLUDED.position,
                    playing = EXCLUDED.playing,
                    observed_at = EXCLUDED.observed_at
                "#,
                user.get(),
                provider as DbProvider,
                active.track.track.get(),
                millis(active.track.duration),
                active.started_at,
                millis(active.played),
                millis(active.position),
                active.playing,
                active.observed_at,
            )
            .execute(executor)
            .await?;
        }
    }
    Ok(())
}

/// Deletes `user`'s listen `listen`; `false` if they have no such listen.
pub async fn delete(
    executor: impl PgExecutor<'_>,
    user: UserId,
    listen: ListenId,
) -> Result<bool, DbError> {
    let result = sqlx::query!(
        "DELETE FROM listens WHERE id = $1 AND user_id = $2",
        listen.get(),
        user.get()
    )
    .execute(executor)
    .await?;
    Ok(result.rows_affected() == 1)
}
