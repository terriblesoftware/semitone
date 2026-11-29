//! Listening statistics for profiles.

use semitone_db::{
    reports,
    stats::{self, Limit},
};
use semitone_domain::{
    RecordingId, WorkId,
    account::User,
    report::{ListeningReport, ReportKind, ReportPeriod},
    stats::{
        ArtistEntry, Metric, NowPlaying, Period, Ranked, RecentListen, Scope, TimeWindow,
        TitledEntry, Totals,
    },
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
        let window = period.window(OffsetDateTime::now_utc());
        let scope = Scope::User(user.id);
        let (totals, lifetime, top_artists, top_works, top_recordings, recent) = tokio::try_join!(
            stats::totals_for(db, scope, window),
            stats::totals_for(db, scope, TimeWindow::ALL),
            stats::top_artists(db, scope, window, metric, TOP),
            stats::top_works(db, scope, window, metric, TOP),
            stats::top_recordings(db, scope, window, metric, TOP),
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

impl StatsService<'_> {
    /// `user`'s report for `period`, on their own wall clock.
    pub async fn report(
        self,
        user: &User,
        period: ReportPeriod,
    ) -> Result<ListeningReport, InternalError> {
        let db = self.app.db.pool();
        let zone = &user.time_zone;
        let (scope, window) = (Scope::User(user.id), period.window(zone));
        let (totals, previous, top_artists, top_works, top_recordings, discoveries, days, clock) =
            tokio::try_join!(
                stats::totals_for(db, scope, window),
                stats::totals_for(db, scope, period.previous().window(zone)),
                stats::top_artists(db, scope, window, Metric::Time, TOP),
                stats::top_works(db, scope, window, Metric::Time, TOP),
                stats::top_recordings(db, scope, window, Metric::Time, TOP),
                reports::discoveries(db, user.id, window, DISCOVERIES),
                reports::daily(db, user.id, window, zone),
                reports::clock(db, user.id, window, zone),
            )?;
        Ok(ListeningReport {
            period,
            totals,
            previous,
            top_artists,
            top_works,
            top_recordings,
            discoveries,
            days,
            clock,
        })
    }

    /// The report period of `kind` that is current for `user`.
    #[must_use]
    pub fn current_period(self, user: &User, kind: ReportKind) -> ReportPeriod {
        ReportPeriod::containing(kind, user.time_zone.today(OffsetDateTime::now_utc()))
    }
}

const DISCOVERIES: Limit = Limit::new(5);
