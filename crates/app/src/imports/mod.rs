//! Importing history from other scrobblers: ListenBrainz exports and a
//! Last.fm user's scrobbles. (Spotify's own export is imported by the
//! Spotify integration.)
//!
//! Plays are staged, then a background job records them a batch at a
//! time. A Last.fm import first fetches the history page by page into the
//! same staging. Plays name tracks by metadata, so they go through the same
//! catalog identities as submitted listens. A play needs a duration to
//! count listening time; when the source has none, it is taken from the
//! catalog (a known track's duration) or from Last.fm, and a play whose
//! duration stays unknown is skipped and counted.

mod finamp;
mod listenbrainz;

use std::collections::HashMap;

use semitone_db::{
    catalog,
    imports::{self, ImportSummary},
    jellyfin,
    listening::{NewListen, Recorded},
};
use semitone_domain::{
    ImportId,
    account::User,
    catalog::Provider,
    listening::{
        ImportSource, ImportStatus, ImportedPlay, ListenOrigin, ListeningTime, PlayMoment,
        ScrobbleRule, Verdict,
    },
};
use semitone_lastfm::{LastFmError, Scrobble};
use thiserror::Error;

pub use self::listenbrainz::InvalidExport;
use crate::{
    App, ImportService, InternalError, Submission,
    error::internal_error_conversions,
    jobs::{Job, Progress},
};

