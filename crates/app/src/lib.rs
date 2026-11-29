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
mod hasher;
mod ingest;
mod jobs;
mod listening;
mod spotify;
mod stats;

use semitone_db::Database;
use semitone_domain::registration::RegistrationPolicy;
use semitone_musicbrainz::MusicBrainz;

pub use accounts::{ChangePasswordError, RegisterError, Registration, SignInError};
pub use admin::{AdminError, StatusChange};
pub use catalog::{EditError, ProposeMergeError};
pub use crypto::{InvalidSealingKey, SealingKey};
pub use error::InternalError;
pub use semitone_musicbrainz::Contact as MusicBrainzContact;
pub use semitone_spotify::{
    ClientId as SpotifyClientId, ClientSecret as SpotifyClientSecret, Endpoints as SpotifyEndpoints,
};
pub use spotify::{
    AuthorizationRedirect, ConnectSpotifyError, PendingAuthorization, SpotifyConnection,
    SpotifyPoller, SpotifySettings,
};
pub use stats::ListeningProfile;

use crate::{hasher::PasswordHasher, spotify::SpotifyIntegration};

/// Instance-level settings that shape application behaviour.
#[derive(Debug, Clone)]
pub struct Settings {
    pub registration: RegistrationPolicy,
    /// The Spotify integration, if configured.
    pub spotify: Option<SpotifySettings>,
    /// Catalog enrichment from MusicBrainz, if enabled.
    pub musicbrainz: Option<MusicBrainzSettings>,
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
}

impl App {
    /// Builds the application. Settings are consumed: secrets live on only
    /// inside the components that use them.
    pub fn new(db: Database, settings: Settings) -> Result<Self, InternalError> {
        let Settings {
            registration,
            spotify,
            musicbrainz,
        } = settings;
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
            spotify: spotify.map(SpotifyIntegration::new).transpose()?,
            musicbrainz,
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
    /// See [`App::jobs`].
    JobService,
    /// See [`App::spotify`].
    SpotifyService,
    /// See [`App::stats`].
    StatsService,
);
