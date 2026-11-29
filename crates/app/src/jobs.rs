//! Background jobs: typed in the application, stored durably in Postgres.

use std::time::Duration as StdDuration;

use semitone_db::jobs::{self, StoredJob};
use semitone_domain::{ImportId, SourceTrackId};
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};

use crate::{App, InternalError, JobService};

/// Work to do later. The serialised form is persisted: add variants freely,
/// never rename existing ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "job", rename_all = "snake_case")]
pub(crate) enum Job {
    /// Look a newly seen track up in MusicBrainz and refine the catalog.
    EnrichSourceTrack { track: SourceTrackId },
    /// Turn the next batch of a staged history import into listens.
    ImportHistory { import: ImportId },
    /// Advance an import of plays from another scrobbler.
    ImportPlays { import: ImportId },
}

impl Job {
    const fn kind(self) -> &'static str {
        match self {
            Self::EnrichSourceTrack { .. } => "enrich.source_track",
            Self::ImportHistory { .. } => "import.history",
            Self::ImportPlays { .. } => "import.plays",
        }
    }

    /// At most one pending job per subject.
    fn dedupe_key(self) -> String {
        match self {
            Self::EnrichSourceTrack { track } => format!("enrich.source_track:{track}"),
            Self::ImportHistory { import } => format!("import.history:{import}"),
            Self::ImportPlays { import } => format!("import.plays:{import}"),
        }
    }
}

/// How a job run ended, when it did not fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Progress {
    /// The job is complete.
    Finished,
    /// The job did part of its work and should run again straight away.
    More,
}

/// Attempts after which a job is abandoned.
const MAX_ATTEMPTS: u32 = 8;
/// How long a claimed job is reserved for its worker.
const LEASE: Duration = Duration::minutes(5);
const IDLE_TICK: StdDuration = StdDuration::from_secs(2);

impl App {
    /// Queues `job` (idempotently: duplicates of a pending job are dropped).
    pub(crate) async fn enqueue(&self, job: Job) -> Result<(), InternalError> {
        let payload =
            serde_json::to_value(job).map_err(|e| InternalError::Startup(e.to_string()))?;
        jobs::enqueue(
            self.db.pool(),
            job.kind(),
            &payload,
            Some(&job.dedupe_key()),
            OffsetDateTime::now_utc(),
        )
        .await?;
        Ok(())
    }
}

/// Retries back off exponentially: 1, 2, 4 … minutes, at most six hours.
fn backoff(attempts: u32) -> Duration {
    let minutes = 1_i64 << attempts.saturating_sub(1).min(9);
    Duration::minutes(minutes).min(Duration::hours(6))
}

impl JobService<'_> {
    /// Runs jobs forever.
    pub async fn run(self) {
        tracing::info!("job worker started");
        loop {
            match self.run_next(OffsetDateTime::now_utc()).await {
                Ok(true) => {}
                Ok(false) => tokio::time::sleep(IDLE_TICK).await,
                Err(err) => {
                    tracing::error!(error = %err, "job worker failed");
                    tokio::time::sleep(IDLE_TICK * 5).await;
                }
            }
        }
    }

    /// Runs the next job due at `now`, if any. Returns whether one ran.
    pub async fn run_next(self, now: OffsetDateTime) -> Result<bool, InternalError> {
        let db = self.app.db.pool();
        let Some(stored) = jobs::claim(db, now, now + LEASE).await? else {
            return Ok(false);
        };
        let StoredJob {
            id,
            ref kind,
            attempts,
            ..
        } = stored;
        let result = match serde_json::from_value::<Job>(stored.payload.clone()) {
            Ok(job) => self.dispatch(job).await,
            Err(err) => {
                tracing::error!(%kind, error = %err, "dropping a job that cannot be decoded");
                Ok(Progress::Finished)
            }
        };
        let outcome = match &result {
            Ok(Progress::Finished) => "finished",
            Ok(Progress::More) => "more",
            Err(_) if attempts < MAX_ATTEMPTS => "retry",
            Err(_) => "abandoned",
        };
        metrics::counter!("semitone_jobs_total", "kind" => kind.clone(), "outcome" => outcome)
            .increment(1);
        match result {
            Ok(Progress::Finished) => jobs::finish(db, id).await?,
            Ok(Progress::More) => jobs::continue_at(db, id, now).await?,
            Err(err) if attempts < MAX_ATTEMPTS => {
                // Unavailable services are expected now and then; anything else is worth a warning.
                if !matches!(err, InternalError::Retryable(_)) {
                    tracing::warn!(%kind, error = %err, attempts, "job failed; will retry");
                }
                jobs::retry(db, id, now + backoff(attempts), &err.to_string()).await?;
            }
            Err(err) => {
                tracing::error!(%kind, error = %err, "abandoning a job after repeated failures");
                jobs::finish(db, id).await?;
            }
        }
        Ok(true)
    }

    async fn dispatch(self, job: Job) -> Result<Progress, InternalError> {
        match job {
            Job::EnrichSourceTrack { track } => {
                self.app.enrich_source_track(track).await?;
                Ok(Progress::Finished)
            }
            Job::ImportHistory { import } => self.app.run_history_import(import).await,
            Job::ImportPlays { import } => self.app.run_play_import(import).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff(1), Duration::minutes(1));
        assert_eq!(backoff(4), Duration::minutes(8));
        assert_eq!(backoff(20), Duration::hours(6));
    }

    #[test]
    fn jobs_have_stable_persisted_forms() {
        let job = Job::EnrichSourceTrack {
            track: SourceTrackId::from_raw(7),
        };
        assert_eq!(
            serde_json::to_value(job).unwrap(),
            serde_json::json!({ "job": "enrich_source_track", "track": 7 })
        );
        assert_eq!(job.dedupe_key(), "enrich.source_track:7");
    }
}
