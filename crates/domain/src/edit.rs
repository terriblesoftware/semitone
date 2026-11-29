//! Typed, reversible catalog edits: the unit of wiki-style curation.
//!
//! Every reversible edit is a **compare-and-set**: it records the value it
//! expects to replace (`from`) and the value it sets (`to`). Applying it
//! fails with a conflict if the current value is no longer `from`, so
//! concurrent editors never silently overwrite each other. The inverse of
//! such an edit is the same operation with `from` and `to` swapped, which
//! makes reverting just another edit, with the same conflict detection.
//!
//! Edits are stored as JSON in the edit history. Their serialised form is a
//! persistence format: add variants and optional fields freely, but never
//! rename or remove existing ones.

use std::{collections::BTreeSet, fmt};

use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};

use crate::{
    EditId, PerformanceId, PersonId, RecordingId, ReleaseId, SourceTrackId, UserId, WorkId,
    account::{Permission, Role, User, Username},
    catalog::{
        CatalogNumber, Headline, Mbid, PerformanceRole, PersonName, Placement, Title, WorkRole,
    },
};

/// The kinds of catalog entity that edits touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Person,
    Work,
    Recording,
    Release,
    SourceTrack,
    Performance,
}

/// A reference to one catalog entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum EntityRef {
    Person(PersonId),
    Work(WorkId),
    Recording(RecordingId),
    Release(ReleaseId),
    SourceTrack(SourceTrackId),
    Performance(PerformanceId),
}

impl EntityRef {
    #[must_use]
    pub const fn kind(self) -> EntityKind {
        match self {
            Self::Person(_) => EntityKind::Person,
            Self::Work(_) => EntityKind::Work,
            Self::Recording(_) => EntityKind::Recording,
            Self::Release(_) => EntityKind::Release,
            Self::SourceTrack(_) => EntityKind::SourceTrack,
            Self::Performance(_) => EntityKind::Performance,
        }
    }

    #[must_use]
    pub const fn raw_id(self) -> i64 {
        match self {
            Self::Person(id) => id.get(),
            Self::Work(id) => id.get(),
            Self::Recording(id) => id.get(),
            Self::Release(id) => id.get(),
            Self::SourceTrack(id) => id.get(),
            Self::Performance(id) => id.get(),
        }
    }
}

/// Entities that can be merged into another of their kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MergeTarget {
    Persons {
        from: PersonId,
        into: PersonId,
    },
    Works {
        from: WorkId,
        into: WorkId,
    },
    Recordings {
        from: RecordingId,
        into: RecordingId,
    },
}

impl MergeTarget {
    #[must_use]
    pub const fn entities(self) -> [EntityRef; 2] {
        match self {
            Self::Persons { from, into } => [EntityRef::Person(from), EntityRef::Person(into)],
            Self::Works { from, into } => [EntityRef::Work(from), EntityRef::Work(into)],
            Self::Recordings { from, into } => {
                [EntityRef::Recording(from), EntityRef::Recording(into)]
            }
        }
    }

    /// Whether this merges something into itself (never allowed).
    #[must_use]
    pub fn is_reflexive(self) -> bool {
        let [from, into] = self.entities();
        from == into
    }
}

/// One change to the shared catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum CatalogEdit {
    RenamePerson {
        person: PersonId,
        from: PersonName,
        to: PersonName,
    },
    RenameWork {
        work: WorkId,
        from: Title,
        to: Title,
    },
    SetCatalogNumber {
        work: WorkId,
        from: Option<CatalogNumber>,
        to: Option<CatalogNumber>,
    },
    SetHeadline {
        work: WorkId,
        from: Headline,
        to: Headline,
    },
    /// Makes a work a movement of another (or a whole work again).
    SetPlacement {
        work: WorkId,
        from: Option<Placement>,
        to: Option<Placement>,
    },
    /// Adds (`present: true`) or removes a credit on a work.
    SetWorkCredit {
        work: WorkId,
        person: PersonId,
        role: WorkRole,
        present: bool,
    },
    /// Adds (`present: true`) or removes a credit on a recording.
    SetRecordingCredit {
        recording: RecordingId,
        person: PersonId,
        role: PerformanceRole,
        present: bool,
    },
    RenameRecording {
        recording: RecordingId,
        from: Title,
        to: Title,
    },
    /// Reassigns a recording to another work node (whole work or movement).
    MoveRecording {
        recording: RecordingId,
        from: WorkId,
        to: WorkId,
    },
    /// Matches a provider item to a recording (or unmatches it).
    MatchSourceTrack {
        track: SourceTrackId,
        from: Option<RecordingId>,
        to: Option<RecordingId>,
    },
    SetLocked {
        entity: EntityRef,
        locked: bool,
    },
    /// Links (or unlinks) an entity to its MusicBrainz counterpart.
    LinkMusicBrainz {
        entity: EntityRef,
        from: Option<Mbid>,
        to: Option<Mbid>,
    },
    /// Creates a new work. Not reversible (merge it away instead).
    CreateWork {
        work: WorkId,
        title: Title,
        headline: Headline,
    },
    /// Creates a performance of a work. Not reversible (regroup its
    /// recordings instead; empty performances are not shown).
    CreatePerformance {
        performance: PerformanceId,
        work: WorkId,
        title: Title,
    },
    RenamePerformance {
        performance: PerformanceId,
        from: Title,
        to: Title,
    },
    /// Groups a recording into a performance (or ungroups it).
    SetPerformance {
        recording: RecordingId,
        from: Option<PerformanceId>,
        to: Option<PerformanceId>,
    },
    /// Merges one entity into another, which absorbs every reference to it;
    /// the merged entity remains only as a redirect. Not reversible yet.
    Merge(MergeTarget),
}

