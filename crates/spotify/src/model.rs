//! What the client returns, in domain terms.

use std::fmt;

use semitone_domain::{
    catalog::{ExternalId, ImageUrl, Isrc, PersonName, Title},
    listening::ListeningTime,
};
use time::Duration;

macro_rules! bearer_secret {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq)]
        pub struct $name(String);

        impl $name {
            /// Wraps a token (e.g. one just decrypted from storage).
            #[must_use]
            pub fn new(token: String) -> Self {
                Self(token)
            }

            /// The raw token, for sealing at rest. Never log it.
            #[must_use]
            pub fn expose(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "([redacted])"))
            }
        }
    };
}

bearer_secret!(
    /// A short-lived token authorising API calls for one user.
    AccessToken
);

bearer_secret!(
    /// A long-lived token for obtaining new access tokens.
    RefreshToken
);

/// The result of exchanging an authorization code or refreshing.
#[derive(Debug, Clone)]
pub struct TokenGrant {
    pub access: AccessToken,
    /// Spotify may rotate the refresh token; when absent, keep the old one.
    pub refresh: Option<RefreshToken>,
    pub expires_in: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyUser {
    pub id: ExternalId,
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyArtist {
    pub id: ExternalId,
    pub name: PersonName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyAlbum {
    pub id: ExternalId,
    pub title: Title,
    /// The largest available cover image.
    pub image: Option<ImageUrl>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyTrack {
    pub id: ExternalId,
    pub title: Title,
    pub duration: ListeningTime,
    /// Credited artists in Spotify's order (first is the main artist).
    pub artists: Vec<SpotifyArtist>,
    pub album: Option<SpotifyAlbum>,
    pub isrc: Option<Isrc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentTrack {
    pub track: SpotifyTrack,
    pub progress: ListeningTime,
    pub is_playing: bool,
}

/// Why something playing is not tracked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UntrackedReason {
    /// A podcast episode, advertisement or unknown item type.
    NotAMusicTrack,
    /// A file from the user's device, with no Spotify identity.
    LocalFile,
    /// The track's data could not be represented (missing id, bad title...).
    Unrepresentable,
}

/// What the user's player is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Playback {
    /// Nothing is playing (or the player is inactive).
    Nothing,
    /// A music track is loaded, playing or paused.
    Track(CurrentTrack),
    /// Something is playing that Semitone does not track.
    Untracked(UntrackedReason),
}

/// A track the user finished playing, from their recently-played list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentPlay {
    pub track: SpotifyTrack,
    /// When it was played (Spotify reports the end of playback).
    pub played_at: time::OffsetDateTime,
}
