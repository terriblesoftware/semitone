//! A small client for the parts of the MusicBrainz Web Service v2 used to
//! enrich the catalog: ISRC → recordings → works → composers and parent
//! works.
//!
//! MusicBrainz asks every application to make **at most one request per
//! second** and to identify itself with a contactable User-Agent; requests
//! over the limit are refused with `503`. The client enforces the rate
//! itself (requests queue behind one another), so no caller can exceed it.

use std::time::Duration;

use reqwest::StatusCode;
use semitone_domain::catalog::{Isrc, Mbid, PersonName, Position, Title};
use serde::{Deserialize, de::DeserializeOwned};
use thiserror::Error;
use tokio::{sync::Mutex, time::Instant};
use url::Url;

/// Minimum spacing between requests (MusicBrainz policy).
const SPACING: Duration = Duration::from_secs(1);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Error)]
pub enum MusicBrainzError {
    /// Refused because of rate limiting or load; retry later.
    #[error("MusicBrainz is busy or unavailable ({0})")]
    Unavailable(StatusCode),
    #[error("could not reach MusicBrainz")]
    Transport(#[from] reqwest::Error),
    #[error("unexpected response from MusicBrainz ({0})")]
    Unexpected(StatusCode),
}

impl MusicBrainzError {
    #[must_use]
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Unavailable(_) | Self::Transport(_))
    }
}

/// How the application identifies itself, as MusicBrainz requires:
/// `Semitone/<version> ( <contact> )`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contact(String);

impl Contact {
    /// A URL or email address where the instance's operator can be reached.
    #[must_use]
    pub fn parse(contact: &str) -> Option<Self> {
        let contact = contact.trim();
        let valid = (3..=200).contains(&contact.len())
            && !contact.chars().any(|c| c.is_control() || c == ')');
        valid.then(|| Self(contact.to_owned()))
    }

    fn user_agent(&self) -> String {
        format!("Semitone/{} ( {} )", env!("CARGO_PKG_VERSION"), self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbArtist {
    pub id: Mbid,
    pub name: PersonName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbWorkRef {
    pub id: Mbid,
    pub title: Title,
}

/// A recording, with what it performs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbRecording {
    pub id: Mbid,
    pub title: Title,
    pub artists: Vec<MbArtist>,
    /// Works this recording is a performance of.
    pub works: Vec<MbWorkRef>,
}

/// A work, with who wrote it and what it is part of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbWork {
    pub id: Mbid,
    pub title: Title,
    /// Composers (or, for songs, writers).
    pub composers: Vec<MbArtist>,
    pub lyricists: Vec<MbArtist>,
    /// The whole work this is a movement of, and its position there.
    pub part_of: Option<(MbWorkRef, Option<Position>)>,
}

/// A rate-limited MusicBrainz client. Cheap to clone; clones share the limit.
#[derive(Debug, Clone)]
pub struct MusicBrainz {
    http: reqwest::Client,
    base: Url,
    next_slot: std::sync::Arc<Mutex<Instant>>,
}

impl MusicBrainz {
    /// The public MusicBrainz service.
    ///
    /// # Panics
    /// Never: the base URL is a constant.
    pub fn new(contact: &Contact) -> Result<Self, MusicBrainzError> {
        Self::with_base(
            contact,
            Url::parse("https://musicbrainz.org/ws/2/").expect("constant URL"),
        )
    }

    /// A MusicBrainz-compatible service at `base` (ending in `/`), e.g. a
    /// local mirror or a test double.
    pub fn with_base(contact: &Contact, base: Url) -> Result<Self, MusicBrainzError> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent(contact.user_agent())
            .build()?;
        Ok(Self {
            http,
            base,
            next_slot: std::sync::Arc::new(Mutex::new(Instant::now())),
        })
    }

    /// Recordings with this ISRC.
    pub async fn recordings_by_isrc(&self, isrc: &Isrc) -> Result<Vec<Mbid>, MusicBrainzError> {
        #[derive(Deserialize)]
        struct Response {
            #[serde(default)]
            recordings: Vec<IdOnly>,
        }
        #[derive(Deserialize)]
        struct IdOnly {
            id: String,
        }
        match self.get::<Response>(&format!("isrc/{isrc}"), "").await? {
            None => Ok(Vec::new()),
            Some(r) => Ok(r
                .recordings
                .iter()
                .filter_map(|r| Mbid::parse(&r.id).ok())
                .collect()),
        }
    }

    pub async fn recording(&self, id: Mbid) -> Result<Option<MbRecording>, MusicBrainzError> {
        let raw: Option<wire::Recording> = self
            .get(&format!("recording/{id}"), "artist-credits+work-rels")
            .await?;
        Ok(raw.and_then(wire::Recording::into_model))
    }

    pub async fn work(&self, id: Mbid) -> Result<Option<MbWork>, MusicBrainzError> {
        let raw: Option<wire::Work> = self
            .get(&format!("work/{id}"), "artist-rels+work-rels")
            .await?;
        Ok(raw.and_then(wire::Work::into_model))
    }

    /// GETs `path` (relative to the base), waiting for a free rate slot.
    /// `404` means "no such entity".
    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        inc: &str,
    ) -> Result<Option<T>, MusicBrainzError> {
        self.wait_for_slot().await;
        let mut url = self
            .base
            .join(path)
            .map_err(|_| MusicBrainzError::Unexpected(StatusCode::BAD_REQUEST))?;
        url.query_pairs_mut().append_pair("fmt", "json");
        if !inc.is_empty() {
            url.query_pairs_mut().append_pair("inc", inc);
        }
        let response = self.http.get(url).send().await?;
        match response.status() {
            status if status.is_success() => Ok(Some(
                response
                    .json()
                    .await
                    .map_err(|_| MusicBrainzError::Unexpected(status))?,
            )),
            StatusCode::NOT_FOUND => Ok(None),
            status if status == StatusCode::SERVICE_UNAVAILABLE || status.is_server_error() => {
                Err(MusicBrainzError::Unavailable(status))
            }
            StatusCode::TOO_MANY_REQUESTS => {
                Err(MusicBrainzError::Unavailable(StatusCode::TOO_MANY_REQUESTS))
            }
            status => Err(MusicBrainzError::Unexpected(status)),
        }
    }

