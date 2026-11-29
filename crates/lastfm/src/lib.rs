//! A small client for the parts of the Last.fm API Semitone uses: reading a
//! user's scrobble history (`user.getRecentTracks`) and looking up track
//! durations (`track.getInfo`), which scrobbles do not carry.
//!
//! Both methods are public reads that need only an API key. Last.fm's JSON
//! has quirks this client absorbs: numbers arrive as strings, a list of one
//! is sent as a bare object, and the track being played right now appears
//! (without a date) at the top of the history.

use std::time::Duration;

use reqwest::StatusCode;
use semitone_domain::{
    catalog::{Mbid, PersonName, Title},
    listening::ListeningTime,
};
use serde::Deserialize;
use thiserror::Error;
use time::OffsetDateTime;
use url::Url;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// The most scrobbles Last.fm returns per page.
pub const PAGE_SIZE: u32 = 200;

#[derive(Debug, Error)]
pub enum LastFmError {
    #[error("Last.fm has no user by that name")]
    UnknownUser,
    #[error("Last.fm rejected the API key")]
    InvalidKey,
    #[error("Last.fm is rate limiting requests")]
    RateLimited,
    #[error("could not reach Last.fm")]
    Transport(#[from] reqwest::Error),
    #[error("unexpected response from Last.fm ({0})")]
    Unexpected(String),
}

/// One scrobble.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scrobble {
    pub at: OffsetDateTime,
    pub artist: PersonName,
    pub title: Title,
    pub album: Option<Title>,
    pub recording: Option<Mbid>,
}

/// One page of a user's history, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryPage {
    pub scrobbles: Vec<Scrobble>,
    pub total_pages: u32,
}

#[derive(Debug, Clone)]
pub struct LastFm {
    http: reqwest::Client,
    base: Url,
    api_key: String,
}

impl LastFm {
    /// A client for the public API.
    pub fn new(api_key: &str) -> Result<Self, LastFmError> {
        let base = Url::parse("https://ws.audioscrobbler.com/2.0/")
            .map_err(|e| LastFmError::Unexpected(e.to_string()))?;
        Self::with_base(api_key, base)
    }

    /// A client for another endpoint (tests, mirrors).
    pub fn with_base(api_key: &str, base: Url) -> Result<Self, LastFmError> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("Semitone/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            base,
            api_key: api_key.to_owned(),
        })
    }

    async fn call<T: for<'de> Deserialize<'de>>(
        &self,
        params: &[(&str, &str)],
    ) -> Result<T, LastFmError> {
        let mut url = self.base.clone();
        url.query_pairs_mut()
            .extend_pairs(params)
            .append_pair("api_key", &self.api_key)
            .append_pair("format", "json");
        let response = self.http.get(url).send().await?;
        let status = response.status();
        let body = response.bytes().await?;
        // Errors come as {"error": n, "message": "…"}, with varying statuses.
        if let Ok(wire::Error { error, message }) = serde_json::from_slice(&body) {
            return Err(match error {
                6 => LastFmError::UnknownUser,
                10 | 26 => LastFmError::InvalidKey,
                29 => LastFmError::RateLimited,
                code => LastFmError::Unexpected(format!("error {code}: {message}")),
            });
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(LastFmError::RateLimited);
        }
        if !status.is_success() {
            return Err(LastFmError::Unexpected(status.to_string()));
        }
        serde_json::from_slice(&body).map_err(|e| LastFmError::Unexpected(e.to_string()))
    }

    /// Page `page` (1-based) of `user`'s scrobbles. The track playing right
    /// now is left out: it is not a scrobble yet.
    pub async fn history(&self, user: &str, page: u32) -> Result<HistoryPage, LastFmError> {
        let page = page.to_string();
        let limit = PAGE_SIZE.to_string();
        let body: wire::RecentTracks = self
            .call(&[
                ("method", "user.getrecenttracks"),
                ("user", user),
                ("page", &page),
                ("limit", &limit),
            ])
            .await?;
        let attr = body.recenttracks.attr;
        Ok(HistoryPage {
            scrobbles: body
                .recenttracks
                .track
                .into_vec()
                .into_iter()
                .filter_map(wire::Track::into_scrobble)
                .collect(),
            total_pages: attr.total_pages.parse().unwrap_or(0),
        })
    }

    /// A track's duration, if Last.fm knows it.
    pub async fn duration(
        &self,
        artist: &str,
        title: &str,
    ) -> Result<Option<ListeningTime>, LastFmError> {
        let body: Result<wire::TrackInfo, _> = self
            .call(&[
                ("method", "track.getinfo"),
                ("artist", artist),
                ("track", title),
                ("autocorrect", "1"),
            ])
            .await;
        match body {
            Ok(info) => Ok(info
                .track
                .duration
                .parse::<u64>()
                .ok()
                .filter(|&ms| ms > 0)
                .map(ListeningTime::from_millis)),
            // An unknown track is not an error for a lookup.
            Err(LastFmError::Unexpected(message)) if message.starts_with("error 6:") => Ok(None),
            Err(err) => Err(err),
        }
    }
}

mod wire {
    use semitone_domain::catalog::{Mbid, PersonName, Title};
    use serde::Deserialize;
    use time::OffsetDateTime;

    #[derive(Deserialize)]
    pub(super) struct Error {
        pub(super) error: u32,
        #[serde(default)]
        pub(super) message: String,
    }

