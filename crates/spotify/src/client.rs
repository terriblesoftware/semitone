use std::{fmt, time::Duration as StdDuration};

use reqwest::{Response, StatusCode, header::RETRY_AFTER};
use semitone_domain::catalog::ExternalId;
use serde::de::DeserializeOwned;
use time::Duration;
use url::Url;

use crate::{
    error::SpotifyError,
    model::{
        AccessToken, Playback, RecentPlay, RefreshToken, SpotifyTrack, SpotifyUser, TokenGrant,
    },
    oauth::{AuthorizationCode, OAuthState, PkceVerifier, SCOPES},
    wire,
};

/// A Spotify application's client id: 1–64 ASCII letters and digits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientId(String);

impl ClientId {
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let valid =
            (1..=64).contains(&input.len()) && input.bytes().all(|b| b.is_ascii_alphanumeric());
        valid.then(|| Self(input.to_owned()))
    }
}

/// A Spotify application's client secret.
#[derive(Clone, PartialEq, Eq)]
pub struct ClientSecret(String);

impl ClientSecret {
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let valid = (1..=256).contains(&input.len()) && input.bytes().all(|b| b.is_ascii_graphic());
        valid.then(|| Self(input.to_owned()))
    }
}

impl fmt::Debug for ClientSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClientSecret([redacted])")
    }
}

/// Where Spotify lives. Overridable so tests can point at a fake.
///
/// Invariant: both are `http(s)` URLs ending in `/`, so joining a relative
/// API path onto them always succeeds and keeps their path prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    accounts: Url,
    api: Url,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Spotify endpoints must be http(s) URLs ending in `/`: {0}")]
pub struct InvalidEndpoint(String);

impl Endpoints {
    /// `accounts` serves `authorize` and `api/token`; `api` is the Web API
    /// base (`…/v1/`).
    pub fn new(accounts: Url, api: Url) -> Result<Self, InvalidEndpoint> {
        for url in [&accounts, &api] {
            let valid = matches!(url.scheme(), "http" | "https")
                && url.host().is_some()
                && url.path().ends_with('/')
                && url.query().is_none();
            if !valid {
                return Err(InvalidEndpoint(url.to_string()));
            }
        }
        Ok(Self { accounts, api })
    }

    /// The real Spotify.
    ///
    /// # Panics
    /// Never: the URLs are constants that satisfy the invariant (covered by
    /// a unit test).
    #[must_use]
    pub fn spotify() -> Self {
        Self::new(
            Url::parse("https://accounts.spotify.com/").expect("constant URL"),
            Url::parse("https://api.spotify.com/v1/").expect("constant URL"),
        )
        .expect("constant URLs satisfy the invariant")
    }

    fn accounts(&self, path: &str) -> Url {
        join(&self.accounts, path)
    }

    fn api(&self, path: &str) -> Url {
        join(&self.api, path)
    }
}

/// Joins a relative path onto a validated base. Cannot fail: a relative
/// reference always resolves against an `http(s)` base URL.
fn join(base: &Url, path: &str) -> Url {
    base.join(path)
        .expect("relative paths resolve against an http(s) base")
}

/// A configured Spotify application. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Spotify {
    http: reqwest::Client,
    client_id: ClientId,
    client_secret: ClientSecret,
    redirect_uri: Url,
    endpoints: Endpoints,
}

const REQUEST_TIMEOUT: StdDuration = StdDuration::from_secs(15);