impl CatalogEdit {
    /// The edit that undoes this one, if any.
    #[must_use]
    pub fn inverse(&self) -> Option<Self> {
        Some(match self.clone() {
            Self::SetWorkCredit {
                work,
                person,
                role,
                present,
            } => Self::SetWorkCredit {
                work,
                person,
                role,
                present: !present,
            },
            Self::SetRecordingCredit {
                recording,
                person,
                role,
                present,
            } => Self::SetRecordingCredit {
                recording,
                person,
                role,
                present: !present,
            },
            Self::SetLocked { entity, locked } => Self::SetLocked {
                entity,
                locked: !locked,
            },
            Self::CreateWork { .. } | Self::CreatePerformance { .. } | Self::Merge(_) => {
                return None;
            }
            compare_and_set => compare_and_set.swapped(),
        })
    }

    /// A compare-and-set edit with `from` and `to` exchanged: its inverse.
    /// Only called for compare-and-set variants.
    fn swapped(self) -> Self {
        match self {
            Self::RenamePerson { person, from, to } => Self::RenamePerson {
                person,
                from: to,
                to: from,
            },
            Self::RenameWork { work, from, to } => Self::RenameWork {
                work,
                from: to,
                to: from,
            },
            Self::SetCatalogNumber { work, from, to } => Self::SetCatalogNumber {
                work,
                from: to,
                to: from,
            },
            Self::SetHeadline { work, from, to } => Self::SetHeadline {
                work,
                from: to,
                to: from,
            },
            Self::SetPlacement { work, from, to } => Self::SetPlacement {
                work,
                from: to,
                to: from,
            },
            Self::RenameRecording {
                recording,
                from,
                to,
            } => Self::RenameRecording {
                recording,
                from: to,
                to: from,
            },
            Self::MoveRecording {
                recording,
                from,
                to,
            } => Self::MoveRecording {
                recording,
                from: to,
                to: from,
            },
            Self::MatchSourceTrack { track, from, to } => Self::MatchSourceTrack {
                track,
                from: to,
                to: from,
            },
            Self::LinkMusicBrainz { entity, from, to } => Self::LinkMusicBrainz {
                entity,
                from: to,
                to: from,
            },
            Self::RenamePerformance {
                performance,
                from,
                to,
            } => Self::RenamePerformance {
                performance,
                from: to,
                to: from,
            },
            Self::SetPerformance {
                recording,
                from,
                to,
            } => Self::SetPerformance {
                recording,
                from: to,
                to: from,
            },
            other => other,
        }
    }

