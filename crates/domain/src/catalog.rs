//! The shared music catalog: who wrote and performed what.
//!
//! Two stored roles mean the same thing in every genre: a work's
//! *composers* wrote it; a recording's *performers* played or sang it.
//! "Artist" is not stored: it is the [`Headline`] role chosen per work.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Where a source track came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    Spotify,
    /// Submitted through the API by another player.
    Submission,
    /// A Jellyfin server (including Finamp and other Jellyfin clients).
    Jellyfin,
}

impl Provider {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spotify => "spotify",
            Self::Submission => "submission",
            Self::Jellyfin => "jellyfin",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Spotify => "Spotify",
            Self::Submission => "Submitted",
            Self::Jellyfin => "Jellyfin",
        }
    }

    /// A public link to an item at this provider, if it has one.
    #[must_use]
    pub fn item_url(self, id: &ExternalId) -> Option<String> {
        match self {
            Self::Spotify => Some(format!("https://open.spotify.com/track/{id}")),
            Self::Submission | Self::Jellyfin => None,
        }
    }
}

/// A track as any provider describes it: the input to catalog ingestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderTrack {
    pub provider: Provider,
    pub id: ExternalId,
    pub title: Title,
    pub duration: crate::listening::ListeningTime,
    pub isrc: Option<Isrc>,
    /// The MusicBrainz recording, when the provider knows it.
    pub recording_mbid: Option<Mbid>,
    /// Credited artists in the provider's order.
    pub artists: Vec<ProviderArtist>,
    pub release: Option<ProviderRelease>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderArtist {
    pub id: ExternalId,
    pub name: PersonName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRelease {
    pub id: ExternalId,
    pub title: Title,
    pub image: Option<ImageUrl>,
}

/// Which credit is a work's public face (its "artist"). Performer by
/// default; works by known composers are promoted to composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Headline {
    /// Shown by composer: *Beethoven — Symphony No. 5*.
    Composer,
    /// Shown by performer: *Taylor Swift — Anti-Hero*.
    #[default]
    Performer,
}

/// A role on a work: someone who wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkRole {
    Composer,
    Lyricist,
    Librettist,
    Arranger,
}

/// A role on a recording: someone who performed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceRole {
    /// A main credited performer (Spotify's artist list).
    Primary,
    Featured,
    Soloist,
    Conductor,
    Ensemble,
    Choir,
}

/// Stable machine names and human labels for the closed sets above.
macro_rules! named_variants {
    ($ty:ident { $($variant:ident => ($name:literal, $label:literal)),+ $(,)? }) => {
        impl $ty {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }

            #[must_use]
            pub const fn label(self) -> &'static str {
                match self { $(Self::$variant => $label),+ }
            }
        }

        impl FromStr for $ty {
            type Err = UnknownVariant;

            fn from_str(s: &str) -> Result<Self, UnknownVariant> {
                Self::ALL.iter().copied().find(|v| v.as_str() == s).ok_or(UnknownVariant)
            }
        }

        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.label())
            }
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("unknown value")]
pub struct UnknownVariant;

named_variants!(Headline {
    Composer => ("composer", "Composer"),
    Performer => ("performer", "Performer"),
});

named_variants!(WorkRole {
    Composer => ("composer", "Composer"),
    Lyricist => ("lyricist", "Lyricist"),
    Librettist => ("librettist", "Librettist"),
    Arranger => ("arranger", "Arranger"),
});

named_variants!(PerformanceRole {
    Primary => ("primary", "Performer"),
    Featured => ("featured", "Featured"),
    Soloist => ("soloist", "Soloist"),
    Conductor => ("conductor", "Conductor"),
    Ensemble => ("ensemble", "Ensemble"),
    Choir => ("choir", "Choir"),
});

// ---------------------------------------------------------------------------
// Text values
// ---------------------------------------------------------------------------

