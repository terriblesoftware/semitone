//! A small client for the parts of the Jellyfin API Semitone uses: signing
//! a user in (to prove which Jellyfin account is theirs) and listing active
//! sessions (to see what everyone is playing).
//!
//! Authentication uses the documented `Authorization: MediaBrowser …` header
//! only; the legacy `X-Emby-Token` / `api_key` forms are deprecated and
//! slated for removal from Jellyfin.

use std::{fmt::Write as _, time::Duration};

use reqwest::StatusCode;
use semitone_domain::{
    catalog::{ExternalId, Mbid, PersonName, Title},
    listening::ListeningTime,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Jellyfin durations and positions are .NET ticks: 100 ns each.
const TICKS_PER_MILLISECOND: u64 = 10_000;

#[derive(Debug, Error)]
pub enum JellyfinError {
    #[error("Jellyfin rejected the username or password")]
    InvalidCredentials,
    #[error("Jellyfin rejected the API key")]
    Unauthorized,
    #[error("could not reach the Jellyfin server")]
    Transport(#[from] reqwest::Error),
    #[error("unexpected response from Jellyfin ({0})")]
    Unexpected(StatusCode),
}

/// A Jellyfin server's root URL, e.g. `https://jellyfin.example.org/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerUrl(Url);

impl ServerUrl {
    /// Parses a server address, adding the trailing `/` it needs as a base.
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let mut url = Url::parse(input.trim()).ok()?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || url.query().is_some()
        {
            return None;
        }
        if !url.path().ends_with('/') {
            url.set_path(&format!("{}/", url.path()));
        }
        Some(Self(url))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// A Jellyfin account, as proven by signing in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JellyfinUser {
    pub id: ExternalId,
    pub name: String,
}

/// An item someone is playing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlaying {
    pub item: ExternalId,
    pub title: Title,
    pub duration: ListeningTime,
    /// Credited artists (with their Jellyfin ids when known), in order.
    pub artists: Vec<(Option<ExternalId>, PersonName)>,
    pub album: Option<(Option<ExternalId>, Title)>,
    /// The MusicBrainz recording, from the item's `MusicBrainzRecording`
    /// provider id (set by Jellyfin's MusicBrainz metadata).
    pub recording: Option<Mbid>,
}

/// One active client session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub user: ExternalId,
    /// What it is playing, if it is a music track.
    pub playing: Option<NowPlaying>,
    pub position: ListeningTime,
    pub paused: bool,
}

/// A configured Jellyfin server. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Jellyfin {
    http: reqwest::Client,
    base: ServerUrl,
}