    async fn wait_for_slot(&self) {
        let mut next = self.next_slot.lock().await;
        tokio::time::sleep_until(*next).await;
        *next = Instant::now() + SPACING;
    }
}

/// MusicBrainz's JSON, as sent.
mod wire {
    use semitone_domain::catalog::{Mbid, PersonName, Position, Title};
    use serde::Deserialize;

    use super::{MbArtist, MbRecording, MbWork, MbWorkRef};

    #[derive(Debug, Deserialize)]
    pub(super) struct Recording {
        id: String,
        title: String,
        #[serde(rename = "artist-credit", default)]
        artist_credit: Vec<Credit>,
        #[serde(default)]
        relations: Vec<Relation>,
    }

    #[derive(Debug, Deserialize)]
    struct Credit {
        artist: Artist,
    }

    #[derive(Debug, Deserialize)]
    struct Artist {
        id: String,
        name: String,
    }

    #[derive(Debug, Deserialize)]
    struct WorkStub {
        id: String,
        title: String,
    }

    #[derive(Debug, Deserialize)]
    struct Relation {
        #[serde(rename = "type")]
        kind: String,
        direction: Option<String>,
        work: Option<WorkStub>,
        artist: Option<Artist>,
        #[serde(rename = "ordering-key")]
        ordering_key: Option<u16>,
    }

    #[derive(Debug, Deserialize)]
    pub(super) struct Work {
        id: String,
        title: String,
        #[serde(default)]
        relations: Vec<Relation>,
    }

    impl Artist {
        fn into_model(self) -> Option<MbArtist> {
            Some(MbArtist {
                id: Mbid::parse(&self.id).ok()?,
                name: PersonName::parse(&self.name).ok()?,
            })
        }
    }

    impl WorkStub {
        fn into_model(self) -> Option<MbWorkRef> {
            Some(MbWorkRef {
                id: Mbid::parse(&self.id).ok()?,
                title: Title::parse(&self.title).ok()?,
            })
        }
    }

    impl Recording {
        pub(super) fn into_model(self) -> Option<MbRecording> {
            Some(MbRecording {
                id: Mbid::parse(&self.id).ok()?,
                title: Title::parse(&self.title).ok()?,
                artists: self
                    .artist_credit
                    .into_iter()
                    .filter_map(|c| c.artist.into_model())
                    .collect(),
                works: self
                    .relations
                    .into_iter()
                    .filter(|r| r.kind == "performance")
                    .filter_map(|r| r.work?.into_model())
                    .collect(),
            })
        }
    }

    impl Work {
        pub(super) fn into_model(self) -> Option<MbWork> {
            let mut composers = Vec::new();
            let mut lyricists = Vec::new();
            let mut part_of = None;
            for relation in self.relations {
                // Seen from the work, artist and parent-work relations point back at it.
                if relation.direction.as_deref() != Some("backward") {
                    continue;
                }
                match (relation.kind.as_str(), relation.artist, relation.work) {
                    // A song's writer is its composer, in Semitone's model.
                    ("composer" | "writer", Some(artist), _) => {
                        composers.extend(artist.into_model());
                    }
                    ("lyricist", Some(artist), _) => lyricists.extend(artist.into_model()),
                    ("parts", _, Some(parent)) => {
                        let position = relation
                            .ordering_key
                            .and_then(|key| Position::new(key).ok());
                        part_of = parent.into_model().map(|parent| (parent, position));
                    }
                    _ => {}
                }
            }
            Some(MbWork {
                id: Mbid::parse(&self.id).ok()?,
                title: Title::parse(&self.title).ok()?,
                composers,
                lyricists,
                part_of,
            })
        }
    }
}
