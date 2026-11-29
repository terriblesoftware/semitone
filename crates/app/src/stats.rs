//! Listening statistics for profiles.

use semitone_db::stats::{self, Limit};
use semitone_domain::{
    RecordingId, WorkId,
    account::User,
    stats::{ArtistEntry, Metric, NowPlaying, Period, Ranked, RecentListen, TitledEntry, Totals},
};
use time::OffsetDateTime;

use crate::{InternalError, StatsService};

/// Everything a profile page shows about a user's listening.
#[derive(Debug, Clone)]
pub struct ListeningProfile {
    pub period: Period,
    pub metric: Metric,
    /// Totals within `period`.
    pub totals: Totals,
    /// Totals over all time.
    pub lifetime: Totals,
    pub top_artists: Vec<Ranked<ArtistEntry>>,
    pub top_works: Vec<Ranked<TitledEntry<WorkId>>>,
    pub top_recordings: Vec<Ranked<TitledEntry<RecordingId>>>,
    pub recent: Vec<RecentListen>,
}

const TOP: Limit = Limit::new(10);
const RECENT: Limit = Limit::new(20);

impl StatsService<'_> {
    pub async fn profile(
        self,
        user: &User,
        period: Period,
        metric: Metric,
    ) -> Result<ListeningProfile, InternalError> {
        let db = self.app.db.pool();
        let since = period.since(OffsetDateTime::now_utc());
        let (totals, lifetime, top_artists, top_works, top_recordings, recent) = tokio::try_join!(
            stats::totals_for(db, user.id, since),
            stats::totals_for(db, user.id, None),
            stats::top_artists(db, user.id, since, metric, TOP),
            stats::top_works(db, user.id, since, metric, TOP),
            stats::top_recordings(db, user.id, since, metric, TOP),
            stats::recent_listens(db, user.id, RECENT),
        )?;
        Ok(ListeningProfile {
            period,
            metric,
            totals,
            lifetime,
            top_artists,
            top_works,
            top_recordings,
            recent,
        })
    }

    pub async fn now_playing(self, user: &User) -> Result<Option<NowPlaying>, InternalError> {
        Ok(stats::now_playing(self.app.db.pool(), user.id).await?)
    }
}

impl StatsService<'_> {
    /// One page of `user`'s full listening history, for export.
    pub async fn export_page(
        self,
        user: &User,
        after: Option<semitone_domain::ListenId>,
    ) -> Result<Vec<semitone_domain::stats::ExportedListen>, InternalError> {
        Ok(stats::export_page(self.app.db.pool(), user.id, after, Limit::new(EXPORT_PAGE)).await?)
    }
}

/// Listens per export page.
const EXPORT_PAGE: u16 = 1000;