    /// The set of entities this edit touches (for history and lock checks).
    #[must_use]
    pub fn entities(&self) -> BTreeSet<EntityRef> {
        match *self {
            Self::RenamePerson { person, .. } => BTreeSet::from([EntityRef::Person(person)]),
            Self::RenameWork { work, .. }
            | Self::SetCatalogNumber { work, .. }
            | Self::SetHeadline { work, .. }
            | Self::CreateWork { work, .. } => BTreeSet::from([EntityRef::Work(work)]),
            Self::SetPlacement {
                work,
                ref from,
                ref to,
            } => std::iter::once(work)
                .chain(
                    [from, to]
                        .into_iter()
                        .flatten()
                        .map(|placement| placement.parent),
                )
                .map(EntityRef::Work)
                .collect(),
            Self::SetWorkCredit { work, person, .. } => {
                BTreeSet::from([EntityRef::Work(work), EntityRef::Person(person)])
            }
            Self::SetRecordingCredit {
                recording, person, ..
            } => BTreeSet::from([EntityRef::Recording(recording), EntityRef::Person(person)]),
            Self::RenameRecording { recording, .. } => {
                BTreeSet::from([EntityRef::Recording(recording)])
            }
            Self::MoveRecording {
                recording,
                from,
                to,
            } => BTreeSet::from([
                EntityRef::Recording(recording),
                EntityRef::Work(from),
                EntityRef::Work(to),
            ]),
            Self::MatchSourceTrack { track, from, to } => {
                std::iter::once(EntityRef::SourceTrack(track))
                    .chain([from, to].into_iter().flatten().map(EntityRef::Recording))
                    .collect()
            }
            Self::SetLocked { entity, .. } | Self::LinkMusicBrainz { entity, .. } => {
                BTreeSet::from([entity])
            }
            Self::Merge(target) => target.entities().into_iter().collect(),
            Self::CreatePerformance {
                performance, work, ..
            } => BTreeSet::from([EntityRef::Performance(performance), EntityRef::Work(work)]),
            Self::RenamePerformance { performance, .. } => {
                BTreeSet::from([EntityRef::Performance(performance)])
            }
            Self::SetPerformance {
                recording,
                from,
                to,
            } => std::iter::once(EntityRef::Recording(recording))
                .chain([from, to].into_iter().flatten().map(EntityRef::Performance))
                .collect(),
        }
    }

    /// The permission an actor needs for this edit, given whether any entity
    /// it touches is locked. Ordinary edits are open to every user
    /// (wiki-style); restructuring, and anything touching a locked entity,
    /// needs an editor.
    #[must_use]
    pub fn required_permission(&self, touches_locked: bool) -> Permission {
        match self {
            Self::Merge(_) | Self::SetLocked { .. } => Permission::RestructureCatalog,
            _ if touches_locked => Permission::RestructureCatalog,
            _ => Permission::EditCatalog,
        }
    }

    /// Whether the edit is a no-op (and so not worth recording).
    #[must_use]
    pub fn is_noop(&self) -> bool {
        match self {
            Self::RenamePerson { from, to, .. } => from == to,
            Self::RenameWork { from, to, .. }
            | Self::RenameRecording { from, to, .. }
            | Self::RenamePerformance { from, to, .. } => from == to,
            Self::SetPerformance { from, to, .. } => from == to,
            Self::SetCatalogNumber { from, to, .. } => from == to,
            Self::SetHeadline { from, to, .. } => from == to,
            Self::SetPlacement { from, to, .. } => from == to,
            Self::MoveRecording { from, to, .. } => from == to,
            Self::MatchSourceTrack { from, to, .. } => from == to,
            Self::LinkMusicBrainz { from, to, .. } => from == to,
            Self::Merge(target) => target.is_reflexive(),
            Self::SetWorkCredit { .. }
            | Self::SetRecordingCredit { .. }
            | Self::SetLocked { .. }
            | Self::CreateWork { .. }
            | Self::CreatePerformance { .. } => false,
        }
    }
}

