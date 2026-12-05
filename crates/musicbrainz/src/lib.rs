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
/// Tries per request when MusicBrainz answers `503`.
const ATTEMPTS: u32 = 3;
/// The first pause before retrying a refused request; it doubles each time.
const RETRY_PAUSE: Duration = Duration::from_secs(2);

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
    /// Who performs on it: its performance relationships (performer,
    /// instrument, vocal, conductor, orchestra, …) when it has any, else its
    /// artist credit. Classical artist credits name the composer too, so
    /// they alone cannot tell a composer from a performer.
    pub performers: Vec<MbArtist>,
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
            .get(
                &format!("recording/{id}"),
                "artist-credits+artist-rels+work-rels",
            )
            .await?;
        Ok(raw.and_then(wire::Recording::into_model))
    }

    pub async fn work(&self, id: Mbid) -> Result<Option<MbWork>, MusicBrainzError> {
        let raw: Option<wire::Work> = self
            .get(&format!("work/{id}"), "artist-rels+work-rels")
            .await?;
        Ok(raw.and_then(wire::Work::into_model))
    }

    /// Artists whose name, sort name or an alias is `name`, with their
    /// search scores (100 is an exact match), best first.
    pub async fn search_artists(
        &self,
        name: &str,
    ) -> Result<Vec<(MbArtist, u8)>, MusicBrainzError> {
        #[derive(Deserialize)]
        struct Response {
            #[serde(default)]
            artists: Vec<Hit>,
        }
        #[derive(Deserialize)]
        struct Hit {
            #[serde(flatten)]
            artist: wire::Artist,
            #[serde(default)]
            score: u8,
        }
        let phrase = lucene_terms(name);
        if phrase.is_empty() {
            return Ok(Vec::new());
        }
        let query = format!("\"{phrase}\"");
        let found: Option<Response> = self
            .get_with("artist", &[("query", &query), ("limit", "3")])
            .await?;
        Ok(found
            .map(|r| r.artists)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|hit| Some((hit.artist.into_model()?, hit.score)))
            .collect())
    }

    /// Works `artist` is linked to (as composer, lyricist, …) whose title
    /// matches `title`, best first: those MusicBrainz scores at least 90.
    pub async fn search_works(
        &self,
        artist: Mbid,
        title: &str,
    ) -> Result<Vec<Mbid>, MusicBrainzError> {
        #[derive(Deserialize)]
        struct Response {
            #[serde(default)]
            works: Vec<Hit>,
        }
        #[derive(Deserialize)]
        struct Hit {
            id: String,
            #[serde(default)]
            score: u8,
        }
        let title = lucene_terms(title);
        if title.is_empty() {
            return Ok(Vec::new());
        }
        let query = format!("arid:{artist} AND work:({title})");
        let found: Option<Response> = self
            .get_with("work", &[("query", &query), ("limit", "5")])
            .await?;
        Ok(found
            .map(|r| r.works)
            .unwrap_or_default()
            .into_iter()
            .filter(|hit| hit.score >= 90)
            .filter_map(|hit| Mbid::parse(&hit.id).ok())
            .collect())
    }

    /// GETs `path` (relative to the base) with `inc`, waiting for a free
    /// rate slot. `404` means "no such entity".
    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        inc: &str,
    ) -> Result<Option<T>, MusicBrainzError> {
        if inc.is_empty() {
            self.get_with(path, &[]).await
        } else {
            self.get_with(path, &[("inc", inc)]).await
        }
    }

    /// GETs `path` with `params`. MusicBrainz refuses requests with `503`
    /// when it is busy or the client is over its rate; such a refusal is
    /// retried after a pause (2 s, then 4 s) before giving up.
    async fn get_with<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<Option<T>, MusicBrainzError> {
        let mut pause = RETRY_PAUSE;
        for _ in 1..ATTEMPTS {
            match self.get_once(path, params).await {
                Err(MusicBrainzError::Unavailable(_)) => {
                    tokio::time::sleep(pause).await;
                    pause *= 2;
                }
                other => return other,
            }
        }
        self.get_once(path, params).await
    }

    async fn get_once<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<Option<T>, MusicBrainzError> {
        self.wait_for_slot().await;
        let mut url = self
            .base
            .join(path)
            .map_err(|_| MusicBrainzError::Unexpected(StatusCode::BAD_REQUEST))?;
        url.query_pairs_mut().append_pair("fmt", "json");
        for (name, value) in params {
            url.query_pairs_mut().append_pair(name, value);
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

/// `text` as plain search words: Lucene's operators and special characters
/// become spaces, so titles like `Op. 48: I. Allegro` search as words.
fn lucene_terms(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .filter(|w| !matches!(*w, "AND" | "OR" | "NOT" | "TO"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The name to show for a MusicBrainz artist. MusicBrainz names artists in
/// their own script (矢代秋雄, Игорь Стравинский) and gives a Latin sort
/// name ("Yashiro, Akio"); the providers Semitone hears from use the Latin
/// form, so a name in another script is replaced by its sort name, put back
/// in reading order.
fn readable_name(name: &str, sort_name: Option<&str>) -> String {
    let latin = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphabetic())
            .all(|c| c <= '\u{024F}' || ('\u{1E00}'..='\u{1EFF}').contains(&c))
    };
    match sort_name {
        Some(sort) if !latin(name) && latin(sort) && !sort.trim().is_empty() => {
            match sort.split_once(", ") {
                Some((last, first)) if !first.contains(", ") => format!("{first} {last}"),
                _ => sort.to_owned(),
            }
        }
        _ => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{lucene_terms, readable_name};

    #[test]
    fn search_terms_are_plain_words() {
        assert_eq!(
            lucene_terms("Piano Concerto No. 3, Op. 48"),
            "Piano Concerto No 3 Op 48"
        );
        assert_eq!(
            lucene_terms("Symphony No. 3 \"Liturgique\" AND (x)"),
            "Symphony No 3 Liturgique x"
        );
        assert_eq!(lucene_terms("Dvořák"), "Dvořák");
    }

    #[test]
    fn names_in_other_scripts_use_their_latin_sort_name() {
        assert_eq!(
            readable_name("矢代秋雄", Some("Yashiro, Akio")),
            "Akio Yashiro"
        );
        assert_eq!(
            readable_name("Игорь Фёдорович Стравинский", Some("Stravinsky, Igor")),
            "Igor Stravinsky"
        );
        // Latin names (accents included) are kept as MusicBrainz has them.
        assert_eq!(
            readable_name("Antonín Dvořák", Some("Dvořák, Antonín")),
            "Antonín Dvořák"
        );
        assert_eq!(
            readable_name("Berliner Philharmoniker", Some("Berliner Philharmoniker")),
            "Berliner Philharmoniker"
        );
        // Without a usable sort name, the original stays.
        assert_eq!(readable_name("矢代秋雄", None), "矢代秋雄");
        assert_eq!(readable_name("矢代秋雄", Some("矢代秋雄")), "矢代秋雄");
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
    pub(super) struct Artist {
        id: String,
        name: String,
        #[serde(rename = "sort-name")]
        sort_name: Option<String>,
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
        pub(super) fn into_model(self) -> Option<MbArtist> {
            let name = super::readable_name(&self.name, self.sort_name.as_deref());
            Some(MbArtist {
                id: Mbid::parse(&self.id).ok()?,
                name: PersonName::parse(&name).ok()?,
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
            /// Relationship types naming someone who performs on a recording.
            const PERFORMING: &[&str] = &[
                "performer",
                "instrument",
                "vocal",
                "conductor",
                "performing orchestra",
                "chorus master",
                "concertmaster",
            ];
            let mut related: Vec<MbArtist> = Vec::new();
            let mut works = Vec::new();
            for relation in self.relations {
                match (relation.kind.as_str(), relation.artist, relation.work) {
                    ("performance", _, Some(work)) => works.extend(work.into_model()),
                    (kind, Some(artist), _) if PERFORMING.contains(&kind) => {
                        if let Some(artist) = artist.into_model()
                            && !related.iter().any(|a| a.id == artist.id)
                        {
                            related.push(artist);
                        }
                    }
                    _ => {}
                }
            }
            let performers = if related.is_empty() {
                self.artist_credit
                    .into_iter()
                    .filter_map(|c| c.artist.into_model())
                    .collect()
            } else {
                related
            };
            Some(MbRecording {
                id: Mbid::parse(&self.id).ok()?,
                title: Title::parse(&self.title).ok()?,
                performers,
                works,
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