impl Spotify {
    pub fn new(
        client_id: ClientId,
        client_secret: ClientSecret,
        redirect_uri: Url,
        endpoints: Endpoints,
    ) -> Result<Self, SpotifyError> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("Semitone/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            client_id,
            client_secret,
            redirect_uri,
            endpoints,
        })
    }

    /// Where to send the user to grant access.
    #[must_use]
    pub fn authorization_url(&self, state: &OAuthState, verifier: &PkceVerifier) -> Url {
        let mut url = self.endpoints.accounts("authorize");
        url.query_pairs_mut()
            .append_pair("client_id", &self.client_id.0)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", self.redirect_uri.as_str())
            .append_pair("state", state.as_str())
            .append_pair("scope", &SCOPES.join(" "))
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &verifier.challenge());
        url
    }

    /// Exchanges the code from the callback for tokens.
    pub async fn exchange_code(
        &self,
        code: &AuthorizationCode,
        verifier: &PkceVerifier,
    ) -> Result<TokenGrant, SpotifyError> {
        self.token_request(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("code_verifier", verifier.as_str()),
        ])
        .await
    }

    pub async fn refresh(&self, token: &RefreshToken) -> Result<TokenGrant, SpotifyError> {
        self.token_request(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", token.expose()),
        ])
        .await
    }

    pub async fn current_user(&self, token: &AccessToken) -> Result<SpotifyUser, SpotifyError> {
        let response = self
            .http
            .get(self.endpoints.api("me"))
            .bearer_auth(token.expose())
            .send()
            .await?;
        let status = response.status();
        let user: wire::User = api_json(response).await?;
        user.into_model().ok_or_else(|| SpotifyError::Unexpected {
            status,
            detail: "user id is missing or malformed".into(),
        })
    }

    /// One track by id; `None` if Spotify does not know it (or it cannot be
    /// represented, like a local file).
    pub async fn track(
        &self,
        token: &AccessToken,
        id: &ExternalId,
    ) -> Result<Option<SpotifyTrack>, SpotifyError> {
        let response = self
            .http
            .get(self.endpoints.api(&format!("tracks/{id}")))
            .bearer_auth(token.expose())
            .send()
            .await?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST
        ) {
            return Ok(None);
        }
        let item: wire::Item = api_json(response).await?;
        Ok(item.into_track())
    }

    /// Up to 50 most recently finished plays, optionally only those after
    /// `after`, oldest first.
    pub async fn recently_played(
        &self,
        token: &AccessToken,
        after: Option<time::OffsetDateTime>,
    ) -> Result<Vec<RecentPlay>, SpotifyError> {
        let mut url = self.endpoints.api("me/player/recently-played");
        url.query_pairs_mut().append_pair("limit", "50");
        if let Some(after) = after {
            let millis = after.unix_timestamp_nanos() / 1_000_000;
            url.query_pairs_mut()
                .append_pair("after", &millis.to_string());
        }
        let response = self
            .http
            .get(url)
            .bearer_auth(token.expose())
            .send()
            .await?;
        let recent: wire::RecentlyPlayed = api_json(response).await?;
        Ok(recent.into_model())
    }

    pub async fn currently_playing(&self, token: &AccessToken) -> Result<Playback, SpotifyError> {
        let response = self
            .http
            .get(self.endpoints.api("me/player/currently-playing"))
            .bearer_auth(token.expose())
            .send()
            .await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(Playback::Nothing);
        }
        let playing: wire::CurrentlyPlaying = api_json(response).await?;
        Ok(playing.into_model())
    }

    async fn token_request(&self, form: &[(&str, &str)]) -> Result<TokenGrant, SpotifyError> {
        let response = self
            .http
            .post(self.endpoints.accounts("api/token"))
            .basic_auth(&self.client_id.0, Some(&self.client_secret.0))
            .form(form)
            .send()
            .await?;
        let status = response.status();
        if status.is_success() {
            let token: wire::TokenResponse = response
                .json()
                .await
                .map_err(|e| decode_error(status, &e))?;
            return Ok(TokenGrant {
                access: AccessToken::new(token.access_token),
                refresh: token.refresh_token.map(RefreshToken::new),
                expires_in: Duration::seconds(token.expires_in),
            });
        }
        if let Some(error) = classify_common(&response) {
            return Err(error);
        }
        let body = response.text().await.unwrap_or_default();
        match serde_json_error(&body) {
            Some(oauth) if oauth.error == "invalid_grant" => Err(SpotifyError::InvalidGrant(
                oauth.error_description.unwrap_or(oauth.error),
            )),
            Some(oauth) => Err(SpotifyError::Unexpected {
                status,
                detail: format!(
                    "{}: {}",
                    oauth.error,
                    oauth.error_description.unwrap_or_default()
                ),
            }),
            None => Err(SpotifyError::Unexpected {
                status,
                detail: truncate(&body),
            }),
        }
    }
}

/// Decodes a successful Web API response, or classifies the failure.
async fn api_json<T: DeserializeOwned>(response: Response) -> Result<T, SpotifyError> {
    let status = response.status();
    if status.is_success() {
        return response.json().await.map_err(|e| decode_error(status, &e));
    }
    if let Some(error) = classify_common(&response) {
        return Err(error);
    }
    let body = response.text().await.unwrap_or_default();
    let message = parse_api_error(&body).unwrap_or_else(|| truncate(&body));
    Err(match status {
        StatusCode::UNAUTHORIZED => SpotifyError::Unauthorized,
        StatusCode::FORBIDDEN => SpotifyError::Forbidden(message),
        _ => SpotifyError::Unexpected {
            status,
            detail: message,
        },
    })
}

/// Failures that mean the same thing on every endpoint.
fn classify_common(response: &Response) -> Option<SpotifyError> {
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|secs| secs.trim().parse::<i64>().ok())
            .map(Duration::seconds);
        return Some(SpotifyError::RateLimited { retry_after });
    }
    status
        .is_server_error()
        .then_some(SpotifyError::Unavailable(status))
}

fn decode_error(status: StatusCode, err: &reqwest::Error) -> SpotifyError {
    SpotifyError::Unexpected {
        status,
        detail: format!("undecodable body: {err}"),
    }
}

fn serde_json_error(body: &str) -> Option<wire::OAuthErrorResponse> {
    serde_json::from_str(body).ok()
}

fn parse_api_error(body: &str) -> Option<String> {
    serde_json::from_str::<wire::ApiErrorResponse>(body)
        .ok()
        .and_then(|e| e.error.message)
}

fn truncate(body: &str) -> String {
    const MAX: usize = 300;
    match body.char_indices().nth(MAX) {
        Some((cut, _)) => format!("{}…", &body[..cut]),
        None => body.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_are_validated() {
        let _ = Endpoints::spotify();
        let url = |s: &str| Url::parse(s).unwrap();
        let good = url("https://accounts.example/");
        assert!(Endpoints::new(good.clone(), url("https://api.example/v1/")).is_ok());
        for bad in [
            "https://api.example/v1",
            "mailto:a@b.c",
            "https://api.example/?q=1",
        ] {
            assert!(Endpoints::new(good.clone(), url(bad)).is_err(), "{bad}");
        }
    }
}
