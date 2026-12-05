//! Read models for browsing the shared catalog. Every figure is global:
//! listening across all users of the instance.

use time::OffsetDateTime;

use crate::{
    PersonId, ProposalId, RecordingId, SourceTrackId, WorkId,
    catalog::{ExternalId, Headline, PerformanceRole, Position, Provider, WorkRole},
    edit::MergeTarget,
    stats::Totals,
};

/// The result of looking an entity up by id. Merged entities redirect.
pub use crate::stats::WorkRef;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup<T, Id> {
    Found(T),
    MergedInto(Id),
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkCredit {
    pub person: PersonId,
    pub name: String,
    pub role: WorkRole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerformanceCredit {
    pub person: PersonId,
    pub name: String,
    pub role: PerformanceRole,
}

/// A work in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkLine {
    pub id: WorkId,
    pub title: String,
    pub catalog_number: Option<String>,
    /// Including all movements.
    pub totals: Totals,
}

/// A recording in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingLine {
    pub id: RecordingId,
    pub title: String,
    /// Who it is listed under: the work's composer or its performers,
    /// whichever the work counts listening towards.
    pub artists: Vec<String>,
    /// Who performs on it, in credit order.
    pub performers: Vec<String>,
    /// The work node it performs.
    pub work: WorkId,
    pub work_title: String,
    /// The performance this recording is grouped into, if any.
    pub performance: Option<crate::PerformanceId>,
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovementLine {
    pub id: WorkId,
    pub title: String,
    pub position: Option<Position>,
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonDetails {
    pub id: PersonId,
    pub name: String,
    pub locked: bool,
    /// Listening to everything this person headlines.
    pub totals: Totals,
    pub composed: Vec<WorkLine>,
    pub performed: Vec<RecordingLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkDetails {
    pub id: WorkId,
    pub title: String,
    pub catalog_number: Option<String>,
    pub headline: Headline,
    pub locked: bool,
    /// Enclosing works, from the root down to the direct parent.
    pub ancestors: Vec<WorkRef>,
    pub position: Option<Position>,
    pub movements: Vec<MovementLine>,
    /// Credits on this work or any enclosing work.
    pub credits: Vec<WorkCredit>,
    /// Recordings of this work and of every movement within it.
    pub recordings: Vec<RecordingLine>,
    /// Performances of this work, most listened first.
    pub performances: Vec<PerformanceLine>,
    pub totals: Totals,
}

/// A performance as a work's page lists it.
/// A performance, by id and title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerformanceRef {
    pub id: crate::PerformanceId,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerformanceLine {
    pub id: crate::PerformanceId,
    pub title: String,
    /// How many of the work's movements it has a recording of.
    pub movements: u32,
    pub totals: Totals,
}

/// A performance with its recordings, in movement order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerformanceDetails {
    pub id: crate::PerformanceId,
    pub title: String,
    pub work: WorkId,
    pub work_title: String,
    pub locked: bool,
    pub recordings: Vec<RecordingLine>,
    /// The work's movement count (zero for a single-movement work).
    pub movement_count: u32,
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLine {
    pub id: SourceTrackId,
    pub provider: Provider,
    pub external_id: ExternalId,
    pub title: String,
    pub release: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingDetails {
    pub id: RecordingId,
    pub title: String,
    pub work: WorkId,
    pub work_title: String,
    /// The whole work, when `work` is a movement of it: (id, title).
    pub whole_work: Option<WorkRef>,
    pub locked: bool,
    pub credits: Vec<PerformanceCredit>,
    pub sources: Vec<SourceLine>,
    /// The performance it is grouped into: (id, title).
    pub performance: Option<PerformanceRef>,
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonLine {
    pub id: PersonId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResults {
    pub persons: Vec<PersonLine>,
    pub works: Vec<WorkLine>,
    pub recordings: Vec<RecordingLine>,
}

impl SearchResults {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.persons.is_empty() && self.works.is_empty() && self.recordings.is_empty()
    }
}

/// A provider item no recording claims yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmatchedTrack {
    pub id: SourceTrackId,
    pub provider: Provider,
    pub title: String,
    pub first_seen_at: OffsetDateTime,
}

/// An open request to merge two entities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeProposal {
    pub id: ProposalId,
    pub target: MergeTarget,
    pub author: Option<String>,
    pub reason: Option<String>,
    pub created_at: OffsetDateTime,
}

/// A search query: trimmed, 2–100 characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    text: String,
    /// `text` as an ILIKE substring pattern, wildcards escaped.
    pattern: String,
}

impl SearchQuery {
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let text = input.trim();
        if !(2..=100).contains(&text.chars().count()) {
            return None;
        }
        let escaped: String = text
            .chars()
            .flat_map(|c| match c {
                '\\' | '%' | '_' => vec!['\\', c],
                c => vec![c],
            })
            .collect();
        Some(Self {
            text: text.to_owned(),
            pattern: format!("%{escaped}%"),
        })
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The query as a case-insensitive `LIKE` substring pattern.
    #[must_use]
    pub fn like_pattern(&self) -> &str {
        &self.pattern
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_queries_escape_wildcards() {
        let q = SearchQuery::parse("  100%_fun\\ ").unwrap();
        assert_eq!(q.as_str(), "100%_fun\\");
        assert_eq!(q.like_pattern(), "%100\\%\\_fun\\\\%");
        assert_eq!(SearchQuery::parse("a"), None);
        assert_eq!(SearchQuery::parse(&"x".repeat(101)), None);
    }
}
