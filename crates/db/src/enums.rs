//! Postgres enum types mirroring domain enums.
//!
//! The mirrors are private, so domain types stay free of persistence
//! concerns. Conversions are exhaustive in both directions: adding a variant
//! on either side without the other fails to compile.

use semitone_domain::{
    account::Role,
    catalog::{Headline, PerformanceRole, Provider, WorkRole},
    connection::ConnectionStatus,
};

macro_rules! mirror_enum {
    ($(#[$meta:meta])* $db:ident = $pg:literal <=> $domain:ident { $($variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
        #[sqlx(type_name = $pg, rename_all = "lowercase")]
        pub(crate) enum $db {
            $($variant),+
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
mirror_enum!(DbProvider = "provider" <=> Provider { Spotify });
mirror_enum!(DbHeadline = "headline" <=> Headline { Composer, Performer });
mirror_enum!(DbWorkRole = "work_role" <=> WorkRole { Composer, Lyricist, Librettist, Arranger });
mirror_enum!(DbPerformanceRole = "performance_role" <=> PerformanceRole {
    Primary, Featured, Soloist, Conductor, Ensemble, Choir,
});
mirror_enum!(DbConnectionStatus = "connection_status" <=> ConnectionStatus { Active, Revoked });
