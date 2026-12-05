//! Feeding playback snapshots through the engine into stored listens.
//! Provider-agnostic: every integration ends here.

use semitone_db::listening::{self, NewListen, Recorded};
use semitone_domain::{
    UserId,
    catalog::Provider,
    listening::{ListenOrigin, ScrobbleRule, Verdict},
    playback::{self, EngineConfig, Snapshot},
};

use crate::{App, InternalError};

/// Records `listen`, counting it in the `semitone_listens_recorded_total`
/// metric. Every path that stores a listen goes through here.
pub(crate) async fn record_listen(
    conn: &mut semitone_db::PgConnection,
    listen: &NewListen,
) -> Result<Recorded, InternalError> {
    let recorded = listening::record(conn, listen).await?;
    if matches!(recorded, Recorded::Inserted(_)) {
        metrics::counter!("semitone_listens_recorded_total", "origin" => listen.origin.as_str())
            .increment(1);
    }
    Ok(recorded)
}

impl App {
    /// Advances `user`'s playback engine for `provider` by one snapshot,
    /// recording any listen that finished. Atomic: the engine's state and
    /// the listens it produces are committed together.
    pub(crate) async fn apply_snapshot(
        &self,
        user: UserId,
        provider: Provider,
        snapshot: Snapshot,
    ) -> Result<(), InternalError> {
        let mut tx = self.db.begin().await?;
        let previous = listening::load_session(&mut *tx, user, provider).await?;
        let step = playback::advance(&EngineConfig::DEFAULT, previous, snapshot);

        if let Some(finished) = step.finished {
            match ScrobbleRule::DEFAULT.judge(finished.played, finished.track.duration) {
                Verdict::Discard => {}
                Verdict::Listen { scrobbled } => {
                    let listen = NewListen {
                        user,
                        source_track: finished.track.track,
                        provider,
                        started_at: finished.started_at,
                        ended_at: finished.ended_at,
                        played: finished.played,
                        track_duration: finished.track.duration,
                        scrobbled,
                        origin: ListenOrigin::Live,
                        estimated: false,
                    };
                    if record_listen(&mut tx, &listen).await? == Recorded::Overlapping {
                        // The engine never produces overlaps on its own; this
                        // means history was also written another way.
                        tracing::warn!(%user, ?listen, "skipping a listen that overlaps an existing one");
                    }
                }
            }
        }

        listening::store_session(&mut *tx, user, provider, step.active.as_ref()).await?;
        tx.commit().await?;
        Ok(())
    }
}

/// How many listens a history page shows.
pub const HISTORY_PAGE: u16 = 50;

impl crate::ListenService<'_> {
    /// A page of `user`'s listens, newest first, older than `before` if given.
    pub async fn history(
        self,
        user: &semitone_domain::account::User,
        before: Option<(time::OffsetDateTime, semitone_domain::ListenId)>,
    ) -> Result<Vec<semitone_domain::stats::RecentListen>, InternalError> {
        let limit = semitone_db::stats::Limit::new(HISTORY_PAGE);
        Ok(semitone_db::stats::recent_listens(self.app.db.pool(), user.id, before, limit).await?)
    }

    /// Deletes one of `user`'s own listens. Returns whether it existed.
    pub async fn delete(
        self,
        user: &semitone_domain::account::User,
        listen: semitone_domain::ListenId,
    ) -> Result<bool, InternalError> {
        let deleted = listening::delete(self.app.db.pool(), user.id, listen).await?;
        if deleted {
            tracing::info!(user = %user.id, %listen, "listen deleted");
        }
        Ok(deleted)
    }
}