macro_rules! bounded_text {
    ($(#[$meta:meta])* $name:ident, $error:ident, $message:literal, $max:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        #[derive(Debug, Clone, PartialEq, Eq, Error)]
        #[error($message)]
        pub struct $error;

        impl TryFrom<String> for $name {
            type Error = $error;

            fn try_from(value: String) -> Result<Self, $error> {
                Self::parse(&value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl $name {
            pub const MAX_CHARS: usize = $max;

            /// Parses, trimming surrounding whitespace.
            pub fn parse(input: &str) -> Result<Self, $error> {
                let trimmed = input.trim();
                let valid = !trimmed.is_empty()
                    && trimmed.chars().count() <= Self::MAX_CHARS
                    && !trimmed.chars().any(char::is_control);
                valid.then(|| Self(trimmed.to_owned())).ok_or($error)
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

bounded_text!(
    /// The title of a work, recording or release.
    Title,
    InvalidTitle,
    "a title must be 1–500 characters with no control characters",
    500
);

bounded_text!(
    /// A catalogue designation identifying a work within a composer's
    /// output, e.g. `BWV 988`, `Op. 67`, `K. 525`.
    CatalogNumber,
    InvalidCatalogNumber,
    "a catalog number must be 1–64 characters with no control characters",
    64
);

bounded_text!(
    /// The name of a person or group.
    PersonName,
    InvalidPersonName,
    "a name must be 1–300 characters with no control characters",
    300
);

/// Where a movement sits: under which whole work, and at which position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Placement {
    pub parent: crate::WorkId,
    /// 1-based order among the parent's movements.
    pub position: Position,
}

/// A 1-based position among siblings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct Position(u16);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a position must be at least 1")]
pub struct InvalidPosition;

impl Position {
    pub const FIRST: Self = Self(1);

    pub fn new(position: u16) -> Result<Self, InvalidPosition> {
        (position >= 1)
            .then_some(Self(position))
            .ok_or(InvalidPosition)
    }

    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }
}

impl TryFrom<u16> for Position {
    type Error = InvalidPosition;

    fn try_from(value: u16) -> Result<Self, InvalidPosition> {
        Self::new(value)
    }
}

impl From<Position> for u16 {
    fn from(position: Position) -> Self {
        position.0
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A provider's identifier for an item, e.g. a Spotify track id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ExternalId(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("an external id must be 1–255 printable ASCII characters")]
pub struct InvalidExternalId;

impl ExternalId {
    pub fn parse(input: &str) -> Result<Self, InvalidExternalId> {
        let valid = (1..=255).contains(&input.len()) && input.bytes().all(|b| b.is_ascii_graphic());
        valid
            .then(|| Self(input.to_owned()))
            .ok_or(InvalidExternalId)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ExternalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An `https` URL of an image (e.g. cover art), safe to embed in pages.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageUrl(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("an image URL must be an https URL without whitespace")]
pub struct InvalidImageUrl;

impl ImageUrl {
    pub fn parse(input: &str) -> Result<Self, InvalidImageUrl> {
        let valid = input.len() > "https://".len()
            && input.len() <= 2048
            && input.starts_with("https://")
            && !input
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>'));
        valid.then(|| Self(input.to_owned())).ok_or(InvalidImageUrl)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A MusicBrainz identifier (MBID): the UUID of an entity in MusicBrainz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Mbid(uuid::Uuid);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("not a valid MusicBrainz identifier")]
pub struct InvalidMbid;

impl Mbid {
    pub fn parse(input: &str) -> Result<Self, InvalidMbid> {
        uuid::Uuid::parse_str(input.trim())
            .map(Self)
            .map_err(|_| InvalidMbid)
    }

    #[must_use]
    pub const fn from_uuid(uuid: uuid::Uuid) -> Self {
        Self(uuid)
    }

    #[must_use]
    pub const fn as_uuid(self) -> uuid::Uuid {
        self.0
    }
}

impl fmt::Display for Mbid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.hyphenated().fmt(f)
    }
}

/// An International Standard Recording Code, e.g. `GBUM71029604`:
/// country (2 letters), registrant (3 alphanumerics), year (2 digits),
/// designation (5 digits). Stored normalised: uppercase, no hyphens.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Isrc(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("not a valid ISRC")]
pub struct InvalidIsrc;

impl Isrc {
    pub fn parse(input: &str) -> Result<Self, InvalidIsrc> {
        let code: String = input
            .trim()
            .chars()
            .filter(|&c| c != '-')
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let bytes = code.as_bytes();
        let valid = bytes.len() == 12
            && bytes[..2].iter().all(u8::is_ascii_uppercase)
            && bytes[2..5].iter().all(u8::is_ascii_alphanumeric)
            && bytes[5..].iter().all(u8::is_ascii_digit);
        valid.then_some(Self(code)).ok_or(InvalidIsrc)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Isrc {
    type Err = InvalidIsrc;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for Isrc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_variants_round_trip() {
        for role in PerformanceRole::ALL {
            assert_eq!(role.as_str().parse(), Ok(*role));
        }
        assert_eq!("composer".parse(), Ok(Headline::Composer));
        assert!("drummer".parse::<WorkRole>().is_err());
    }

    #[test]
    fn titles_are_trimmed_and_bounded() {
        assert_eq!(
            Title::parse("  Symphony No. 5 ").unwrap().as_str(),
            "Symphony No. 5"
        );
        assert_eq!(Title::parse("   "), Err(InvalidTitle));
        assert_eq!(Title::parse(&"a".repeat(501)), Err(InvalidTitle));
        assert_eq!(Title::parse("a\u{0}b"), Err(InvalidTitle));
    }

    #[test]
    fn isrcs_are_normalised() {
        assert_eq!(
            Isrc::parse("gb-um7-10-29604").unwrap().as_str(),
            "GBUM71029604"
        );
        for bad in [
            "",
            "GBUM7102960",
            "1BUM71029604",
            "GBUM7102960X",
            "GB?M71029604",
        ] {
            assert_eq!(Isrc::parse(bad), Err(InvalidIsrc), "{bad:?}");
        }
    }

    #[test]
    fn image_urls_must_be_https() {
        assert!(ImageUrl::parse("https://i.scdn.co/image/ab67616d0000b273").is_ok());
        for bad in [
            "http://i.scdn.co/x",
            "https://",
            "javascript:alert(1)",
            "https://a b",
            "https://a\"onerror",
        ] {
            assert!(ImageUrl::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn external_ids_are_printable_ascii() {
        assert!(ExternalId::parse("4uLU6hMCjMI75M1A2tKUQC").is_ok());
        assert!(ExternalId::parse("").is_err());
        assert!(ExternalId::parse("has space").is_err());
    }
}