    /// A list that Last.fm sends as a bare object when it has one element.
    #[derive(Deserialize)]
    #[serde(untagged)]
    pub(super) enum OneOrMany<T> {
        Many(Vec<T>),
        One(T),
    }

    impl<T> OneOrMany<T> {
        pub(super) fn into_vec(self) -> Vec<T> {
            match self {
                Self::Many(items) => items,
                Self::One(item) => vec![item],
            }
        }
    }

    #[derive(Deserialize)]
    pub(super) struct RecentTracks {
        pub(super) recenttracks: Recent,
    }

    #[derive(Deserialize)]
    pub(super) struct Recent {
        pub(super) track: OneOrMany<Track>,
        #[serde(rename = "@attr")]
        pub(super) attr: Attr,
    }

    #[derive(Deserialize)]
    pub(super) struct Attr {
        #[serde(rename = "totalPages")]
        pub(super) total_pages: String,
    }

    #[derive(Deserialize)]
    pub(super) struct Text {
        #[serde(rename = "#text", default)]
        text: String,
    }

    #[derive(Deserialize)]
    struct Date {
        uts: String,
    }

    #[derive(Deserialize)]
    pub(super) struct Track {
        name: String,
        artist: Text,
        album: Option<Text>,
        #[serde(default)]
        mbid: String,
        date: Option<Date>,
    }

    impl Track {
        pub(super) fn into_scrobble(self) -> Option<super::Scrobble> {
            // No date: the track playing right now.
            let at = OffsetDateTime::from_unix_timestamp(self.date?.uts.parse().ok()?).ok()?;
            Some(super::Scrobble {
                at,
                artist: PersonName::parse(&self.artist.text).ok()?,
                title: Title::parse(&self.name).ok()?,
                album: self.album.and_then(|a| Title::parse(&a.text).ok()),
                recording: Mbid::parse(&self.mbid).ok(),
            })
        }
    }

    #[derive(Deserialize)]
    pub(super) struct TrackInfo {
        pub(super) track: Info,
    }

    #[derive(Deserialize)]
    pub(super) struct Info {
        #[serde(default)]
        pub(super) duration: String,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, query_param},
    };

    use super::*;

    fn client(server: &MockServer) -> LastFm {
        LastFm::with_base(
            "key",
            Url::parse(&format!("{}/2.0/", server.uri())).unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn history_pages_skip_the_track_playing_now() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(query_param("method", "user.getrecenttracks"))
            .and(query_param("user", "clara"))
            .and(query_param("page", "2"))
            .and(query_param("api_key", "key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "recenttracks": {
                "track": [
                    { "name": "Chaconne", "artist": { "#text": "Hilary Hahn", "mbid": "" }, "album": { "#text": "Bach: Partitas", "mbid": "" },
                      "mbid": "", "@attr": { "nowplaying": "true" } },
                    { "name": "Aria", "artist": { "#text": "Glenn Gould", "mbid": "" }, "album": { "#text": "", "mbid": "" },
                      "mbid": "0b9b1a8e-4b33-4b1a-8f0b-7a2c45a9e6c1", "date": { "uts": "1700000000", "#text": "14 Nov 2023, 22:13" } }
                ],
                "@attr": { "user": "clara", "page": "2", "perPage": "200", "totalPages": "7", "total": "1234" } } })))
            .mount(&server)
            .await;
        let page = client(&server).history("clara", 2).await.unwrap();
        assert_eq!(page.total_pages, 7);
        assert_eq!(page.scrobbles.len(), 1);
        let aria = &page.scrobbles[0];
        assert_eq!(
            (
                aria.title.as_str(),
                aria.artist.as_str(),
                aria.album.is_none()
            ),
            ("Aria", "Glenn Gould", true)
        );
        assert_eq!(aria.at.unix_timestamp(), 1_700_000_000);
        assert!(aria.recording.is_some());
    }

    #[tokio::test]
    async fn a_single_scrobble_and_errors_are_understood() {
        let server = MockServer::start().await;
        Mock::given(query_param("user", "solo"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "recenttracks": {
                "track": { "name": "Aria", "artist": { "#text": "Glenn Gould" }, "date": { "uts": "1" } },
                "@attr": { "totalPages": "1" } } })))
            .mount(&server)
            .await;
        Mock::given(query_param("user", "nobody"))
            .respond_with(
                ResponseTemplate::new(404)
                    .set_body_json(json!({ "error": 6, "message": "User not found" })),
            )
            .mount(&server)
            .await;
        let lastfm = client(&server);
        assert_eq!(lastfm.history("solo", 1).await.unwrap().scrobbles.len(), 1);
        assert!(matches!(
            lastfm.history("nobody", 1).await,
            Err(LastFmError::UnknownUser)
        ));
    }

    #[tokio::test]
    async fn durations_come_from_track_info() {
        let server = MockServer::start().await;
        Mock::given(query_param("method", "track.getinfo"))
            .and(query_param("track", "Aria"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "track": { "name": "Aria", "duration": "184000" } })),
            )
            .mount(&server)
            .await;
        Mock::given(query_param("method", "track.getinfo"))
            .and(query_param("track", "Unknown"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "track": { "name": "Unknown", "duration": "0" } })),
            )
            .mount(&server)
            .await;
        let lastfm = client(&server);
        assert_eq!(
            lastfm.duration("Glenn Gould", "Aria").await.unwrap(),
            Some(ListeningTime::from_secs(184))
        );
        assert_eq!(
            lastfm.duration("Glenn Gould", "Unknown").await.unwrap(),
            None
        );
    }
}
