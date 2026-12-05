//! Listening statistics. Every figure carries both listening time and
//! scrobbles; the requested [`Metric`] only decides the ranking order.
//!
//! "Artist" always means the `recording_headliners` view, the single SQL
//! definition of a recording's headline credit.

use semitone_domain::{
    ListenId, PersonId, RecordingId, UserId, WorkId,
    catalog::ImageUrl,
    listening::ScrobbleCount,
    stats::{
        ArtistEntry, ListenedWork, Metric, NowPlaying, Ranked, RecentListen, Scope, TimeWindow,
        TitledEntry, Totals, WorkRef,
    },
};
use sqlx::PgExecutor;
use time::OffsetDateTime;

use crate::{DbError, convert::listening_time};

/// How many entries a ranking returns at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit(u16);

impl Limit {
    #[must_use]
    pub const fn new(limit: u16) -> Self {
        Self(limit)
    }

    pub(crate) fn get(self) -> i64 {
        i64::from(self.0)
    }
}

pub(crate) fn totals(played: i64, scrobbles: i64) -> Result<Totals, DbError> {
    Ok(Totals {
        time: listening_time(played, "stats.played")?,
        scrobbles: ScrobbleCount::new(
            u64::try_from(scrobbles).map_err(DbError::corrupt("stats.scrobbles"))?,
        ),
    })
}

/// Total listening in `scope` within `window`.
pub async fn totals_for(
    executor: impl PgExecutor<'_>,
    scope: Scope,
    window: TimeWindow,
) -> Result<Totals, DbError> {
    let row = sqlx::query!(
        r#"
        SELECT coalesce(sum(played), 0)::bigint AS "played!",
               count(*) FILTER (WHERE scrobbled) AS "scrobbles!"
        FROM listens
        WHERE ($1::bigint IS NULL OR user_id = $1)
          AND ($1::bigint IS NOT NULL OR user_id IN (SELECT id FROM sharing_users))
          AND ($2::timestamptz IS NULL OR started_at >= $2)
          AND ($3::timestamptz IS NULL OR started_at < $3)
        "#,
        scope.user().map(UserId::get),
        window.from(),
        window.until(),
    )
    .fetch_one(executor)
    .await?;
    totals(row.played, row.scrobbles)
}

