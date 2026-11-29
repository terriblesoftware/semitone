//! Tags: community descriptions of works, people and recordings, decided
//! by votes.

use std::fmt;

use thiserror::Error;

use crate::{PersonId, RecordingId, WorkId};

/// A tag in canonical form: trimmed, lower case, single spaces, 1–40
/// characters of letters, digits, spaces and `-&/'`. Two spellings that
/// differ only in case or spacing are the same tag.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TagName(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("a tag is 1–40 letters, digits, spaces or - & / '")]
pub struct InvalidTagName;

impl TagName {
    pub fn parse(input: &str) -> Result<Self, InvalidTagName> {
        let name = input
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let length = name.chars().count();
        let allowed = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '-' | '&' | '/' | '\'');
        if (1..=40).contains(&length) && name.chars().all(allowed) {
            Ok(Self(name))
        } else {
            Err(InvalidTagName)
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TagName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The facet a tag belongs to when browsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TagKind {
    /// A form or genre: sonata, symphony, lied, ambient.
    Form,
    Instrument,
    /// A period or style: baroque, romantic.
    Era,
    Other,
}

impl TagKind {
    pub const ALL: [Self; 4] = [Self::Form, Self::Instrument, Self::Era, Self::Other];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Form => "form",
            Self::Instrument => "instrument",
            Self::Era => "era",
            Self::Other => "other",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Form => "Form or genre",
            Self::Instrument => "Instrument",
            Self::Era => "Era or style",
            Self::Other => "Other",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == name)
    }
}

/// What can be tagged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tagged {
    Work(WorkId),
    Person(PersonId),
    Recording(RecordingId),
}

impl Tagged {
    /// The kind as it appears in URLs; people's pages live under `artist`.
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Self::Work(_) => "work",
            Self::Person(_) => "artist",
            Self::Recording(_) => "recording",
        }
    }

    #[must_use]
    pub fn id(self) -> i64 {
        match self {
            Self::Work(id) => id.get(),
            Self::Person(id) => id.get(),
            Self::Recording(id) => id.get(),
        }
    }

    #[must_use]
    pub fn parse(kind: &str, id: i64) -> Option<Self> {
        match kind {
            "work" => Some(Self::Work(WorkId::from_raw(id))),
            "artist" => Some(Self::Person(PersonId::from_raw(id))),
            "recording" => Some(Self::Recording(RecordingId::from_raw(id))),
            _ => None,
        }
    }

    /// The three nullable target columns of a vote, exactly one set.
    #[must_use]
    pub fn columns(self) -> (Option<i64>, Option<i64>, Option<i64>) {
        match self {
            Self::Work(id) => (Some(id.get()), None, None),
            Self::Person(id) => (None, Some(id.get()), None),
            Self::Recording(id) => (None, None, Some(id.get())),
        }
    }
}

/// One user's opinion of a tag on a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Vote {
    Up,
    Down,
}

impl Vote {
    #[must_use]
    pub const fn weight(self) -> i16 {
        match self {
            Self::Up => 1,
            Self::Down => -1,
        }
    }

    #[must_use]
    pub const fn from_weight(weight: i16) -> Option<Self> {
        match weight {
            1 => Some(Self::Up),
            -1 => Some(Self::Down),
            _ => None,
        }
    }
}

/// A tag on a target, as a viewer sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedTag {
    pub name: TagName,
    pub kind: TagKind,
    pub score: i64,
    /// The viewer's own vote, if any.
    pub mine: Option<Vote>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_names_are_canonical() {
        assert_eq!(
            TagName::parse("  Historically   Informed ")
                .unwrap()
                .as_str(),
            "historically informed"
        );
        assert_eq!(
            TagName::parse("Lied").unwrap(),
            TagName::parse("lied").unwrap()
        );
        assert_eq!(
            TagName::parse("Spätromantik").unwrap().as_str(),
            "spätromantik"
        );
        assert!(TagName::parse("rock & roll").is_ok());
        for bad in ["", "   ", "<script>", "a;b", &"x".repeat(41)] {
            assert!(TagName::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn targets_round_trip_and_set_one_column() {
        for target in [
            Tagged::Work(WorkId::from_raw(1)),
            Tagged::Person(PersonId::from_raw(2)),
            Tagged::Recording(RecordingId::from_raw(3)),
        ] {
            assert_eq!(Tagged::parse(target.kind(), target.id()), Some(target));
            let (a, b, c) = target.columns();
            assert_eq!([a, b, c].iter().flatten().count(), 1);
        }
        assert_eq!(Vote::from_weight(Vote::Down.weight()), Some(Vote::Down));
    }
}
