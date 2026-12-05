//! Semitone's application layer.
//!
//! Use cases are grouped by area into borrowed services ([`App::accounts`],
//! [`App::admin`], [`App::catalog`], [`App::jobs`], [`App::spotify`],
//! [`App::stats`]); each
//! method is one use case. Use cases accept
//! already-parsed domain values (interfaces parse; the application decides),
//! enforce authorization and cross-entity invariants, and own transaction
//! boundaries. Every use case has its own error enum naming exactly the ways
//! it can fail, plus an opaque [`InternalError`] for faults that are never the
//! caller's doing.

mod accounts;
mod admin;
mod catalog;
mod crypto;
mod enrich;
mod entropy;
mod error;
mod explore;
mod hasher;
mod identity;
mod imports;
mod ingest;
mod jellyfin;
mod jobs;
mod listening;
mod loves;
mod people;
mod spotify;
mod stats;
mod submissions;
mod tags;

use semitone_db::Database;
use semitone_domain::registration::RegistrationPolicy;
use semitone_musicbrainz::MusicBrainz;

pub use accounts::{ChangePasswordError, RegisterError, Registration, SignInError};
pub use accounts::{ExternalProfile, ExternalSignInError, LinkExternalError};
pub use admin::{AdminError, StatusChange};
pub use catalog::{EditError, ProposeMergeError};
pub use crypto::{InvalidSealingKey, SealingKey};
pub use error::InternalError;
pub use imports::{InvalidExport, PlayImportError};
pub use jellyfin::{
    AddJellyfinServerError, JellyfinPoller, JellyfinServerSummary, LinkJellyfinError,
};
pub use listening::HISTORY_PAGE;
pub use loves::LoveError;
pub use people::{Comparison, PeopleError};
pub use semitone_db::api_tokens::ApiTokenSummary;
pub use semitone_db::explore::ListenedTo;
pub use semitone_db::imports::ImportSummary;
pub use semitone_db::jellyfin::JellyfinLink;
pub use semitone_musicbrainz::Contact as MusicBrainzContact;
pub use semitone_spotify::{
    ClientId as SpotifyClientId, ClientSecret as SpotifyClientSecret, Endpoints as SpotifyEndpoints,
};
pub use spotify::{
    AuthorizationRedirect, ConnectSpotifyError, ImportError, PendingAuthorization,
    SpotifyConnection, SpotifyPoller, SpotifySettings,
};
pub use stats::{Charts, ListeningProfile};
pub use submissions::{Accepted, CreateTokenError, Submission};
pub use tags::TagError;

use crate::{hasher::PasswordHasher, spotify::SpotifyIntegration};

/// Instance-level settings that shape application behaviour.
#[derive(Debug, Clone)]
pub struct Settings {
    pub registration: RegistrationPolicy,
    /// Seals secrets at rest (OAuth tokens, API keys). Integrations that
    /// store secrets are only available when it is set.
    pub sealing_key: Option<SealingKey>,
    /// The Spotify integration, if configured.
    pub spotify: Option<SpotifySettings>,
    /// Catalog enrichment from MusicBrainz, if enabled.
    pub musicbrainz: Option<MusicBrainzSettings>,
    /// Last.fm, for importing users' scrobbles and looking up durations.
    pub lastfm: Option<LastFmSettings>,
}

/// How to reach Last.fm.
#[derive(Debug, Clone)]
pub struct LastFmSettings {
    /// An API key from <https://www.last.fm/api/account/create>.
    pub api_key: String,
    /// A Last.fm-compatible endpoint (tests); the public API if unset.
    pub base: Option<url::Url>,
}

/// How to reach MusicBrainz.
#[derive(Debug, Clone)]
pub struct MusicBrainzSettings {
    /// Where MusicBrainz can reach this instance's operator (their policy).
    pub contact: MusicBrainzContact,
    /// A MusicBrainz-compatible service (e.g. a mirror); the public one if unset.
    pub base: Option<url::Url>,
}

/// The application: shared, cheaply cloneable state behind every use case.
#[derive(Debug, Clone)]
pub struct App {
    db: Database,
    registration: RegistrationPolicy,
    hasher: PasswordHasher,
    spotify: Option<SpotifyIntegration>,
    musicbrainz: Option<MusicBrainz>,
    /// Present when a sealing key is configured.
    sealer: Option<crypto::Sealer>,
    lastfm: Option<semitone_lastfm::LastFm>,
}

