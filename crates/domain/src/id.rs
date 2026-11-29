//! Strongly typed entity identifiers.
//!
//! Each entity gets its own identifier type, so a `UserId` can never be passed
//! where, say, a `WorkId` is expected. Identifiers are assigned by the store;
//! the domain only carries them around.

use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! entity_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(i64);

        impl $name {
            /// Wraps an identifier previously assigned by the store.
            #[must_use]
            pub const fn from_raw(raw: i64) -> Self {
                Self(raw)
            }

            /// The raw identifier, for handing back to the store.
            #[must_use]
            pub const fn get(self) -> i64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

entity_id!(
    /// Identifies a user account.
    UserId
);

entity_id!(
    /// Identifies a person or group: composer, performer, ensemble, ...
    PersonId
);

entity_id!(
    /// Identifies a work node: a whole work or one of its movements.
    WorkId
);

entity_id!(
    /// Identifies a recording: one performance of one work node.
    RecordingId
);

entity_id!(
    /// Identifies a performance: one rendition of a work across its
    /// movements, grouping their recordings.
    PerformanceId
);

entity_id!(
    /// Identifies a release (album, single, ...).
    ReleaseId
);

entity_id!(
    /// Identifies a provider's item (e.g. a Spotify track) as seen by Semitone.
    SourceTrackId
);

entity_id!(
    /// Identifies one listen.
    ListenId
);

entity_id!(
    /// Identifies one catalog edit in the history.
    EditId
);

entity_id!(
    /// Identifies a merge proposal.
    ProposalId
);

entity_id!(
    /// Identifies one listening-history import.
    ImportId
);

entity_id!(
    /// Identifies an API token (not the secret itself).
    ApiTokenId
);

entity_id!(
    /// Identifies a registered Jellyfin server.
    JellyfinServerId
);
