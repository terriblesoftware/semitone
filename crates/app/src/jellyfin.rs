//! The Jellyfin integration (which covers Finamp and every other Jellyfin
//! client): admins register servers with an API key; users link their
//! Jellyfin account by signing in once; a poller reads each server's
//! sessions and feeds what linked users play into the playback engine, for
//! the same exact listening time as Spotify.

use std::time::Duration as StdDuration;

use semitone_db::jellyfin::{self as store, AddServerError, JellyfinLink, LinkError};
use semitone_domain::{
    JellyfinServerId,
    account::{Permission, PermissionDenied, User},
    catalog::{
        ExternalId, PersonName, Provider, ProviderArtist, ProviderRelease, ProviderTrack, Title,
    },
    listening::ListeningTime,
    playback::{Observation, PlayingTrack, Snapshot},
};
use semitone_jellyfin::{Jellyfin, JellyfinError, NowPlaying, ServerUrl, Session};
use thiserror::Error;
use time::OffsetDateTime;

use crate::{
    App, InternalError, JellyfinService,
    crypto::Purpose,
    error::internal_error_conversions,
    identity::{derived_id, normalise},
};

/// How often sessions are read.
const POLL_INTERVAL: StdDuration = StdDuration::from_secs(5);

/// A registered server, as people see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JellyfinServerSummary {
    pub id: JellyfinServerId,
    pub name: String,
    pub url: String,
}

#[derive(Debug, Error)]
pub enum AddJellyfinServerError {
    #[error(transparent)]
    Forbidden(#[from] PermissionDenied),
    #[error("set a secret key for this instance first: it protects the API key at rest")]
    NoSealingKey,
    #[error("that is not a valid server address")]
    InvalidUrl,
    #[error("the name must be 1–500 characters")]
    InvalidName,
    #[error("the server rejected that API key")]
    KeyRejected,
    #[error("the server could not be reached")]
    Unreachable,
    #[error("that server is already registered")]
    Duplicate,
    #[error(transparent)]
    Internal(InternalError),
}

#[derive(Debug, Error)]
pub enum LinkJellyfinError {
    #[error("no such Jellyfin server")]
    UnknownServer,
    #[error("Jellyfin rejected that username or password")]
    InvalidCredentials,
    #[error("the Jellyfin server could not be reached")]
    Unreachable,
    #[error("that Jellyfin account is already linked to another Semitone account")]
    LinkedElsewhere,
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(AddJellyfinServerError, LinkJellyfinError);

fn client(url: &str) -> Result<Jellyfin, InternalError> {
    let url = ServerUrl::parse(url)
        .ok_or_else(|| InternalError::Startup(format!("stored Jellyfin URL {url:?} is invalid")))?;
    Jellyfin::new(url).map_err(|e| InternalError::Startup(e.to_string()))
}

impl JellyfinService<'_> {
    /// Whether servers can be registered (secrets need a sealing key).
    #[must_use]
    pub fn is_enabled(self) -> bool {
        self.app.sealer.is_some()
    }

    /// Registers a server, after checking that the API key works.
    pub async fn add_server(
        self,
        actor: &User,
        name: &str,
        url: &str,
        api_key: &str,
    ) -> Result<JellyfinServerId, AddJellyfinServerError> {
        actor.authorize(Permission::ManageUsers)?;
        let sealer = self
            .app
            .sealer
            .as_ref()
            .ok_or(AddJellyfinServerError::NoSealingKey)?;
        let name = Title::parse(name).map_err(|_| AddJellyfinServerError::InvalidName)?;
        let url = ServerUrl::parse(url).ok_or(AddJellyfinServerError::InvalidUrl)?;
        let api_key = api_key.trim();
        let jellyfin =
            Jellyfin::new(url.clone()).map_err(|_| AddJellyfinServerError::InvalidUrl)?;
        match jellyfin.sessions(api_key).await {
            Ok(_) => {}
            Err(JellyfinError::Unauthorized) => return Err(AddJellyfinServerError::KeyRejected),
            Err(_) => return Err(AddJellyfinServerError::Unreachable),
        }
        let handle = uuid::Uuid::new_v4();
        let sealed_key = sealer.seal_str(Purpose::JellyfinApiKey(handle), api_key)?;
        store::add_server(self.app.db.pool(), &name, url.as_str(), handle, &sealed_key)
            .await
            .map_err(|err| match err {
                AddServerError::Duplicate => AddJellyfinServerError::Duplicate,
                AddServerError::Db(db) => db.into(),
            })
    }