/// Plays recorded per job run; the job re-queues itself until done.
const BATCH: i64 = 200;
/// The largest history accepted in one import.
const MAX_PLAYS: usize = 2_000_000;
/// A valid Last.fm username: 2–15 letters, digits, `_` or `-`, starting
/// with a letter.
fn valid_lastfm_user(name: &str) -> bool {
    let mut chars = name.chars();
    (2..=15).contains(&name.len())
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

#[derive(Debug, Error)]
pub enum PlayImportError {
    #[error(transparent)]
    Invalid(#[from] InvalidExport),
    #[error("those files contain no listens")]
    Empty,
    #[error("that history is too large to import at once")]
    TooLarge,
    #[error("importing from Last.fm is not configured on this instance")]
    LastFmNotConfigured,
    #[error("that is not a Last.fm username")]
    InvalidUser,
    #[error("Last.fm has no user by that name")]
    UnknownUser,
    #[error("Last.fm could not be reached; try again later")]
    LastFmUnavailable,
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(PlayImportError);

impl ImportService<'_> {
    /// Stages the listens in ListenBrainz export `files` and starts
    /// importing them in the background.
    pub async fn listenbrainz(
        self,
        user: &User,
        files: &[Vec<u8>],
    ) -> Result<ImportId, PlayImportError> {
        let mut plays = Vec::new();
        for file in files {
            plays.extend(listenbrainz::parse(file)?);
            if plays.len() > MAX_PLAYS {
                return Err(PlayImportError::TooLarge);
            }
        }
        if plays.is_empty() {
            return Err(PlayImportError::Empty);
        }
        let mut tx = self.app.db.begin().await?;
        let import =
            imports::create_plays(&mut tx, user.id, ImportSource::ListenBrainz, None, &plays)
                .await?;
        tx.commit().await?;
        self.app.enqueue(Job::ImportPlays { import }).await?;
        tracing::info!(user = %user.id, %import, plays = plays.len(), "ListenBrainz import started");
        Ok(import)
    }

    /// Stages the plays in Finamp offline listen logs (`listens.json`) and
    /// starts importing them in the background.
    pub async fn finamp(self, user: &User, files: &[Vec<u8>]) -> Result<ImportId, PlayImportError> {
        let mut plays = Vec::new();
        for file in files {
            plays.extend(finamp::parse(file)?);
            if plays.len() > MAX_PLAYS {
                return Err(PlayImportError::TooLarge);
            }
        }
        if plays.is_empty() {
            return Err(PlayImportError::Empty);
        }
        let mut tx = self.app.db.begin().await?;
        let import =
            imports::create_plays(&mut tx, user.id, ImportSource::Finamp, None, &plays).await?;
        tx.commit().await?;
        self.app.enqueue(Job::ImportPlays { import }).await?;
        tracing::info!(user = %user.id, %import, plays = plays.len(), "Finamp import started");
        Ok(import)
    }

    /// Whether Last.fm imports are available.
    #[must_use]
    pub fn lastfm_enabled(self) -> bool {
        self.app.lastfm.is_some()
    }

    /// Starts importing Last.fm user `name`'s scrobbles. Their first page
    /// is read now, so a wrong name is reported straight away.
    pub async fn lastfm(self, user: &User, name: &str) -> Result<ImportId, PlayImportError> {
        let lastfm = self
            .app
            .lastfm
            .as_ref()
            .ok_or(PlayImportError::LastFmNotConfigured)?;
        let name = name.trim();
        if !valid_lastfm_user(name) {
            return Err(PlayImportError::InvalidUser);
        }
        let first = lastfm.history(name, 1).await.map_err(|err| match err {
            LastFmError::UnknownUser => PlayImportError::UnknownUser,
            other => {
                tracing::warn!(error = %other, "Last.fm unavailable");
                PlayImportError::LastFmUnavailable
            }
        })?;
        let plays: Vec<_> = first.scrobbles.into_iter().map(play).collect();
        let mut tx = self.app.db.begin().await?;
        let import =
            imports::create_plays(&mut tx, user.id, ImportSource::LastFm, Some(name), &plays)
                .await?;
        imports::stage_plays(&mut *tx, import, &[], (first.total_pages > 1).then_some(2)).await?;
        tx.commit().await?;
        self.app.enqueue(Job::ImportPlays { import }).await?;
        tracing::info!(user = %user.id, %import, pages = first.total_pages, "Last.fm import started");
        Ok(import)
    }

    /// `user`'s recent imports from every source, newest first.
    pub async fn all(self, user: &User) -> Result<Vec<ImportSummary>, InternalError> {
        Ok(imports::for_user(self.app.db.pool(), user.id, 20).await?)
    }
}

fn play(scrobble: Scrobble) -> ImportedPlay {
    ImportedPlay {
        played_at: scrobble.at,
        at: PlayMoment::Start,
        jellyfin_item: None,
        artist: scrobble.artist,
        title: scrobble.title,
        release: scrobble.album,
        duration: None,
        recording: scrobble.recording,
    }
}

impl App {
    /// Advances a play import: fetches its next Last.fm page if any remain,
    /// otherwise records the next batch of staged plays.
    pub(crate) async fn run_play_import(
        &self,
        import: ImportId,
    ) -> Result<Progress, InternalError> {
        let db = self.db.pool();
        let Some((user, ImportStatus::Running)) = imports::owner(db, import).await? else {
            return Ok(Progress::Finished);
        };
        if let Some((name, page)) = imports::pending_page(db, import).await? {
            let Some(lastfm) = &self.lastfm else {
                imports::finish(db, import).await?;
                return Ok(Progress::Finished);
            };
            let fetched = lastfm
                .history(&name, page)
                .await
                .map_err(|e| retryable(&e))?;
            let plays: Vec<_> = fetched.scrobbles.into_iter().map(play).collect();
            let next = (page < fetched.total_pages).then_some(page + 1);
            imports::stage_plays(db, import, &plays, next).await?;
            return Ok(Progress::More);
        }

        let staged = imports::next_plays(db, import, BATCH).await?;
        if staged.is_empty() {
            imports::finish(db, import).await?;
            tracing::info!(%import, "play import finished");
            return Ok(Progress::Finished);
        }
        let Some(user) = self.accounts().user(user).await? else {
            imports::finish(db, import).await?;
            return Ok(Progress::Finished);
        };
        // Durations looked up in this batch, by (artist, title).
        let mut looked_up: HashMap<(String, String), Option<ListeningTime>> = HashMap::new();
        let jellyfin = jellyfin::link_for_user(db, user.id)
            .await?
            .map(|link| link.server);
        for entry in staged {
            // A play of a Jellyfin item the catalog knows (from live
            // tracking) is the very same track, with its exact length.
            if let Some(imported) = self
                .import_jellyfin_play(&user, jellyfin, &entry.play)
                .await?
            {
                imports::settle_play(db, entry.id, imported).await?;
                continue;
            }
            let imported = match self.play_duration(&entry.play, &mut looked_up).await? {
                Some(duration) => {
                    let submission = Submission {
                        started_at: entry.play.started_at(duration),
                        artist: entry.play.artist,
                        title: entry.play.title,
                        release: entry.play.release,
                        duration,
                        recording_mbid: entry.play.recording,
                        isrc: None,
                    };
                    self.submissions()
                        .record(&user, &submission, ListenOrigin::HistoryImport)
                        .await?
                }
                None => false,
            };
            imports::settle_play(db, entry.id, imported).await?;
        }
        Ok(Progress::More)
    }

    /// Records a play through its Jellyfin item, if the uploader has linked
    /// that server and the catalog knows the item. `None` when it does not
    /// apply, else whether a listen was recorded.
    async fn import_jellyfin_play(
        &self,
        user: &User,
        server: Option<semitone_domain::JellyfinServerId>,
        play: &ImportedPlay,
    ) -> Result<Option<bool>, InternalError> {
        let (Some(server), Some(item)) = (server, &play.jellyfin_item) else {
            return Ok(None);
        };
        let id = crate::jellyfin::scoped(server, "item", item.as_str());
        let Some(track) =
            catalog::find_source_track(self.db.pool(), Provider::Jellyfin, &id).await?
        else {
            return Ok(None);
        };
        let Verdict::Listen { scrobbled } =
            ScrobbleRule::DEFAULT.judge(track.duration, track.duration)
        else {
            return Ok(Some(false));
        };
        let started_at = play.started_at(track.duration);
        let listen = NewListen {
            user: user.id,
            source_track: track.id,
            provider: Provider::Jellyfin,
            started_at,
            ended_at: started_at + track.duration.as_elapsed(),
            played: track.duration,
            track_duration: track.duration,
            scrobbled,
            origin: ListenOrigin::HistoryImport,
            // Finamp does not say how much was played: assumed complete.
            estimated: true,
        };
        let mut conn = self.db.connection().await?;
        Ok(Some(matches!(
            crate::listening::record_listen(&mut conn, &listen).await?,
            Recorded::Inserted(_)
        )))
    }

    /// A play's duration: its own, a known track's, or Last.fm's.
    async fn play_duration(
        &self,
        play: &ImportedPlay,
        looked_up: &mut HashMap<(String, String), Option<ListeningTime>>,
    ) -> Result<Option<ListeningTime>, InternalError> {
        if play.duration.is_some() {
            return Ok(play.duration);
        }
        if let Some(known) = self.submissions().known_duration(play).await? {
            return Ok(Some(known));
        }
        let Some(lastfm) = &self.lastfm else {
            return Ok(None);
        };
        let key = (
            play.artist.as_str().to_owned(),
            play.title.as_str().to_owned(),
        );
        if let Some(&cached) = looked_up.get(&key) {
            return Ok(cached);
        }
        let duration = lastfm
            .duration(&key.0, &key.1)
            .await
            .map_err(|e| retryable(&e))?;
        looked_up.insert(key, duration);
        Ok(duration)
    }
}

/// Last.fm being unavailable or rate limiting pauses the import; the job
/// is retried later with backoff.
fn retryable(err: &LastFmError) -> InternalError {
    InternalError::Retryable(format!("Last.fm: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lastfm_usernames() {
        for ok in ["rj", "clara_s", "Bach-1685"] {
            assert!(valid_lastfm_user(ok), "{ok}");
        }
        for bad in ["", "a", "1abc", "has space", "way_too_long_name", "ünï"] {
            assert!(!valid_lastfm_user(bad), "{bad}");
        }
    }
}
