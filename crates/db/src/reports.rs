//! Figures only reports need: listening per local day and hour, and the
//! artists first heard in a period. Local time is computed by Postgres
//! (`AT TIME ZONE`) from the user's IANA zone name.

use semitone_domain::{
    PersonId, UserId,
    report::{DayTotals, ListeningClock},
    stats::{ArtistEntry, Ranked, TimeWindow},
    time_zone::TimeZoneName,
};
use sqlx::PgExecutor;

use crate::{
    DbError,
    convert::listening_time,
    stats::{Limit, totals},
};

/// Listening per local day within `window`, ascending; quiet days are absent.
pub async fn daily(
    executor: impl PgExecutor<'_>,
    user: UserId,
    window: TimeWindow,
    zone: &TimeZoneName,
) -> Result<Vec<DayTotals>, DbError> {
    sqlx::query!(
        r#"
        SELECT (started_at AT TIME ZONE $4::text)::date AS "day!",
               sum(played)::bigint AS "played!",
               count(*) FILTER (WHERE scrobbled) AS "scrobbles!"
        FROM listens
        WHERE user_id = $1
          AND ($2::timestamptz IS NULL OR started_at >= $2)
          AND ($3::timestamptz IS NULL OR started_at < $3)
        GROUP BY 1
        ORDER BY 1
        "#,
        user.get(),
        window.from(),
        window.until(),
        zone.as_str(),
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|row| {
        Ok(DayTotals {
            day: row.day,
            totals: totals(row.played, row.scrobbles)?,
        })
    })
    .collect()
}

/// Listening by local weekday and starting hour within `window`.
pub async fn clock(
    executor: impl PgExecutor<'_>,
    user: UserId,
    window: TimeWindow,
    zone: &TimeZoneName,
) -> Result<ListeningClock, DbError> {
    let rows = sqlx::query!(
        r#"
        SELECT extract(isodow FROM started_at AT TIME ZONE $4::text)::int AS "weekday!",
               extract(hour FROM started_at AT TIME ZONE $4::text)::int AS "hour!",
               sum(played)::bigint AS "played!"
        FROM listens
        WHERE user_id = $1
          AND ($2::timestamptz IS NULL OR started_at >= $2)
          AND ($3::timestamptz IS NULL OR started_at < $3)
        GROUP BY 1, 2
        "#,
        user.get(),
        window.from(),
        window.until(),
        zone.as_str(),
    )
    .fetch_all(executor)
    .await?;
    let mut clock = ListeningClock::default();
    for row in rows {
        let cell = usize::try_from(row.weekday - 1)
            .ok()
            .zip(usize::try_from(row.hour).ok())
            .and_then(|(day, hour)| clock.cells.get_mut(day)?.get_mut(hour))
            .ok_or_else(|| DbError::Corrupt {
                entity: "report.clock",
                reason: "weekday or hour out of range".into(),
            })?;
        *cell = listening_time(row.played, "report.clock")?;
    }
    Ok(clock)
}

/// Artists `user` first heard within `window`, ranked by time within it.
pub async fn discoveries(
    executor: impl PgExecutor<'_>,
    user: UserId,
    window: TimeWindow,
    limit: Limit,
) -> Result<Vec<Ranked<ArtistEntry>>, DbError> {
    sqlx::query!(
        r#"
        WITH firsts AS (
            -- When each recording was first heard (up to the window's end).
            SELECT st.recording_id, min(l.started_at) AS first_at
            FROM listens l JOIN source_tracks st ON st.id = l.source_track_id
            WHERE l.user_id = $1 AND st.recording_id IS NOT NULL
              AND ($3::timestamptz IS NULL OR l.started_at < $3)
            GROUP BY st.recording_id
        )
        SELECT p.id, p.name::text AS "name!",
               coalesce(sum(w.played), 0)::bigint AS "played!",
               coalesce(sum(w.scrobbles), 0)::bigint AS "scrobbles!"
        FROM firsts f
        JOIN recording_headliners h ON h.recording_id = f.recording_id
        JOIN persons p ON p.id = h.person_id
        LEFT JOIN listening_per_recording($1, $2, $3) w ON w.recording_id = f.recording_id
        GROUP BY p.id
        HAVING min(f.first_at) >= $2
        ORDER BY 3 DESC, p.id
        LIMIT $4
        "#,
        user.get(),
        window.from().unwrap_or(time::OffsetDateTime::UNIX_EPOCH),
        window.until(),
        limit.get(),
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|row| {
        Ok(Ranked {
            item: ArtistEntry {
                id: PersonId::from_raw(row.id),
                name: row.name,
            },
            totals: totals(row.played, row.scrobbles)?,
        })
    })
    .collect()
}