    pub async fn servers(self) -> Result<Vec<JellyfinServerSummary>, InternalError> {
        Ok(store::servers(self.app.db.pool())
            .await?
            .into_iter()
            .map(|s| JellyfinServerSummary {
                id: s.id,
                name: s.name,
                url: s.base_url,
            })
            .collect())
    }

    pub async fn remove_server(
        self,
        actor: &User,
        id: JellyfinServerId,
    ) -> Result<bool, AddJellyfinServerError> {
        actor.authorize(Permission::ManageUsers)?;
        Ok(store::remove_server(self.app.db.pool(), id).await?)
    }

    /// Links `user` to their Jellyfin account, proven by signing in. The
    /// password is used for that one request and never stored.
    pub async fn link(
        self,
        user: &User,
        server: JellyfinServerId,
        username: &str,
        password: &str,
    ) -> Result<(), LinkJellyfinError> {
        let url = store::server_url(self.app.db.pool(), server)
            .await?
            .ok_or(LinkJellyfinError::UnknownServer)?;
        let account = match client(&url)?.sign_in(username.trim(), password).await {
            Ok(account) => account,
            Err(JellyfinError::InvalidCredentials) => {
                return Err(LinkJellyfinError::InvalidCredentials);
            }
            Err(_) => return Err(LinkJellyfinError::Unreachable),
        };
        store::link(
            self.app.db.pool(),
            user.id,
            server,
            &account.id,
            &account.name,
        )
        .await
        .map_err(|err| match err {
            LinkError::LinkedElsewhere => LinkJellyfinError::LinkedElsewhere,
            LinkError::Db(db) => db.into(),
        })?;
        tracing::info!(user = %user.id, %server, "Jellyfin account linked");
        Ok(())
    }

    pub async fn link_of(self, user: &User) -> Result<Option<JellyfinLink>, InternalError> {
        Ok(store::link_for_user(self.app.db.pool(), user.id).await?)
    }

    /// Unlinks `user`'s Jellyfin account; their history is kept.
    pub async fn unlink(self, user: &User) -> Result<(), InternalError> {
        let mut tx = self.app.db.begin().await?;
        store::unlink(&mut *tx, user.id).await?;
        semitone_db::listening::store_session(&mut *tx, user.id, Provider::Jellyfin, None).await?;
        tx.commit().await?;
        Ok(())
    }

    /// The background poller, if servers can be registered at all.
    #[must_use]
    pub fn poller(self) -> Option<JellyfinPoller> {
        self.is_enabled().then(|| JellyfinPoller {
            app: self.app.clone(),
        })
    }
}

/// Reads every registered server's sessions on a fixed interval.
#[derive(Debug, Clone)]
pub struct JellyfinPoller {
    app: App,
}

impl JellyfinPoller {
    pub async fn run(self) {
        tracing::info!("Jellyfin poller started");
        let mut interval = tokio::time::interval(POLL_INTERVAL);
        loop {
            interval.tick().await;
            if let Err(err) = self.poll(OffsetDateTime::now_utc()).await {
                tracing::error!(error = %err, "Jellyfin poll failed");
            }
        }
    }