/// A one-line description for history lists.
impl fmt::Display for CatalogEdit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn or_none<T: fmt::Display>(value: Option<&T>) -> String {
            value.map_or_else(|| "none".to_owned(), ToString::to_string)
        }
        match self {
            Self::RenamePerson { from, to, .. } => write!(f, "Renamed person “{from}” to “{to}”"),
            Self::RenameWork { from, to, .. } => write!(f, "Renamed work “{from}” to “{to}”"),
            Self::SetCatalogNumber { from, to, .. } => {
                write!(
                    f,
                    "Changed catalog number from {} to {}",
                    or_none(from.as_ref()),
                    or_none(to.as_ref())
                )
            }
            Self::SetHeadline { to, .. } => write!(
                f,
                "Headlined work by {}",
                match to {
                    Headline::Composer => "composer",
                    Headline::Performer => "performer",
                }
            ),
            Self::SetPlacement { to: Some(to), .. } => {
                write!(
                    f,
                    "Made work movement {} of work #{}",
                    to.position, to.parent
                )
            }
            Self::SetPlacement { to: None, .. } => write!(f, "Made work a whole work"),
            Self::SetWorkCredit {
                role,
                present: true,
                ..
            } => write!(f, "Credited {} on work", role.as_str()),
            Self::SetWorkCredit {
                role,
                present: false,
                ..
            } => write!(f, "Removed {} credit from work", role.as_str()),
            Self::SetRecordingCredit {
                role,
                present: true,
                ..
            } => write!(f, "Credited {} on recording", role.as_str()),
            Self::SetRecordingCredit {
                role,
                present: false,
                ..
            } => {
                write!(f, "Removed {} credit from recording", role.as_str())
            }
            Self::RenameRecording { from, to, .. } => {
                write!(f, "Renamed recording “{from}” to “{to}”")
            }
            Self::MoveRecording { to, .. } => write!(f, "Moved recording to work #{to}"),
            Self::MatchSourceTrack { to: Some(to), .. } => {
                write!(f, "Matched track to recording #{to}")
            }
            Self::MatchSourceTrack { to: None, .. } => write!(f, "Unmatched track"),
            Self::SetLocked { locked: true, .. } => write!(f, "Locked"),
            Self::SetLocked { locked: false, .. } => write!(f, "Unlocked"),
            Self::LinkMusicBrainz { to: Some(mbid), .. } => {
                write!(f, "Linked to MusicBrainz {mbid}")
            }
            Self::LinkMusicBrainz { to: None, .. } => write!(f, "Unlinked from MusicBrainz"),
            Self::CreateWork { title, .. } => write!(f, "Created work “{title}”"),
            Self::CreatePerformance { title, .. } => write!(f, "Created performance “{title}”"),
            Self::RenamePerformance { from, to, .. } => {
                write!(f, "Renamed performance “{from}” to “{to}”")
            }
            Self::SetPerformance { to: Some(to), .. } => {
                write!(f, "Grouped recording into performance #{to}")
            }
            Self::SetPerformance { to: None, .. } => {
                write!(f, "Ungrouped recording from its performance")
            }
            Self::Merge(MergeTarget::Persons { from, into }) => {
                write!(f, "Merged person #{from} into #{into}")
            }
            Self::Merge(MergeTarget::Works { from, into }) => {
                write!(f, "Merged work #{from} into #{into}")
            }
            Self::Merge(MergeTarget::Recordings { from, into }) => {
                write!(f, "Merged recording #{from} into #{into}")
            }
        }
    }
}

/// Why an edit was made: an optional note from the editor, 1–1000
/// characters, shown in the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditReason(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a reason must be at most 1000 characters")]
pub struct InvalidEditReason;

impl EditReason {
    pub const MAX_CHARS: usize = 1000;

    /// Parses a reason; blank input means no reason.
    pub fn parse(input: &str) -> Result<Option<Self>, InvalidEditReason> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            Ok(None)
        } else if trimmed.chars().count() > Self::MAX_CHARS {
            Err(InvalidEditReason)
        } else {
            Ok(Some(Self(trimmed.to_owned())))
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EditReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Who or what made an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EditSource {
    User,
    /// Automated enrichment from MusicBrainz.
    MusicBrainz,
}

/// Who made an edit, as history lists show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditAuthor {
    User {
        id: UserId,
        username: Username,
    },
    /// The account has since been deleted.
    DeletedUser,
    MusicBrainz,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditRecord {
    pub id: EditId,
    pub author: EditAuthor,
    pub edit: CatalogEdit,
    pub revertible: bool,
    pub reason: Option<String>,
    pub reverts: Option<EditId>,
    pub reverted_by: Option<EditId>,
    pub created_at: OffsetDateTime,
}

/// The status of a merge proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProposalStatus {
    Open,
    Accepted,
    Rejected,
}

/// How many edits an account may make per hour. Young accounts get a small
/// allowance to limit vandalism; editors and admins are trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditQuota {
    /// Accounts younger than this are "new".
    pub probation: Duration,
    pub new_account_hourly: u32,
    pub hourly: u32,
}

impl EditQuota {
    pub const DEFAULT: Self = Self {
        probation: Duration::days(7),
        new_account_hourly: 30,
        hourly: 300,
    };

    /// Whether `user`, who made `recent` edits in the past hour, may edit now.
    #[must_use]
    pub fn allows(&self, user: &User, recent: u32, now: OffsetDateTime) -> bool {
        if user.role >= Role::Editor {
            return true;
        }
        let limit = if now - user.created_at < self.probation {
            self.new_account_hourly
        } else {
            self.hourly
        };
        recent < limit
    }
}

