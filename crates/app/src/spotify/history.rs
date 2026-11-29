//! Importing Spotify's "Extended streaming history" export.
//!
//! Uploading stages every stream; a background job then turns them into
//! listens, a batch at a time. The export only names tracks by id, so each
//! track not yet in the catalog is fetched from Spotify once (which also
//! brings it through normal ingestion and enrichment), and every listen is
//! judged by the same scrobble rule as live ones.
//!
//! Re-importing is safe: a listen overlapping one Spotify already has for
//! the user (from live polling or an earlier upload) is refused by the
//! database's `listens_no_overlap` constraint and counted as skipped.

use std::{collections::HashMap, time::Duration as StdDuration};

use semitone_db::{
    catalog::{self, SourceTrackSummary},
    imports::{self, ImportSummary},
    listening::{self, NewListen, Recorded},
    spotify_accounts,
};
use semitone_domain::{
    ImportId,
    account::User,
    catalog::{ExternalId, Provider},
    connection::ConnectionStatus,
    listening::{ImportStatus, ListenOrigin, ScrobbleRule, Verdict},
};
use semitone_spotify::{AccessToken, InvalidHistory, SpotifyError, parse_history};
use thiserror::Error;
use time::OffsetDateTime;

use super::TokenError;
use crate::{
    App, InternalError, SpotifyService,
    error::internal_error_conversions,
    jobs::{Job, Progress},
};

/// Entries handled per job run; the job re-queues itself until done.
const BATCH: i64 = 200;
/// Pause between track lookups, to stay well inside Spotify's quota.
const LOOKUP_SPACING: StdDuration = StdDuration::from_millis(150);
/// The largest export Semitone accepts in one import.
const MAX_ENTRIES: usize = 2_000_000;

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("Spotify is not configured on this instance")]
    NotConfigured,
    #[error("connect your Spotify account first: it is needed to look tracks up")]
    NotConnected,
    #[error("{0}")]
    Invalid(#[from] InvalidHistory),
    #[error("those files contain no music streams")]
    Empty,
    #[error("that export is too large to import at once")]
    TooLarge,
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(ImportError);

impl SpotifyService<'_> {
    /// Stages the streams in `files` (each one `Streaming_History_Audio_*.json`)
    /// and starts importing them in the background.
    pub async fn import_history(
        self,
        user: &User,
        files: &[Vec<u8>],
    ) -> Result<ImportId, ImportError> {
        if self.app.spotify.is_none() {
            return Err(ImportError::NotConfigured);
        }
        match spotify_accounts::find(self.app.db.pool(), user.id).await? {
            Some(account) if account.status == ConnectionStatus::Active => {}
            _ => return Err(ImportError::NotConnected),
        }
        let mut entries = Vec::new();
        for file in files {
            entries.extend(
                parse_history(file)?
                    .into_iter()
                    .map(|e| (e.track, e.ended_at, e.played)),
            );
            if entries.len() > MAX_ENTRIES {
                return Err(ImportError::TooLarge);
            }
        }
        if entries.is_empty() {
            return Err(ImportError::Empty);
        }
        // Oldest first, so the history fills in chronologically.
        entries.sort_by_key(|&(_, ended_at, _)| ended_at);

        let import =
            imports::create(self.app.db.pool(), user.id, Provider::Spotify, &entries).await?;
        self.app.enqueue(Job::ImportHistory { import }).await?;
        tracing::info!(user = %user.id, %import, entries = entries.len(), "Spotify history import started");
        Ok(import)
    }

    pub async fn imports(self, user: &User) -> Result<Vec<ImportSummary>, InternalError> {
        Ok(imports::for_user(self.app.db.pool(), user.id, 20).await?)
    }
}

