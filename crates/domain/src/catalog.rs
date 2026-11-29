//! The shared music catalog: who wrote and performed what.
//!
//! Two stored roles mean the same thing in every genre: a work's
//! *composers* wrote it; a recording's *performers* played or sang it.
//! "Artist" is not stored: it is the [`Headline`] role chosen per work.

use std::{fmt, str::FromStr};

use thiserror::Error;

/// Where a source track came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    Spotify,
}

impl Provider {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spotify => "spotify",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Spotify => "Spotify",
        }
    }
}

/// Which credit is a work's public face (its "artist").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Headline {
    /// Shown by composer: *Beethoven — Symphony No. 5*.
    Composer,
    /// Shown by performer: *Taylor Swift — Anti-Hero*.
    Performer,
}

/// A role on a work: someone who wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkRole {
    Composer,
    Lyricist,
    Librettist,
    Arranger,
}

/// A role on a recording: someone who performed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PerformanceRole {
    /// A main credited performer (Spotify's artist list).
    Primary,
    Featured,
    Soloist,
    Conductor,
    Ensemble,
    Choir,
}

// ---------------------------------------------------------------------------
// Text values
// ---------------------------------------------------------------------------

macro_rules! bounded_text {
    ($(#[$meta:meta])* $name:ident, $error:ident, $message:literal, $max:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(String);

        #[derive(Debug, Clone, PartialEq, Eq, Error)]
        #[error($message)]
        pub struct $error;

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
    /// The name of a person or group.
    PersonName,
    InvalidPersonName,
    "a name must be 1–300 characters with no control characters",
    300
);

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
