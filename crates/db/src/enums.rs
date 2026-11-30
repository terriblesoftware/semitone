//! Postgres enum types mirroring domain enums.
//!
//! The mirrors are private, so domain types stay free of persistence
//! concerns. Conversions are exhaustive in both directions: adding a variant
//! on either side without the other fails to compile.

use semitone_domain::{
    account::{ProfileVisibility, Role},
    catalog::{Headline, PerformanceRole, Provider, WorkRole},
    connection::ConnectionStatus,
    edit::{EditSource, EntityKind, ProposalStatus},
    listening::{ImportSource, ImportStatus, ListenOrigin},
    tag::TagKind,
};

/// Variants map to `snake_case` labels; a variant may override its label
/// with `#[sqlx(rename = "...")]`.
macro_rules! mirror_enum {
    ($db:ident = $pg:literal <=> $domain:ident { $($(#[$vmeta:meta])* $variant:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
        #[sqlx(type_name = $pg, rename_all = "snake_case")]
        pub(crate) enum $db {
            $($(#[$vmeta])* $variant),+
        }

        impl From<$domain> for $db {
            fn from(value: $domain) -> Self {
                match value {
                    $($domain::$variant => Self::$variant),+
                }
            }
        }

        impl From<$db> for $domain {
            fn from(value: $db) -> Self {
                match value {
                    $($db::$variant => Self::$variant),+
                }
            }
        }
    };
}

mirror_enum!(DbRole = "user_role" <=> Role { User, Editor, Admin });
mirror_enum!(DbProfileVisibility = "profile_visibility" <=> ProfileVisibility { Public, Members, Private });
mirror_enum!(DbProvider = "provider" <=> Provider { Spotify, Submission, Jellyfin });
mirror_enum!(DbHeadline = "headline" <=> Headline { Composer, Performer });
mirror_enum!(DbWorkRole = "work_role" <=> WorkRole { Composer, Lyricist, Librettist, Arranger });
mirror_enum!(DbPerformanceRole = "performance_role" <=> PerformanceRole {
    Primary, Featured, Soloist, Conductor, Ensemble, Choir,
});
mirror_enum!(DbConnectionStatus = "connection_status" <=> ConnectionStatus { Active, Revoked });
mirror_enum!(DbEntityKind = "entity_kind" <=> EntityKind { Person, Work, Recording, Release, SourceTrack, Performance });
mirror_enum!(DbEditSource = "edit_source" <=> EditSource {
    User,
    #[sqlx(rename = "musicbrainz")]
    MusicBrainz,
});
mirror_enum!(DbProposalStatus = "proposal_status" <=> ProposalStatus { Open, Accepted, Rejected });
mirror_enum!(DbListenOrigin = "listen_origin" <=> ListenOrigin { Live, HistoryImport, Submitted, GapFill });
mirror_enum!(DbTagKind = "tag_kind" <=> TagKind { Form, Instrument, Era, Other });
mirror_enum!(DbImportSource = "import_source" <=> ImportSource {
    Spotify,
    #[sqlx(rename = "listenbrainz")]
    ListenBrainz,
    #[sqlx(rename = "lastfm")]
    LastFm,
    Finamp,
});
mirror_enum!(DbImportStatus = "import_status" <=> ImportStatus { Running, Done });