impl Jellyfin {
    pub fn new(base: ServerUrl) -> Result<Self, JellyfinError> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self { http, base })
    }

    fn url(&self, path: &str) -> Url {
        self.base
            .0
            .join(path)
            .expect("relative paths resolve against an http(s) base")
    }

    /// The `Authorization` header Jellyfin documents for clients.
    fn authorization(token: Option<&str>, device: &str) -> String {
        let mut header = format!(
            r#"MediaBrowser Client="Semitone", Device="Semitone", DeviceId="{device}", Version="{}""#,
            env!("CARGO_PKG_VERSION")
        );
        if let Some(token) = token {
            let _ = write!(header, r#", Token="{token}""#);
        }
        header
    }

    /// Signs `username` in, proving they own the account. The session token
    /// Jellyfin hands out is not kept.
    pub async fn sign_in(
        &self,
        username: &str,
        password: &str,
    ) -> Result<JellyfinUser, JellyfinError> {
        #[derive(Serialize)]
        #[serde(rename_all = "PascalCase")]
        struct Body<'a> {
            username: &'a str,
            pw: &'a str,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Response {
            user: User,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct User {
            id: String,
            name: String,
        }
        // One stable device id per account, as Jellyfin recommends for
        // clients shared by several users (it keeps one token per device).
        let device = format!("semitone-{:016x}", fnv1a(username.as_bytes()));
        let response = self
            .http
            .post(self.url("Users/AuthenticateByName"))
            .header(
                reqwest::header::AUTHORIZATION,
                Self::authorization(None, &device),
            )
            .json(&Body {
                username,
                pw: password,
            })
            .send()
            .await?;
        match response.status() {
            status if status.is_success() => {
                let body: Response = response
                    .json()
                    .await
                    .map_err(|_| JellyfinError::Unexpected(status))?;
                Ok(JellyfinUser {
                    id: ExternalId::parse(&body.user.id)
                        .map_err(|_| JellyfinError::Unexpected(status))?,
                    name: body.user.name,
                })
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST => {
                Err(JellyfinError::InvalidCredentials)
            }
            status => Err(JellyfinError::Unexpected(status)),
        }
    }

    /// Every active session, using an administrator API key.
    pub async fn sessions(&self, api_key: &str) -> Result<Vec<Session>, JellyfinError> {
        let mut url = self.url("Sessions");
        url.query_pairs_mut()
            .append_pair("activeWithinSeconds", "600");
        let response = self
            .http
            .get(url)
            .header(
                reqwest::header::AUTHORIZATION,
                Self::authorization(Some(api_key), "semitone-server"),
            )
            .send()
            .await?;
        match response.status() {
            status if status.is_success() => {
                let sessions: Vec<wire::Session> = response
                    .json()
                    .await
                    .map_err(|_| JellyfinError::Unexpected(status))?;
                Ok(sessions
                    .into_iter()
                    .filter_map(wire::Session::into_model)
                    .collect())
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(JellyfinError::Unauthorized),
            status => Err(JellyfinError::Unexpected(status)),
        }
    }
}

/// 64-bit FNV-1a: a stable, dependency-free hash for device ids.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

mod wire {
    use semitone_domain::{
        catalog::{ExternalId, Mbid, PersonName, Title},
        listening::ListeningTime,
    };
    use serde::Deserialize;

    use super::{NowPlaying, TICKS_PER_MILLISECOND};

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    pub(super) struct Session {
        user_id: Option<String>,
        now_playing_item: Option<Item>,
        play_state: Option<PlayState>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Item {
        id: String,
        name: Option<String>,
        #[serde(rename = "Type")]
        kind: Option<String>,
        run_time_ticks: Option<u64>,
        album: Option<String>,
        album_id: Option<String>,
        #[serde(default)]
        artist_items: Vec<NameId>,
        #[serde(default)]
        artists: Vec<String>,
        #[serde(default)]
        provider_ids: std::collections::HashMap<String, String>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct NameId {
        name: String,
        id: Option<String>,
    }

    #[derive(Debug, Deserialize, Default)]
    #[serde(rename_all = "PascalCase")]
    struct PlayState {
        position_ticks: Option<u64>,
        #[serde(default)]
        is_paused: bool,
    }

    fn time(ticks: u64) -> ListeningTime {
        ListeningTime::from_millis(ticks / TICKS_PER_MILLISECOND)
    }

    impl Session {
        pub(super) fn into_model(self) -> Option<super::Session> {
            let state = self.play_state.unwrap_or_default();
            Some(super::Session {
                user: ExternalId::parse(&self.user_id?).ok()?,
                playing: self.now_playing_item.and_then(Item::into_model),
                position: time(state.position_ticks.unwrap_or(0)),
                paused: state.is_paused,
            })
        }
    }

    impl Item {
        fn into_model(self) -> Option<NowPlaying> {
            if self.kind.as_deref() != Some("Audio") {
                return None;
            }
            let artists = if self.artist_items.is_empty() {
                self.artists
                    .iter()
                    .filter_map(|name| Some((None, PersonName::parse(name).ok()?)))
                    .collect()
            } else {
                self.artist_items
                    .iter()
                    .filter_map(|a| {
                        Some((
                            a.id.as_deref().and_then(|id| ExternalId::parse(id).ok()),
                            PersonName::parse(&a.name).ok()?,
                        ))
                    })
                    .collect()
            };
            Some(NowPlaying {
                item: ExternalId::parse(&self.id).ok()?,
                title: Title::parse(self.name.as_deref()?).ok()?,
                duration: time(self.run_time_ticks?),
                artists,
                recording: self
                    .provider_ids
                    .get("MusicBrainzRecording")
                    .and_then(|id| Mbid::parse(id).ok()),
                album: self.album.as_deref().and_then(|album| {
                    Some((
                        self.album_id
                            .as_deref()
                            .and_then(|id| ExternalId::parse(id).ok()),
                        Title::parse(album).ok()?,
                    ))
                }),
            })
        }
    }
}