    /// Polls every server once, as of `now`.
    pub async fn poll(&self, now: OffsetDateTime) -> Result<(), InternalError> {
        let Some(sealer) = &self.app.sealer else {
            return Ok(());
        };
        for server in store::servers(self.app.db.pool()).await? {
            let links = store::links_on(self.app.db.pool(), server.id).await?;
            if links.is_empty() {
                continue;
            }
            let api_key =
                sealer.open_str(Purpose::JellyfinApiKey(server.key_handle), &server.api_key)?;
            let sessions = match client(&server.base_url)?.sessions(&api_key).await {
                Ok(sessions) => {
                    metrics::counter!("semitone_polls_total", "provider" => "jellyfin", "outcome" => "ok").increment(1);
                    sessions
                }
                Err(err) => {
                    metrics::counter!("semitone_polls_total", "provider" => "jellyfin", "outcome" => "error").increment(1);
                    // An unreachable server pauses tracking; the engine closes
                    // stale listens without guessing once it is back.
                    tracing::warn!(server = %server.id, error = %err, "could not read Jellyfin sessions");
                    continue;
                }
            };
            for link in &links {
                let observation = self.observe(server.id, link, &sessions).await?;
                self.app
                    .apply_snapshot(
                        link.user,
                        Provider::Jellyfin,
                        Snapshot {
                            at: now,
                            observation,
                        },
                    )
                    .await?;
            }
        }
        Ok(())
    }

    /// What `link`'s user is playing, from the server's sessions. With
    /// several sessions, one that is actually playing wins.
    async fn observe(
        &self,
        server: JellyfinServerId,
        link: &JellyfinLink,
        sessions: &[Session],
    ) -> Result<Observation, InternalError> {
        let mine = sessions
            .iter()
            .filter(|s| s.user == link.jellyfin_user && s.playing.is_some());
        let Some(session) = mine
            .clone()
            .find(|s| !s.paused)
            .or_else(|| mine.clone().next())
        else {
            return Ok(Observation::Idle);
        };
        let Some(playing) = &session.playing else {
            return Ok(Observation::Idle);
        };
        let source = self
            .app
            .ingest_track(&provider_track(server, playing))
            .await?;
        Ok(Observation::Track {
            track: PlayingTrack {
                track: source.id,
                duration: source.duration,
            },
            position: session.position.min(source.duration),
            playing: !session.paused,
        })
    }
}

/// Jellyfin ids are only unique per server, so every id is scoped to it.
/// Ids are hex; anything else (or a bare name) goes through a digest.
pub(crate) fn scoped(server: JellyfinServerId, kind: &str, id: &str) -> ExternalId {
    ExternalId::parse(&format!("{server}:{kind}:{id}"))
        .unwrap_or_else(|_| derived_id(&format!("{server}:{kind}"), &[id]))
}

fn named(server: JellyfinServerId, kind: &str, name: &str) -> ExternalId {
    derived_id(&format!("{server}:{kind}-name"), &[&normalise(name)])
}

fn provider_track(server: JellyfinServerId, playing: &NowPlaying) -> ProviderTrack {
    let artist = |(id, name): &(Option<ExternalId>, PersonName)| ProviderArtist {
        id: id.as_ref().map_or_else(
            || named(server, "artist", name.as_str()),
            |id| scoped(server, "artist", id.as_str()),
        ),
        name: name.clone(),
    };
    ProviderTrack {
        provider: Provider::Jellyfin,
        id: scoped(server, "item", playing.item.as_str()),
        title: playing.title.clone(),
        duration: playing.duration.max(ListeningTime::from_secs(1)),
        isrc: None,
        recording_mbid: playing.recording,
        artists: playing.artists.iter().map(artist).collect(),
        release: playing
            .album
            .as_ref()
            .map(
                |(id, title): &(Option<ExternalId>, Title)| ProviderRelease {
                    id: id.as_ref().map_or_else(
                        || named(server, "album", title.as_str()),
                        |id| scoped(server, "album", id.as_str()),
                    ),
                    title: title.clone(),
                    image: None,
                },
            ),
    }
}