impl App {
    /// Processes the next batch of an import.
    pub(crate) async fn run_history_import(
        &self,
        import: ImportId,
    ) -> Result<Progress, InternalError> {
        let db = self.db.pool();
        let Some((user, ImportStatus::Running)) = imports::owner(db, import).await? else {
            return Ok(Progress::Finished);
        };
        let account = spotify_accounts::find(db, user).await?;
        let (Some(spotify), Some(account)) = (
            &self.spotify,
            account.filter(|a| a.status == ConnectionStatus::Active),
        ) else {
            // Without a connection the remaining tracks cannot be looked up.
            imports::finish(db, import).await?;
            return Ok(Progress::Finished);
        };

        let entries = imports::next_entries(db, import, BATCH).await?;
        if entries.is_empty() {
            imports::finish(db, import).await?;
            tracing::info!(%import, "Spotify history import finished");
            return Ok(Progress::Finished);
        }

        let token = spotify
            .access_token(&self.db, &account, OffsetDateTime::now_utc())
            .await
            .map_err(retryable)?;
        let mut tracks: HashMap<ExternalId, Option<SourceTrackSummary>> = HashMap::new();
        for entry in entries {
            let track = if let Some(&known) = tracks.get(&entry.track) {
                known
            } else {
                let resolved = self.resolve_track(&token, &entry.track).await?;
                tracks.insert(entry.track.clone(), resolved);
                resolved
            };
            let imported = match track {
                Some(track) => {
                    self.import_entry(user, track, entry.ended_at, entry.played)
                        .await?
                }
                None => false,
            };
            imports::settle_entry(db, entry.id, imported).await?;
        }
        Ok(Progress::More)
    }

    /// The catalog's source track for a Spotify id, fetching and ingesting
    /// it if it is new. `None` for tracks Spotify no longer knows.
    async fn resolve_track(
        &self,
        token: &AccessToken,
        id: &ExternalId,
    ) -> Result<Option<SourceTrackSummary>, InternalError> {
        if let Some(known) =
            catalog::find_source_track(self.db.pool(), Provider::Spotify, id).await?
        {
            return Ok(Some(known));
        }
        let Some(spotify) = &self.spotify else {
            return Ok(None);
        };
        let fetched = spotify
            .client
            .track(token, id)
            .await
            .map_err(|e| retryable(TokenError::Spotify(e)))?;
        tokio::time::sleep(LOOKUP_SPACING).await;
        match fetched {
            Some(track) => Ok(Some(self.ingest_spotify_track(&track).await?)),
            None => Ok(None),
        }
    }

    /// Records one imported stream; returns whether it became a listen.
    async fn import_entry(
        &self,
        user: semitone_domain::UserId,
        track: SourceTrackSummary,
        ended_at: OffsetDateTime,
        played: semitone_domain::listening::ListeningTime,
    ) -> Result<bool, InternalError> {
        let Verdict::Listen { scrobbled } = ScrobbleRule::DEFAULT.judge(played, track.duration)
        else {
            return Ok(false);
        };
        let listen = NewListen {
            user,
            source_track: track.id,
            provider: Provider::Spotify,
            started_at: ended_at - played.as_elapsed(),
            ended_at,
            played,
            track_duration: track.duration,
            scrobbled,
            origin: ListenOrigin::HistoryImport,
            estimated: false,
        };
        // An overlap means Spotify already has this listen (live or from an
        // earlier upload): skipped, not an error.
        let mut conn = self.db.connection().await?;
        Ok(matches!(
            listening::record(&mut conn, &listen).await?,
            Recorded::Inserted(_)
        ))
    }
}

/// Spotify being unavailable (or rate limiting) pauses the import; the job
/// is retried later with backoff.
fn retryable(err: TokenError) -> InternalError {
    match err {
        TokenError::Spotify(SpotifyError::InvalidGrant(reason)) => {
            InternalError::Retryable(format!("Spotify access ended: {reason}"))
        }
        TokenError::Spotify(err) => InternalError::Retryable(err.to_string()),
        TokenError::Internal(err) => err,
    }
}
