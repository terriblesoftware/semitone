//! Bringing provider items into the shared catalog.

use semitone_db::{
    Lock, Transaction,
    catalog::{self, NewSourceTrack, SourceTrackSummary},
};
use semitone_domain::{
    RecordingId,
    catalog::{Headline, PerformanceRole, Provider, WorkRole},
};
use semitone_spotify::SpotifyTrack;

use crate::{App, InternalError};

impl App {
    /// The source track for a Spotify item, creating it (and, if needed, its
    /// recording, work, credits and release) on first sight.
    pub(crate) async fn ingest_spotify_track(
        &self,
        track: &SpotifyTrack,
    ) -> Result<SourceTrackSummary, InternalError> {
        let provider = Provider::Spotify;
        // Fast path: almost every observation is of a known item.
        if let Some(known) = catalog::find_source_track(self.db.pool(), provider, &track.id).await?
        {
            return Ok(known);
        }

        let mut tx = self.db.begin().await?;
        tx.lock(Lock::CatalogIngest).await?;
        // Another poller may have ingested it while we waited for the lock.
        if let Some(known) = catalog::find_source_track(&mut *tx, provider, &track.id).await? {
            return Ok(known);
        }

        let release = match &track.album {
            Some(album) => Some(
                catalog::find_or_create_release(
                    &mut *tx,
                    provider,
                    &album.id,
                    &album.title,
                    album.image.as_ref(),
                )
                .await?,
            ),
            None => None,
        };

        // The same ISRC is the same recording, whichever release it is on.
        let known_recording = match &track.isrc {
            Some(isrc) => catalog::recording_for_isrc(&mut *tx, isrc).await?,
            None => None,
        };
        let recording = match known_recording {
            Some(recording) => recording,
            None => create_recording(&mut tx, track).await?,
        };

        let id = catalog::insert_source_track(
            &mut *tx,
            &NewSourceTrack {
                provider,
                external_id: &track.id,
                title: &track.title,
                duration: track.duration,
                isrc: track.isrc.as_ref(),
                release,
                recording: Some(recording),
            },
        )
        .await?;
        tx.commit().await?;

        tracing::debug!(source_track = %id, title = %track.title, "ingested new Spotify track");
        Ok(SourceTrackSummary {
            id,
            duration: track.duration,
        })
    }
}

/// Creates a work and recording for a track never seen before.
///
/// Spotify credits everyone as a flat list of "artists". Artists already
/// known as composers are credited as the work's composers (and the work is
/// headlined by them); everyone else performed the recording. Editors, or
/// MusicBrainz enrichment, refine this later without touching any listen.
async fn create_recording(
    tx: &mut Transaction,
    track: &SpotifyTrack,
) -> Result<RecordingId, InternalError> {
    let mut composers = Vec::new();
    let mut performers = Vec::new();
    for (ordinal, artist) in (0..=u8::MAX).zip(&track.artists) {
        let person =
            catalog::find_or_create_person(&mut **tx, Provider::Spotify, &artist.id, &artist.name)
                .await?;
        let side = if catalog::is_composer(&mut **tx, person).await? {
            &mut composers
        } else {
            &mut performers
        };
        side.push((ordinal, person));
    }

    let headline = if composers.is_empty() {
        Headline::Performer
    } else {
        Headline::Composer
    };
    let work = catalog::insert_work(&mut **tx, &track.title, headline).await?;
    for &(ordinal, person) in &composers {
        catalog::insert_work_credit(&mut **tx, work, person, WorkRole::Composer, ordinal).await?;
    }

    let recording =
        catalog::insert_recording(&mut **tx, work, &track.title, Some(track.duration)).await?;
    for &(ordinal, person) in &performers {
        catalog::insert_recording_credit(
            &mut **tx,
            recording,
            person,
            PerformanceRole::Primary,
            ordinal,
        )
        .await?;
    }
    Ok(recording)
}