impl Default for EditQuota {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        UserId,
        account::{AccountStatus, Username},
        catalog::Position,
    };

    fn work(id: i64) -> WorkId {
        WorkId::from_raw(id)
    }

    fn title(s: &str) -> Title {
        Title::parse(s).unwrap()
    }

    fn reversible_edits() -> Vec<CatalogEdit> {
        let placement = Placement {
            parent: work(1),
            position: Position::new(2).unwrap(),
        };
        vec![
            CatalogEdit::RenameWork {
                work: work(2),
                from: title("Aria"),
                to: title("Aria da capo"),
            },
            CatalogEdit::SetCatalogNumber {
                work: work(1),
                from: None,
                to: Some(CatalogNumber::parse("BWV 988").unwrap()),
            },
            CatalogEdit::SetHeadline {
                work: work(1),
                from: Headline::Performer,
                to: Headline::Composer,
            },
            CatalogEdit::SetPlacement {
                work: work(2),
                from: None,
                to: Some(placement),
            },
            CatalogEdit::SetWorkCredit {
                work: work(1),
                person: PersonId::from_raw(5),
                role: WorkRole::Composer,
                present: true,
            },
            CatalogEdit::MoveRecording {
                recording: RecordingId::from_raw(3),
                from: work(1),
                to: work(2),
            },
            CatalogEdit::MatchSourceTrack {
                track: SourceTrackId::from_raw(9),
                from: None,
                to: Some(RecordingId::from_raw(3)),
            },
            CatalogEdit::SetLocked {
                entity: EntityRef::Work(work(1)),
                locked: true,
            },
        ]
    }

    #[test]
    fn inverses_are_involutions() {
        for edit in reversible_edits() {
            let inverse = edit.inverse().expect("reversible");
            assert_ne!(inverse, edit, "{edit:?}");
            assert_eq!(inverse.inverse().as_ref(), Some(&edit));
            assert_eq!(inverse.entities(), edit.entities());
        }
    }

    #[test]
    fn creation_and_merges_are_not_reversible() {
        assert_eq!(
            CatalogEdit::CreateWork {
                work: work(1),
                title: title("Mass"),
                headline: Headline::Composer
            }
            .inverse(),
            None
        );
        assert_eq!(
            CatalogEdit::Merge(MergeTarget::Works {
                from: work(1),
                into: work(2)
            })
            .inverse(),
            None
        );
    }

    #[test]
    fn edits_round_trip_through_json() {
        for edit in reversible_edits() {
            let json = serde_json::to_value(&edit).unwrap();
            assert_eq!(serde_json::from_value::<CatalogEdit>(json).unwrap(), edit);
        }
        let json = serde_json::to_value(CatalogEdit::Merge(MergeTarget::Works {
            from: work(1),
            into: work(2),
        }))
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "op": "merge", "kind": "works", "from": 1, "into": 2 })
        );
        // Invalid values are rejected when reading history back.
        let bad = serde_json::json!({ "op": "rename_work", "work": 1, "from": "ok", "to": "  " });
        assert!(serde_json::from_value::<CatalogEdit>(bad).is_err());
    }

    #[test]
    fn permissions_follow_locks_and_restructuring() {
        let rename = CatalogEdit::RenameWork {
            work: work(1),
            from: title("A"),
            to: title("B"),
        };
        assert_eq!(rename.required_permission(false), Permission::EditCatalog);
        assert_eq!(
            rename.required_permission(true),
            Permission::RestructureCatalog
        );
        let merge = CatalogEdit::Merge(MergeTarget::Works {
            from: work(1),
            into: work(2),
        });
        assert_eq!(
            merge.required_permission(false),
            Permission::RestructureCatalog
        );
    }

    #[test]
    fn noops_are_detected() {
        assert!(
            CatalogEdit::RenameWork {
                work: work(1),
                from: title("A"),
                to: title("A")
            }
            .is_noop()
        );
        assert!(
            CatalogEdit::Merge(MergeTarget::Works {
                from: work(1),
                into: work(1)
            })
            .is_noop()
        );
        assert!(
            !CatalogEdit::RenameWork {
                work: work(1),
                from: title("A"),
                to: title("B")
            }
            .is_noop()
        );
    }

    #[test]
    fn quotas_restrict_new_accounts_but_not_editors() {
        let now = OffsetDateTime::UNIX_EPOCH + Duration::days(100);
        let mut user = User {
            id: UserId::from_raw(1),
            username: Username::parse("newbie").unwrap(),
            email: None,
            display_name: None,
            role: Role::User,
            status: AccountStatus::Active,
            created_at: now - Duration::days(1),
            time_zone: crate::time_zone::TimeZoneName::utc(),
            visibility: crate::account::ProfileVisibility::Public,
        };
        let quota = EditQuota::DEFAULT;
        assert!(quota.allows(&user, 29, now));
        assert!(!quota.allows(&user, 30, now));
        user.created_at = now - Duration::days(30);
        assert!(quota.allows(&user, 30, now));
        user.role = Role::Editor;
        assert!(quota.allows(&user, 10_000, now));
    }
}
