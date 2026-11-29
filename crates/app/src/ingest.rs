//! Bringing provider items into the shared catalog.

use semitone_db::{
    Lock, Transaction,
    catalog::{self, NewSourceTrack, SourceTrackSummary},
};
use semitone_domain::{
    PersonId, RecordingId, ReleaseId,
    catalog::{
        Headline, PerformanceRole, Provider, ProviderArtist, ProviderRelease, ProviderTrack, Title,
        WorkRole,
    },
    track_title,
};
use semitone_spotify::SpotifyTrack;

use crate::{App, InternalError, jobs::Job};

impl App {
    /// The source track for a Spotify item; see [`Self::ingest_track`].
    pub(crate) async fn ingest_spotify_track(
        &self,
        track: &SpotifyTrack,
    ) -> Result<SourceTrackSummary, InternalError> {
        self.ingest_track(&provider_track(track)).await
    }

    /// The source track for a provider's item, creating it (and, if needed,
    /// its recording, work, credits and release) on first sight.
    pub(crate) async fn ingest_track(
        &self,
        track: &ProviderTrack,
    ) -> Result<SourceTrackSummary, InternalError> {
        let provider = track.provider;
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

        let release = match &track.release {
            Some(release) => Some(
                catalog::find_or_create_release(
                    &mut *tx,
                    provider,
                    &release.id,
                    &release.title,
                    release.image.as_ref(),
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
        // The same MusicBrainz recording is the same recording too.
        let known_recording = match (known_recording, track.recording_mbid) {
            (Some(known), _) => Some(known),
            (None, Some(mbid)) => catalog::recording_for_mbid(&mut *tx, mbid).await?,
            (None, None) => None,
        };
        let recording = match known_recording {
            Some(recording) => recording,
            None => create_recording(&mut tx, track, release).await?,
        };

        let id = catalog::insert_source_track(
            &mut *tx,
            &NewSourceTrack {
                provider,
                external_id: &track.id,
                title: &track.title,
                duration: track.duration,
                isrc: track.isrc.as_ref(),
                recording_mbid: track.recording_mbid,
                release,
                recording: Some(recording),
            },
        )
        .await?;
        tx.commit().await?;

        tracing::debug!(source_track = %id, title = %track.title, ?provider, "ingested new track");
        if self.musicbrainz.is_some() && (track.isrc.is_some() || track.recording_mbid.is_some()) {
            self.enqueue(Job::EnrichSourceTrack { track: id }).await?;
        }
        Ok(SourceTrackSummary {
            id,
            duration: track.duration,
        })
    }
}

/// Spotify's view of a track, in provider-neutral terms.
fn provider_track(track: &SpotifyTrack) -> ProviderTrack {
    ProviderTrack {
        provider: Provider::Spotify,
        id: track.id.clone(),
        title: track.title.clone(),
        duration: track.duration,
        isrc: track.isrc.clone(),
        recording_mbid: None,
        artists: track
            .artists
            .iter()
            .map(|a| ProviderArtist {
                id: a.id.clone(),
                name: a.name.clone(),
            })
            .collect(),
        release: track.album.as_ref().map(|a| ProviderRelease {
            id: a.id.clone(),
            title: a.title.clone(),
            image: a.image.clone(),
        }),
    }
}

/// Creates a recording (and, if needed, its work) for a track never seen
/// before.
///
/// Providers credit everyone as a flat list of "artists". Artists already
/// known as composers are credited as the work's composers (and the work is
/// headlined by them); everyone else performed the recording. The title is
/// parsed for classical structure: `Symphony No. 5, Op. 67: I. Allegro`
/// becomes a movement of the whole work, which is shared by every track of
/// the same work. Editors, or MusicBrainz enrichment, refine all of this
/// later without touching any listen.
async fn create_recording(
    tx: &mut Transaction,
    track: &ProviderTrack,
    release: Option<ReleaseId>,
) -> Result<RecordingId, InternalError> {
    let mut composers = Vec::new();
    let mut performers = Vec::new();
    for (ordinal, artist) in (0..=u8::MAX).zip(&track.artists) {
        let person =
            catalog::find_or_create_person(&mut **tx, track.provider, &artist.id, &artist.name)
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
    let people: Vec<PersonId> = composers
        .iter()
        .chain(&performers)
        .map(|&(_, p)| p)
        .collect();

    let parsed = track_title::parse(&track.title);
    let known_whole_work = match parsed.movement {
        Some(_) => catalog::find_whole_work(&mut **tx, &parsed.work, &people).await?,
        None => None,
    };
    let whole_work = if let Some(work) = known_whole_work {
        work
    } else {
        let work = catalog::insert_work(
            &mut **tx,
            &parsed.work,
            parsed.catalog_number.as_ref(),
            headline,
        )
        .await?;
        for &(ordinal, person) in &composers {
            catalog::insert_work_credit(&mut **tx, work, person, WorkRole::Composer, ordinal)
                .await?;
        }
        work
    };
    let performed = match &parsed.movement {
        None => whole_work,
        Some(movement) => {
            let known =
                catalog::find_movement(&mut **tx, whole_work, &movement.title, movement.position)
                    .await?;
            match known {
                Some(existing) => existing,
                None => {
                    catalog::insert_movement(
                        &mut **tx,
                        whole_work,
                        &movement.title,
                        movement.position,
                    )
                    .await?
                }
            }
        }
    };

    let recording =
        catalog::insert_recording(&mut **tx, performed, &track.title, Some(track.duration)).await?;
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
    // A movement track joins the performance of its work on the same
    // release: an album's movements are one performance.
    if let (Some(_), Some(release), Some(provided)) = (&parsed.movement, release, &track.release) {
        let known = catalog::performance_on_release(&mut **tx, whole_work, release).await?;
        let performance = if let Some(performance) = known {
            Some(performance)
        } else {
            catalog::insert_performance(&mut **tx, whole_work, &performance_title(track, provided))
                .await?
        };
        if let Some(performance) = performance {
            catalog::set_recording_performance(&mut **tx, recording, performance).await?;
        }
    }
    Ok(recording)
}

/// "Martha Argerich, Claudio Abbado · Prokofiev: Piano Concerto No. 3":
/// the performers, then the release.
fn performance_title(track: &ProviderTrack, release: &ProviderRelease) -> Title {
    let performers: Vec<&str> = track.artists.iter().map(|a| a.name.as_str()).collect();
    let title = if performers.is_empty() {
        release.title.as_str().to_owned()
    } else {
        format!("{} · {}", performers.join(", "), release.title)
    };
    Title::parse(&title).unwrap_or_else(|_| release.title.clone())
}
