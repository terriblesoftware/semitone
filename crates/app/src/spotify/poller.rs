//! Polling connected Spotify accounts for what they are playing.
//!
//! Scheduling lives in the database: each account has a `next_poll_at`.
//! A poll round *claims* due accounts by pushing that time forward by a
//! lease, polls them concurrently, then sets the real next time. A crashed
//! round just lets its leases expire, so no account is ever lost, and two
//! pollers (e.g. during a rolling restart) never poll the same account at
//! once.

use std::time::Duration as StdDuration;

use semitone_db::spotify_accounts::{self, SpotifyAccount};
use semitone_domain::{
    catalog::Provider,
    listening::ListeningTime,
    playback::{Observation, PlayingTrack, Snapshot},
};
use semitone_spotify::{Playback, SpotifyError};
use time::{Duration, OffsetDateTime};
use tokio::task::JoinSet;

use super::{SpotifyIntegration, TokenError};
use crate::{App, InternalError, SpotifyService};

/// Accounts claimed per round.
const BATCH: i64 = 16;
/// How long a claim lasts before an unfinished poll is retried elsewhere.
const LEASE: Duration = Duration::seconds(60);
/// How often an idle poller checks for due accounts.
const IDLE_TICK: StdDuration = StdDuration::from_secs(1);

/// The background task that keeps listening history up to date.
#[derive(Debug, Clone)]
pub struct SpotifyPoller {
    app: App,
    spotify: SpotifyIntegration,
}

/// Why a poll did not yield an observation.
#[derive(Debug)]
enum PollFailure {
    /// Access is gone for good (revoked, or the grant expired): stop polling.
    Revoked(String),
    /// Spotify refuses this account (e.g. not on the app's allowlist).
    Refused(String),
    /// Worth retrying later.
    Transient {
        retry_after: Option<Duration>,
        reason: String,
    },
    Internal(InternalError),
}

impl From<InternalError> for PollFailure {
    fn from(err: InternalError) -> Self {
        Self::Internal(err)
    }
}

impl From<semitone_db::DbError> for PollFailure {
    fn from(err: semitone_db::DbError) -> Self {
        Self::Internal(err.into())
    }
}

impl From<TokenError> for PollFailure {
    fn from(err: TokenError) -> Self {
        match err {
            TokenError::Spotify(err) => err.into(),
            TokenError::Internal(err) => Self::Internal(err),
        }
    }
}

impl From<SpotifyError> for PollFailure {
    fn from(err: SpotifyError) -> Self {
        match err {
            SpotifyError::InvalidGrant(reason) => Self::Revoked(reason),
            SpotifyError::Forbidden(reason) => Self::Refused(reason),
            SpotifyError::RateLimited { retry_after } => Self::Transient {
                retry_after,
                reason: "rate limited by Spotify".into(),
            },
            other => Self::Transient {
                retry_after: None,
                reason: other.to_string(),
            },
        }
    }
}

impl SpotifyService<'_> {
    /// The background poller, if Spotify is configured.
    #[must_use]
    pub fn poller(self) -> Option<SpotifyPoller> {
        self.app.spotify.clone().map(|spotify| SpotifyPoller {
            app: self.app.clone(),
            spotify,
        })
    }
}

impl SpotifyPoller {
    /// Polls forever.
    pub async fn run(self) {
        tracing::info!("Spotify poller started");
        loop {
            match self.poll_due(OffsetDateTime::now_utc()).await {
                Ok(0) => tokio::time::sleep(IDLE_TICK).await,
                Ok(_) => tokio::task::yield_now().await,
                Err(err) => {
                    tracing::error!(error = %err, "Spotify poll round failed");
                    tokio::time::sleep(IDLE_TICK * 5).await;
                }
            }
        }
    }

    /// One round: polls every account due at `now`. Returns how many.
    pub async fn poll_due(&self, now: OffsetDateTime) -> Result<usize, InternalError> {
        let accounts =
            spotify_accounts::claim_due(self.app.db.pool(), now, now + LEASE, BATCH).await?;
        let claimed = accounts.len();
        let mut polls = JoinSet::new();
        for account in accounts {
            let poller = self.clone();
            polls.spawn(async move { poller.poll_account(account, now).await });
        }
        while let Some(result) = polls.join_next().await {
            if let Err(panic) = result {
                tracing::error!(error = %panic, "a Spotify poll panicked");
            }
        }
        Ok(claimed)
    }

