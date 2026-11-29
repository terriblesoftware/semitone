//! Spotify's JSON, exactly as sent, and its conversion to the model.
//!
//! Every field Spotify may omit (or has removed for development-mode apps,
//! like `popularity`) is either optional here or not read at all.

use semitone_domain::{
    catalog::{ExternalId, ImageUrl, Isrc, PersonName, Title},
    listening::ListeningTime,
};
use serde::Deserialize;

use crate::model::{
    CurrentTrack, Playback, SpotifyAlbum, SpotifyArtist, SpotifyTrack, SpotifyUser, UntrackedReason,
};

#[derive(Debug, Deserialize)]
pub(crate) struct TokenResponse {
    pub(crate) access_token: String,
    pub(crate) refresh_token: Option<String>,
    pub(crate) expires_in: i64,
}

#[derive(Debug, Deserialize)]
pub(crate) struct OAuthErrorResponse {
    pub(crate) error: String,
    pub(crate) error_description: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ApiErrorResponse {
    pub(crate) error: ApiErrorBody,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ApiErrorBody {
    pub(crate) message: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct User {
    id: String,
    display_name: Option<String>,
}

impl User {
    pub(crate) fn into_model(self) -> Option<SpotifyUser> {
        Some(SpotifyUser {
            id: ExternalId::parse(&self.id).ok()?,
            display_name: self.display_name.filter(|name| !name.trim().is_empty()),
        })
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct CurrentlyPlaying {
    progress_ms: Option<u64>,
    #[serde(default)]
    is_playing: bool,
    #[serde(rename = "currently_playing_type")]
    item_type: Option<String>,
    item: Option<Item>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Item {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    name: Option<String>,
    duration_ms: Option<u64>,
    #[serde(default)]
    is_local: bool,
    #[serde(default)]
    artists: Vec<Artist>,
    album: Option<Album>,
    external_ids: Option<ExternalIds>,
}

#[derive(Debug, Deserialize)]
struct Artist {
    id: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Album {
    id: Option<String>,
    name: Option<String>,
    #[serde(default)]
    images: Vec<Image>,
}

#[derive(Debug, Deserialize)]
struct Image {
    url: String,
    width: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct ExternalIds {
    isrc: Option<String>,
}

impl CurrentlyPlaying {
    pub(crate) fn into_model(self) -> Playback {
        let Some(item) = self.item else {
            return match self.item_type.as_deref() {
                // No item but something of another type: an ad or episode.
                Some("episode" | "ad" | "unknown") => {
                    Playback::Untracked(UntrackedReason::NotAMusicTrack)
                }
                _ => Playback::Nothing,
            };
        };
        if item.kind.as_deref().is_some_and(|kind| kind != "track") {
            return Playback::Untracked(UntrackedReason::NotAMusicTrack);
        }
        if item.is_local {
            return Playback::Untracked(UntrackedReason::LocalFile);
        }
        match item.into_track() {
            Some(track) => Playback::Track(CurrentTrack {
                progress: ListeningTime::from_millis(self.progress_ms.unwrap_or(0)),
                is_playing: self.is_playing,
                track,
            }),
            None => Playback::Untracked(UntrackedReason::Unrepresentable),
        }
    }
}

impl Item {
    pub(crate) fn into_track(self) -> Option<SpotifyTrack> {
        if self.is_local {
            return None;
        }
        Some(SpotifyTrack {
            id: ExternalId::parse(self.id.as_deref()?).ok()?,
            title: Title::parse(self.name.as_deref()?).ok()?,
            duration: ListeningTime::from_millis(self.duration_ms?),
            // Artists without an id or a usable name cannot be credited.
            artists: self
                .artists
                .into_iter()
                .filter_map(|artist| {
                    Some(SpotifyArtist {
                        id: ExternalId::parse(artist.id.as_deref()?).ok()?,
                        name: PersonName::parse(artist.name.as_deref()?).ok()?,
                    })
                })
                .collect(),
            album: self.album.and_then(Album::into_model),
            isrc: self
                .external_ids
                .and_then(|ids| ids.isrc)
                .and_then(|isrc| Isrc::parse(&isrc).ok()),
        })
    }
}

impl Album {
    fn into_model(self) -> Option<SpotifyAlbum> {
        let image = self
            .images
            .into_iter()
            .max_by_key(|image| image.width.unwrap_or(0))
            .and_then(|image| ImageUrl::parse(&image.url).ok());
        Some(SpotifyAlbum {
            id: ExternalId::parse(self.id.as_deref()?).ok()?,
            title: Title::parse(self.name.as_deref()?).ok()?,
            image,
        })
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RecentlyPlayed {
    #[serde(default)]
    items: Vec<RecentItem>,
}

#[derive(Debug, Deserialize)]
struct RecentItem {
    track: Item,
    played_at: String,
}

impl RecentlyPlayed {
    /// Representable plays, oldest first.
    pub(crate) fn into_model(self) -> Vec<crate::model::RecentPlay> {
        use time::{OffsetDateTime, format_description::well_known::Rfc3339};
        let mut plays: Vec<_> = self
            .items
            .into_iter()
            .filter_map(|item| {
                Some(crate::model::RecentPlay {
                    played_at: OffsetDateTime::parse(&item.played_at, &Rfc3339).ok()?,
                    track: item.track.into_track()?,
                })
            })
            .collect();
        plays.sort_by_key(|play| play.played_at);
        plays
    }
}