impl App {
    /// Builds the application. Settings are consumed: secrets live on only
    /// inside the components that use them.
    pub fn new(db: Database, settings: Settings) -> Result<Self, InternalError> {
        let Settings {
            registration,
            sealing_key,
            spotify,
            musicbrainz,
            lastfm,
        } = settings;
        let lastfm = lastfm
            .map(|settings| match settings.base {
                Some(base) => semitone_lastfm::LastFm::with_base(&settings.api_key, base),
                None => semitone_lastfm::LastFm::new(&settings.api_key),
            })
            .transpose()
            .map_err(|e| InternalError::Startup(format!("cannot build the Last.fm client: {e}")))?;
        let sealer = sealing_key.as_ref().map(crypto::Sealer::new);
        let spotify = match (spotify, &sealer) {
            (None, _) => None,
            (Some(settings), Some(sealer)) => {
                Some(SpotifyIntegration::new(settings, sealer.clone())?)
            }
            (Some(_), None) => {
                return Err(InternalError::Startup(
                    "Spotify needs a sealing key for its tokens".into(),
                ));
            }
        };
        let musicbrainz = musicbrainz
            .map(|mb| match mb.base {
                Some(base) => MusicBrainz::with_base(&mb.contact, base),
                None => MusicBrainz::new(&mb.contact),
            })
            .transpose()
            .map_err(|e| {
                InternalError::Startup(format!("cannot build the MusicBrainz client: {e}"))
            })?;
        Ok(Self {
            db,
            registration,
            hasher: PasswordHasher::new()?,
            spotify,
            musicbrainz,
            sealer,
            lastfm,
        })
    }

    /// Registration, signing in, and self-service account management.
    #[must_use]
    pub fn accounts(&self) -> AccountService<'_> {
        AccountService { app: self }
    }

    /// The shared catalog: browsing, editing, history and merges.
    #[must_use]
    pub fn catalog(&self) -> CatalogService<'_> {
        CatalogService { app: self }
    }

    /// Instance administration: users and invites.
    #[must_use]
    pub fn admin(&self) -> AdminService<'_> {
        AdminService { app: self }
    }

    /// Connecting Spotify accounts and polling their playback.
    #[must_use]
    pub fn spotify(&self) -> SpotifyService<'_> {
        SpotifyService { app: self }
    }

    /// Listens submitted by other players, and their API tokens.
    #[must_use]
    pub fn submissions(&self) -> SubmissionService<'_> {
        SubmissionService { app: self }
    }

    /// Jellyfin servers, linked accounts, and session polling.
    #[must_use]
    pub fn jellyfin(&self) -> JellyfinService<'_> {
        JellyfinService { app: self }
    }

    /// A user's own listening history: browsing it and deleting listens.
    #[must_use]
    pub fn listens(&self) -> ListenService<'_> {
        ListenService { app: self }
    }

    /// Loved recordings and works.
    #[must_use]
    pub fn loves(&self) -> LoveService<'_> {
        LoveService { app: self }
    }

    /// Other listeners: bookmarks and compatibility.
    #[must_use]
    pub fn people(&self) -> PeopleService<'_> {
        PeopleService { app: self }
    }

    /// Tags on works, people and recordings, decided by votes.
    #[must_use]
    pub fn tags(&self) -> TagService<'_> {
        TagService { app: self }
    }

    /// Browsing the catalog and who listens to what.
    #[must_use]
    pub fn explore(&self) -> ExploreService<'_> {
        ExploreService { app: self }
    }

    /// Importing history from ListenBrainz and Last.fm.
    #[must_use]
    pub fn imports(&self) -> ImportService<'_> {
        ImportService { app: self }
    }

    /// Background jobs (e.g. MusicBrainz enrichment).
    #[must_use]
    pub fn jobs(&self) -> JobService<'_> {
        JobService { app: self }
    }

    /// Listening statistics.
    #[must_use]
    pub fn stats(&self) -> StatsService<'_> {
        StatsService { app: self }
    }

    #[must_use]
    pub fn database(&self) -> &Database {
        &self.db
    }

    /// Whether the application can reach its dependencies.
    pub async fn health(&self) -> Result<(), InternalError> {
        Ok(self.db.ping().await?)
    }
}

macro_rules! services {
    ($($(#[$meta:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, Copy)]
        pub struct $name<'a> {
            app: &'a App,
        }
    )+};
}

services!(
    /// See [`App::accounts`].
    AccountService,
    /// See [`App::admin`].
    AdminService,
    /// See [`App::catalog`].
    CatalogService,
    /// See [`App::explore`].
    ExploreService,
    /// See [`App::imports`].
    ImportService,
    /// See [`App::jellyfin`].
    JellyfinService,
    /// See [`App::jobs`].
    JobService,
    /// See [`App::listens`].
    ListenService,
    /// See [`App::loves`].
    LoveService,
    /// See [`App::people`].
    PeopleService,
    /// See [`App::submissions`].
    SubmissionService,
    /// See [`App::spotify`].
    SpotifyService,
    /// See [`App::stats`].
    StatsService,
    /// See [`App::tags`].
    TagService,
);
