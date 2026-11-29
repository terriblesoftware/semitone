//! Browsing the catalog on the user's own terms: they choose what to see,
//! how to filter it and how to sort it. Nothing is suggested to them.

use crate::{
    PersonId,
    listening::ListeningTime,
    tag::{TagKind, TagName},
};

/// What is being browsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BrowseKind {
    /// Whole works (movements roll up into them).
    #[default]
    Works,
    Artists,
}

/// Whether to show what the viewer has heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Heard {
    #[default]
    Any,
    Heard,
    NotYet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BrowseSort {
    /// Alphabetical.
    #[default]
    Title,
    /// Most listened by everyone who shares their listening.
    Everyone,
    /// Most listened by the viewer.
    Mine,
}

macro_rules! named {
    ($ty:ident { $($variant:ident => $name:literal, $label:literal),+ $(,)? }) => {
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

            #[must_use]
            pub fn parse(name: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.as_str() == name)
            }
        }
    };
}

named!(BrowseKind { Works => "works", "Works", Artists => "artists", "Artists" });
named!(Heard { Any => "any", "All", Heard => "heard", "Heard by you", NotYet => "not-yet", "Not yet heard" });
named!(BrowseSort { Title => "title", "Title", Everyone => "everyone", "Everyone's listening", Mine => "mine", "Your listening" });

/// At most this many tags filter at once.
pub const MAX_TAGS: usize = 5;
/// Entries per page.
pub const PAGE_SIZE: u16 = 50;

/// A complete browse request. Invariants: at most [`MAX_TAGS`] distinct
/// tags; viewer-relative filters and sorts only when there is a viewer
/// (signed out, they quietly fall back to the defaults).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BrowseQuery {
    kind: BrowseKind,
    tags: Vec<TagName>,
    composer: Option<PersonId>,
    heard: Heard,
    sort: BrowseSort,
    page: u32,
}

impl BrowseQuery {
    #[must_use]
    pub fn new(
        kind: BrowseKind,
        tags: impl IntoIterator<Item = TagName>,
        composer: Option<PersonId>,
        heard: Heard,
        sort: BrowseSort,
        page: u32,
        signed_in: bool,
    ) -> Self {
        let mut unique = Vec::new();
        for tag in tags {
            if !unique.contains(&tag) && unique.len() < MAX_TAGS {
                unique.push(tag);
            }
        }
        Self {
            kind,
            tags: unique,
            // Composers are credited on works, so the filter applies to works.
            composer: composer.filter(|_| kind == BrowseKind::Works),
            heard: if signed_in { heard } else { Heard::Any },
            sort: if signed_in || sort != BrowseSort::Mine {
                sort
            } else {
                BrowseSort::Title
            },
            page,
        }
    }

    #[must_use]
    pub const fn kind(&self) -> BrowseKind {
        self.kind
    }

    #[must_use]
    pub fn tags(&self) -> &[TagName] {
        &self.tags
    }

    #[must_use]
    pub const fn composer(&self) -> Option<PersonId> {
        self.composer
    }

    #[must_use]
    pub const fn heard(&self) -> Heard {
        self.heard
    }

    #[must_use]
    pub const fn sort(&self) -> BrowseSort {
        self.sort
    }

    #[must_use]
    pub const fn page(&self) -> u32 {
        self.page
    }

    /// The same query on another page.
    #[must_use]
    pub fn with_page(&self, page: u32) -> Self {
        Self {
            page,
            ..self.clone()
        }
    }
}

/// One result row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowseEntry {
    pub id: i64,
    pub title: String,
    /// Composers of a work; empty for artists.
    pub credits: Vec<String>,
    pub everyone: ListeningTime,
    /// The viewer's own listening (zero when signed out).
    pub mine: ListeningTime,
}

/// A tag available as a filter, with how many entries it applies to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagFacet {
    pub name: TagName,
    pub kind: TagKind,
    pub count: u64,
}

/// A page of results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowsePage {
    pub entries: Vec<BrowseEntry>,
    /// Whether another page follows.
    pub more: bool,
    pub facets: Vec<TagFacet>,
    /// The composer filtered by, by name.
    pub composer: Option<String>,
}

/// Someone who listens to an entry, for "who listens to this".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub user: crate::account::User,
    pub time: ListeningTime,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_hold_their_invariants() {
        let tag = |n: &str| TagName::parse(n).unwrap();
        let tags = ["a", "b", "a", "c", "d", "e", "f"].map(tag);
        let query = BrowseQuery::new(
            BrowseKind::Artists,
            tags,
            Some(PersonId::from_raw(1)),
            Heard::NotYet,
            BrowseSort::Mine,
            0,
            false,
        );
        assert_eq!(query.tags().len(), MAX_TAGS);
        assert_eq!(query.composer(), None, "composer filters works only");
        assert_eq!(
            (query.heard(), query.sort()),
            (Heard::Any, BrowseSort::Title),
            "signed out"
        );
        let signed_in = BrowseQuery::new(
            BrowseKind::Works,
            [],
            None,
            Heard::NotYet,
            BrowseSort::Mine,
            2,
            true,
        );
        assert_eq!(
            (signed_in.heard(), signed_in.sort(), signed_in.page()),
            (Heard::NotYet, BrowseSort::Mine, 2)
        );
        for name in ["works", "artists"] {
            assert_eq!(BrowseKind::parse(name).unwrap().as_str(), name);
        }
        assert_eq!(Heard::parse("not-yet"), Some(Heard::NotYet));
    }
}
