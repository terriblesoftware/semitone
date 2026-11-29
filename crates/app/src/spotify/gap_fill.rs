//! Recovering plays missed while Semitone was not watching.
//!
//! Spotify's recently-played list holds the last 50 finished tracks. Every
//! so often the poller reads the part of it not yet seen and records each
//! play as an *estimated* listen of the whole track. Plays the poller did
//! observe already have (exact) listens covering that time, so the estimate
//! is refused as an overlap; and an exact listen arriving later (e.g. from a
//! history import) replaces the estimate. Estimates never double-count.

use semitone_db::{
    listening::{self, NewListen},
    spotify_accounts::{self, SpotifyAccount},
};
use semitone_domain::{
    catalog::Provider,
    listening::{ListenOrigin, ScrobbleRule, Verdict},
};
use semitone_spotify::AccessToken;
use time::{Duration, OffsetDateTime};

use super::{SpotifyIntegration, TokenError};
use crate::App;

/// How often recently-played is read for each account.
pub(crate) const INTERVAL: Duration = Duration::minutes(30);

impl SpotifyIntegration {
    /// Whether `account` is due for gap filling at `now`.
    pub(crate) fn gap_fill_due(account: &SpotifyAccount, now: OffsetDateTime) -> bool {
        account.gap_filled_at.is_none_or(|at| now - at >= INTERVAL)
    }

    /// Records the account's unseen recently-played entries as estimated
    /// listens. Returns how many were recorded.
    pub(crate) async fn fill_gaps(
        &self,
        app: &App,
        account: &SpotifyAccount,
        token: &AccessToken,
        now: OffsetDateTime,
    ) -> Result<usize, TokenError> {
        let plays = self
            .client
            .recently_played(token, account.recent_cursor)
            .await?;
        let mut recorded = 0;
        for play in &plays {
            let track = app.ingest_spotify_track(&play.track).await?;
            // The whole track is assumed played: that is all Spotify tells us.
            let Verdict::Listen { scrobbled } =
                ScrobbleRule::DEFAULT.judge(track.duration, track.duration)
            else {
                continue;
            };
            let listen = NewListen {
                user: account.user_id,
                source_track: track.id,
                provider: Provider::Spotify,
                started_at: play.played_at - track.duration.as_elapsed(),
                ended_at: play.played_at,
                played: track.duration,
                track_duration: track.duration,
                scrobbled,
                origin: ListenOrigin::GapFill,
                estimated: true,
            };
            let mut conn = app.db.connection().await?;
            if matches!(
                crate::listening::record_listen(&mut conn, &listen).await?,
                listening::Recorded::Inserted(_)
            ) {
                recorded += 1;
            }
        }
        let cursor = plays.iter().map(|p| p.played_at).max();
        spotify_accounts::store_gap_fill(app.db.pool(), account.user_id, cursor, now).await?;
        if recorded > 0 {
            tracing::info!(user = %account.user_id, recorded, "recovered missed Spotify plays");
        }
        Ok(recorded)
    }
}