pub async fn top_artists(
    executor: impl PgExecutor<'_>,
    scope: Scope,
    window: TimeWindow,
    metric: Metric,
    limit: Limit,
) -> Result<Vec<Ranked<ArtistEntry>>, DbError> {
    sqlx::query!(
        r#"
        SELECT p.id, p.name::text AS "name!",
               sum(pr.played)::bigint AS "played!",
               sum(pr.scrobbles)::bigint AS "scrobbles!"
        FROM listening_per_recording($1, $2, $3) pr
        JOIN recording_headliners h ON h.recording_id = pr.recording_id
        JOIN persons p ON p.id = h.person_id
        GROUP BY p.id
        ORDER BY CASE WHEN $4 THEN sum(pr.played) ELSE sum(pr.scrobbles) END DESC,
                 sum(pr.played) DESC, p.id
        LIMIT $5
        "#,
        scope.user().map(UserId::get),
        window.from(),
        window.until(),
        metric == Metric::Time,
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

/// Whole works, each including all of its movements.
pub async fn top_works(
    executor: impl PgExecutor<'_>,
    scope: Scope,
    window: TimeWindow,
    metric: Metric,
    limit: Limit,
) -> Result<Vec<Ranked<TitledEntry<WorkId>>>, DbError> {
    sqlx::query!(
        r#"
        SELECT w.id, w.title::text AS "title!",
               array(
                   SELECT p.name::text FROM work_ancestors a
                   JOIN recordings r2 ON r2.work_id = a.work_id
                   JOIN recording_headliners h ON h.recording_id = r2.id
                   JOIN persons p ON p.id = h.person_id
                   WHERE a.ancestor_id = w.id
                   GROUP BY p.id, p.name
                   ORDER BY min(h.ordinal), p.id
                   LIMIT 3
               ) AS "artists!",
               sum(pr.played)::bigint AS "played!",
               sum(pr.scrobbles)::bigint AS "scrobbles!"
        FROM listening_per_recording($1, $2, $3) pr
        JOIN recordings r ON r.id = pr.recording_id
        JOIN work_roots wr ON wr.work_id = r.work_id
        JOIN works w ON w.id = wr.root_id
        GROUP BY w.id
        ORDER BY CASE WHEN $4 THEN sum(pr.played) ELSE sum(pr.scrobbles) END DESC,
                 sum(pr.played) DESC, w.id
        LIMIT $5
        "#,
        scope.user().map(UserId::get),
        window.from(),
        window.until(),
        metric == Metric::Time,
        limit.get(),
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|row| {
        Ok(Ranked {
            item: TitledEntry {
                id: WorkId::from_raw(row.id),
                title: row.title,
                artists: row.artists,
            },
            totals: totals(row.played, row.scrobbles)?,
        })
    })
    .collect()
}

pub async fn top_recordings(
    executor: impl PgExecutor<'_>,
    scope: Scope,
    window: TimeWindow,
    metric: Metric,
    limit: Limit,
) -> Result<Vec<Ranked<TitledEntry<RecordingId>>>, DbError> {
    sqlx::query!(
        r#"
        SELECT r.id, r.title::text AS "title!",
               array(
                   SELECT p.name::text FROM recording_headliners h
                   JOIN persons p ON p.id = h.person_id
                   WHERE h.recording_id = r.id
                   ORDER BY h.ordinal, p.id
               ) AS "artists!",
               pr.played AS "played!",
               pr.scrobbles AS "scrobbles!"
        FROM listening_per_recording($1, $2, $3) pr
        JOIN recordings r ON r.id = pr.recording_id
        ORDER BY CASE WHEN $4 THEN pr.played ELSE pr.scrobbles END DESC, pr.played DESC, r.id
        LIMIT $5
        "#,
        scope.user().map(UserId::get),
        window.from(),
        window.until(),
        metric == Metric::Time,
        limit.get(),
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|row| {
        Ok(Ranked {
            item: TitledEntry {
                id: RecordingId::from_raw(row.id),
                title: row.title,
                artists: row.artists,
            },
            totals: totals(row.played, row.scrobbles)?,
        })
    })
    .collect()
}

/// `user`'s listens, newest first; with `before`, those older than that
/// listen (keyset pagination: each page is an index range scan).
pub async fn recent_listens(
    executor: impl PgExecutor<'_>,
    user: UserId,
    before: Option<(OffsetDateTime, ListenId)>,
    limit: Limit,
) -> Result<Vec<RecentListen>, DbError> {
    let (before_at, before_id) = before.map(|(at, id)| (at, id.get())).unzip();
    sqlx::query!(
        r#"
        SELECT l.id, l.started_at, l.played, l.scrobbled,
               coalesce(r.title, st.title)::text AS "title!",
               r.id AS "recording?",
               array(
                   SELECT p.id FROM recording_headliners h JOIN persons p ON p.id = h.person_id
                   WHERE h.recording_id = st.recording_id ORDER BY h.ordinal, p.id
               ) AS "artist_ids!",
               array(
                   SELECT p.name::text FROM recording_headliners h JOIN persons p ON p.id = h.person_id
                   WHERE h.recording_id = st.recording_id ORDER BY h.ordinal, p.id
               ) AS "artist_names!",
               w.id AS "work?", w.title::text AS work_title,
               root.id AS "root?", root.title::text AS root_title,
               rel.title::text AS release, rel.image_url::text AS image
        FROM listens l
        JOIN source_tracks st ON st.id = l.source_track_id
        LEFT JOIN recordings r ON r.id = st.recording_id
        LEFT JOIN works w ON w.id = r.work_id
        LEFT JOIN work_roots wr ON wr.work_id = w.id
        LEFT JOIN works root ON root.id = wr.root_id AND root.id <> w.id
        LEFT JOIN releases rel ON rel.id = st.release_id
        WHERE l.user_id = $1
          AND ($2::timestamptz IS NULL OR (l.started_at, l.id) < ($2, $3))
        ORDER BY l.started_at DESC, l.id DESC
        LIMIT $4
        "#,
        user.get(),
        before_at,
        before_id,
        limit.get(),
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|row| {
        let work = |id: Option<i64>, title: Option<String>| {
            id.zip(title).map(|(id, title)| WorkRef { id: WorkId::from_raw(id), title })
        };
        Ok(RecentListen {
            id: ListenId::from_raw(row.id),
            started_at: row.started_at,
            played: listening_time(row.played, "listen.played")?,
            scrobbled: row.scrobbled,
            title: row.title,
            recording: row.recording.map(RecordingId::from_raw),
            artists: row
                .artist_ids
                .into_iter()
                .zip(row.artist_names)
                .map(|(id, name)| ArtistEntry { id: PersonId::from_raw(id), name })
                .collect(),
            work: match (work(row.work, row.work_title), work(row.root, row.root_title)) {
                (Some(movement), Some(of)) => Some(ListenedWork::Movement { movement, of }),
                (Some(whole), None) => Some(ListenedWork::Whole(whole)),
                // The root is joined through the work; it cannot exist alone.
                (None, _) => None,
            },
            release: row.release,
            image: row.image,
        })
    })
    .collect()
}

pub async fn now_playing(
    executor: impl PgExecutor<'_>,
    user: UserId,
) -> Result<Option<NowPlaying>, DbError> {
    let Some(row) = sqlx::query!(
        r#"
        SELECT coalesce(r.title, st.title)::text AS "title!",
               array(
                   SELECT p.name::text FROM recording_headliners h
                   JOIN persons p ON p.id = h.person_id
                   WHERE h.recording_id = st.recording_id
                   ORDER BY h.ordinal, p.id
               ) AS "artists!",
               rel.title::text AS release, rel.image_url,
               s.position, s.track_duration, s.playing, s.observed_at
        FROM playback_sessions s
        JOIN source_tracks st ON st.id = s.source_track_id
        LEFT JOIN recordings r ON r.id = st.recording_id
        LEFT JOIN releases rel ON rel.id = st.release_id
        WHERE s.user_id = $1
        ORDER BY s.observed_at DESC
        LIMIT 1
        "#,
        user.get(),
    )
    .fetch_optional(executor)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(NowPlaying {
        title: row.title,
        artists: row.artists,
        release: row.release,
        image: row
            .image_url
            .as_deref()
            .map(ImageUrl::parse)
            .transpose()
            .map_err(DbError::corrupt("release.image_url"))?,
        position: listening_time(row.position, "playback_session.position")?,
        duration: listening_time(row.track_duration, "playback_session.track_duration")?,
        playing: row.playing,
        observed_at: row.observed_at,
    }))
}

/// A page of `user`'s listens for export, oldest first, after listen `after`.
/// Keyset pagination keeps every page an indexed range scan.
pub async fn export_page(
    executor: impl PgExecutor<'_>,
    user: UserId,
    after: Option<semitone_domain::ListenId>,
    limit: Limit,
) -> Result<Vec<semitone_domain::stats::ExportedListen>, DbError> {
    use crate::enums::{DbListenOrigin, DbProvider};
    sqlx::query!(
        r#"SELECT l.id, l.started_at, l.ended_at, l.played, l.scrobbled, l.estimated,
                  l.provider AS "provider: DbProvider", l.origin AS "origin: DbListenOrigin",
                  coalesce(r.title, st.title)::text AS "title!",
                  array(SELECT p.name::text FROM recording_headliners h JOIN persons p ON p.id = h.person_id
                        WHERE h.recording_id = st.recording_id ORDER BY h.ordinal, p.id) AS "artists!",
                  rel.title::text AS release, w.title::text AS work
           FROM listens l
           JOIN source_tracks st ON st.id = l.source_track_id
           LEFT JOIN recordings r ON r.id = st.recording_id
           LEFT JOIN works w ON w.id = r.work_id
           LEFT JOIN releases rel ON rel.id = st.release_id
           WHERE l.user_id = $1 AND l.id > $2
           ORDER BY l.id
           LIMIT $3"#,
        user.get(),
        after.map_or(0, semitone_domain::ListenId::get),
        limit.get(),
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|r| {
        Ok(semitone_domain::stats::ExportedListen {
            id: semitone_domain::ListenId::from_raw(r.id),
            started_at: r.started_at,
            ended_at: r.ended_at,
            played: listening_time(r.played, "listen.played")?,
            scrobbled: r.scrobbled,
            estimated: r.estimated,
            provider: r.provider.into(),
            origin: r.origin.into(),
            title: r.title,
            artists: r.artists,
            release: r.release,
            work: r.work,
        })
    })
    .collect()
}

/// `user`'s totals per recording of `work` (including its movements'
/// recordings), for comparing performances.
pub async fn recordings_in_work(
    executor: impl PgExecutor<'_>,
    user: UserId,
    work: WorkId,
) -> Result<Vec<(RecordingId, Totals)>, DbError> {
    sqlx::query!(
        r#"
        SELECT r.id, sum(l.played)::bigint AS "played!", count(*) FILTER (WHERE l.scrobbled) AS "scrobbles!"
        FROM work_ancestors a
        JOIN recordings r ON r.work_id = a.work_id
        JOIN source_tracks st ON st.recording_id = r.id
        JOIN listens l ON l.source_track_id = st.id
        WHERE a.ancestor_id = $2 AND l.user_id = $1
        GROUP BY r.id
        "#,
        user.get(),
        work.get(),
    )
    .fetch_all(executor)
    .await?
    .into_iter()
    .map(|row| Ok((RecordingId::from_raw(row.id), totals(row.played, row.scrobbles)?)))
    .collect()
}

/// How many sharing accounts (active, not private) listened within `window`.
pub async fn listeners(executor: impl PgExecutor<'_>, window: TimeWindow) -> Result<u64, DbError> {
    let count = sqlx::query_scalar!(
        r#"
        SELECT count(DISTINCT l.user_id) AS "count!"
        FROM listens l
        WHERE l.user_id IN (SELECT id FROM sharing_users)
          AND ($1::timestamptz IS NULL OR l.started_at >= $1)
          AND ($2::timestamptz IS NULL OR l.started_at < $2)
        "#,
        window.from(),
        window.until(),
    )
    .fetch_one(executor)
    .await?;
    u64::try_from(count).map_err(DbError::corrupt("stats.listeners"))
}