    async fn poll_account(&self, account: SpotifyAccount, now: OffsetDateTime) {
        let user = account.user_id;
        let outcome = match self.observe(&account, now).await {
            Ok(observation) => self
                .app
                .apply_snapshot(
                    user,
                    Provider::Spotify,
                    Snapshot {
                        at: now,
                        observation,
                    },
                )
                .await
                .map(|()| observation)
                .map_err(PollFailure::from),
            Err(failure) => Err(failure),
        };

        let db = self.app.db.pool();
        let label = match &outcome {
            Ok(_) => "ok",
            Err(PollFailure::Revoked(_)) => "revoked",
            Err(PollFailure::Refused(_)) => "refused",
            Err(PollFailure::Transient { .. }) => "transient",
            Err(PollFailure::Internal(_)) => "internal",
        };
        metrics::counter!("semitone_polls_total", "provider" => "spotify", "outcome" => label)
            .increment(1);
        let result = match outcome {
            Ok(observation) => {
                spotify_accounts::reschedule(db, user, now + next_poll_in(&observation), None).await
            }
            Err(PollFailure::Revoked(reason)) => {
                tracing::info!(%user, %reason, "Spotify access revoked; polling stopped");
                spotify_accounts::mark_revoked(db, user, &format!("Spotify access ended: {reason}"))
                    .await
            }
            Err(PollFailure::Refused(reason)) => {
                tracing::warn!(%user, %reason, "Spotify refused to serve this account");
                spotify_accounts::reschedule(db, user, now + Duration::minutes(15), Some(&reason))
                    .await
            }
            Err(PollFailure::Transient {
                retry_after,
                reason,
            }) => {
                tracing::debug!(%user, %reason, "Spotify poll failed; will retry");
                let wait = retry_after
                    .unwrap_or(Duration::minutes(1))
                    .clamp(Duration::seconds(5), Duration::minutes(10));
                spotify_accounts::reschedule(db, user, now + wait, None).await
            }
            Err(PollFailure::Internal(err)) => {
                tracing::error!(%user, error = %err, "Spotify poll failed internally");
                spotify_accounts::reschedule(db, user, now + Duration::minutes(2), None).await
            }
        };
        if let Err(err) = result {
            // The lease expires on its own, so the account is retried anyway.
            tracing::error!(%user, error = %err, "could not reschedule a Spotify poll");
        }
    }

    /// What the account's player is doing right now, in engine terms.
    async fn observe(
        &self,
        account: &SpotifyAccount,
        now: OffsetDateTime,
    ) -> Result<Observation, PollFailure> {
        let mut access = self
            .spotify
            .access_token(&self.app.db, account, now)
            .await?;
        if SpotifyIntegration::gap_fill_due(account, now) {
            // Best effort: a failure here must not stop live tracking.
            if let Err(err) = self
                .spotify
                .fill_gaps(&self.app, account, &access, now)
                .await
            {
                tracing::warn!(user = %account.user_id, error = ?err, "gap filling failed");
                // Wait for the next interval rather than retrying every poll.
                spotify_accounts::store_gap_fill(self.app.db.pool(), account.user_id, None, now)
                    .await?;
            }
        }

        let playback = match self.spotify.client.currently_playing(&access).await {
            Err(SpotifyError::Unauthorized) => {
                // Revoked early or clock skew: refresh once and retry.
                access = self
                    .spotify
                    .refreshed_token(&self.app.db, account, now)
                    .await?;
                self.spotify.client.currently_playing(&access).await?
            }
            other => other?,
        };

        Ok(match playback {
            Playback::Track(current) => {
                let source = self.app.ingest_spotify_track(&current.track).await?;
                Observation::Track {
                    track: PlayingTrack {
                        track: source.id,
                        duration: source.duration,
                    },
                    position: current.progress.min(source.duration),
                    playing: current.is_playing,
                }
            }
            Playback::Nothing | Playback::Untracked(_) => Observation::Idle,
        })
    }
}

/// When to look again: soon after the current track should end (to catch
/// the change promptly), but never less often than every 10 s while
/// playing; less often when nothing is happening.
fn next_poll_in(observation: &Observation) -> Duration {
    match *observation {
        Observation::Track {
            track,
            position,
            playing: true,
        } => {
            let remaining = track.duration.saturating_sub(position) + ListeningTime::from_secs(1);
            remaining
                .as_elapsed()
                .clamp(Duration::seconds(2), Duration::seconds(10))
        }
        Observation::Track { playing: false, .. } => Duration::seconds(20),
        Observation::Idle => Duration::seconds(30),
    }
}

#[cfg(test)]
mod tests {
    use semitone_domain::SourceTrackId;

    use super::*;

    fn observing(position: u64, playing: bool) -> Observation {
        Observation::Track {
            track: PlayingTrack {
                track: SourceTrackId::from_raw(1),
                duration: ListeningTime::from_secs(180),
            },
            position: ListeningTime::from_secs(position),
            playing,
        }
    }

    #[test]
    fn polls_tighten_near_the_end_of_a_track() {
        assert_eq!(next_poll_in(&observing(30, true)), Duration::seconds(10));
        assert_eq!(next_poll_in(&observing(175, true)), Duration::seconds(6));
        assert_eq!(next_poll_in(&observing(180, true)), Duration::seconds(2));
        assert_eq!(next_poll_in(&observing(30, false)), Duration::seconds(20));
        assert_eq!(next_poll_in(&Observation::Idle), Duration::seconds(30));
    }
}
