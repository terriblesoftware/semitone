//! Loving recordings (a particular performance) and works (a piece).

use time::OffsetDateTime;

use crate::{RecordingId, WorkId};

/// What can be loved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoveTarget {
    Recording(RecordingId),
    Work(WorkId),
}

impl LoveTarget {
    /// The path segment naming the kind: `recording` or `work`.
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Self::Recording(_) => "recording",
            Self::Work(_) => "work",
        }
    }

    #[must_use]
    pub fn id(self) -> i64 {
        match self {
            Self::Recording(id) => id.get(),
            Self::Work(id) => id.get(),
        }
    }

    /// Parses a kind name and id, as [`LoveTarget::kind`] writes them.
    #[must_use]
    pub fn parse(kind: &str, id: i64) -> Option<Self> {
        match kind {
            "recording" => Some(Self::Recording(RecordingId::from_raw(id))),
            "work" => Some(Self::Work(WorkId::from_raw(id))),
            _ => None,
        }
    }
}

/// A loved entry, as a list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loved {
    pub target: LoveTarget,
    pub title: String,
    pub artists: Vec<String>,
    pub loved_at: OffsetDateTime,
}
