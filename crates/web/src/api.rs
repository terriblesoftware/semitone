//! A ListenBrainz-compatible submission API, so existing players and
//! plugins (Navidrome, Pano Scrobbler, the Jellyfin ListenBrainz plugin, …)
//! can submit listens by pointing their "custom ListenBrainz server" here.
//!
//! Implemented: `POST /1/submit-listens` (`single`, `import`; `playing_now`
//! is accepted and ignored) and `GET /1/validate-token`, authenticated with
//! `Authorization: Token <token>` as ListenBrainz does.

use axum::{
    Json, Router,
    extract::{FromRequestParts, Query, State},
    http::{StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use semitone_app::{App, Submission};
use semitone_domain::{
    account::User,
    api_token::ApiToken,
    catalog::{Isrc, Mbid, PersonName, Title},
    listening::ListeningTime,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;

use crate::WebState;

pub(crate) fn routes() -> Router<WebState> {
    Router::new()
        .route(SUBMIT_LISTENS, post(submit_listens))
        .route(VALIDATE_TOKEN, get(validate_token))
        .route(OPENAPI, get(openapi))
}

const SUBMIT_LISTENS: &str = "/1/submit-listens";
const VALIDATE_TOKEN: &str = "/1/validate-token";
/// Where the API's `OpenAPI` document is served.
const OPENAPI: &str = "/1/openapi.json";

/// The API's `OpenAPI` 3.1 description, checked against the routes in tests.
const OPENAPI_DOCUMENT: &str = include_str!("openapi.json");

async fn openapi() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        OPENAPI_DOCUMENT,
    )
}

/// ListenBrainz's limit on listens per request.
const MAX_LISTENS: usize = 1000;

/// An API failure, in ListenBrainz's JSON error shape.
#[derive(Debug)]
struct ApiError(StatusCode, &'static str);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(json!({ "code": self.0.as_u16(), "error": self.1 })),
        )
            .into_response()
    }
}

impl From<semitone_app::InternalError> for ApiError {
    fn from(err: semitone_app::InternalError) -> Self {
        tracing::error!(error = %err, "API request failed");
        Self(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.")
    }
}

fn presented_token(parts: &Parts) -> Option<ApiToken> {
    let value = parts.headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value
        .strip_prefix("Token ")
        .or_else(|| value.strip_prefix("token "))?;
    ApiToken::parse(token).ok()
}

/// The user a request's API token belongs to.
struct ApiUser(User);

impl FromRequestParts<WebState> for ApiUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &WebState) -> Result<Self, ApiError> {
        let token = presented_token(parts).ok_or(ApiError(
            StatusCode::UNAUTHORIZED,
            "You need to provide an Authorization header.",
        ))?;
        state
            .app
            .submissions()
            .authenticate(&token)
            .await?
            .map(Self)
            .ok_or(ApiError(
                StatusCode::UNAUTHORIZED,
                "Invalid authorization token.",
            ))
    }
}

#[derive(Deserialize)]
struct SubmitBody {
    listen_type: ListenType,
    #[serde(default)]
    payload: Vec<ListenPayload>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ListenType {
    Single,
    Import,
    PlayingNow,
}

#[derive(Deserialize)]
struct ListenPayload {
    listened_at: Option<i64>,
    track_metadata: TrackMetadata,
}

#[derive(Deserialize)]
struct TrackMetadata {
    artist_name: String,
    track_name: String,
    release_name: Option<String>,
    #[serde(default)]
    additional_info: AdditionalInfo,
}

#[derive(Deserialize, Default)]
struct AdditionalInfo {
    duration_ms: Option<u64>,
    /// Some clients send whole seconds instead.
    duration: Option<u64>,
    recording_mbid: Option<String>,
    isrc: Option<String>,
}

impl ListenPayload {
    /// The submission this payload describes, if it can be represented.
    /// A listen without a duration contributes no listening time, so it is
    /// not recorded.
    fn into_submission(self) -> Option<Submission> {
        let info = self.track_metadata.additional_info;
        let duration = info.duration_ms.or(info.duration.map(|s| s * 1000))?;
        Some(Submission {
            started_at: OffsetDateTime::from_unix_timestamp(self.listened_at?).ok()?,
            artist: PersonName::parse(&self.track_metadata.artist_name).ok()?,
            title: Title::parse(&self.track_metadata.track_name).ok()?,
            release: self
                .track_metadata
                .release_name
                .as_deref()
                .and_then(|r| Title::parse(r).ok()),
            duration: ListeningTime::from_millis(duration),
            recording_mbid: info
                .recording_mbid
                .as_deref()
                .and_then(|m| Mbid::parse(m).ok()),
            isrc: info.isrc.as_deref().and_then(|i| Isrc::parse(i).ok()),
        })
    }
}

#[derive(Serialize)]
struct Status {
    status: &'static str,
}

async fn submit_listens(
    State(app): State<App>,
    ApiUser(user): ApiUser,
    Json(body): Json<SubmitBody>,
) -> Result<Json<Status>, ApiError> {
    if body.payload.len() > MAX_LISTENS {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Too many listens in one request.",
        ));
    }
    if body.listen_type == ListenType::PlayingNow {
        return Ok(Json(Status { status: "ok" }));
    }
    if body.listen_type == ListenType::Single && body.payload.len() != 1 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "A single listen must have exactly one payload.",
        ));
    }
    let total = body.payload.len();
    let submissions: Vec<Submission> = body
        .payload
        .into_iter()
        .filter_map(ListenPayload::into_submission)
        .collect();
    let accepted = app.submissions().submit(&user, &submissions).await?;
    tracing::debug!(user = %user.id, total, recorded = accepted.recorded, "listens submitted");
    Ok(Json(Status { status: "ok" }))
}

#[derive(Deserialize)]
struct ValidateQuery {
    token: Option<String>,
}

async fn validate_token(
    State(app): State<App>,
    Query(query): Query<ValidateQuery>,
    parts: Parts,
) -> Result<Response, ApiError> {
    let token = query
        .token
        .as_deref()
        .and_then(|t| ApiToken::parse(t).ok())
        .or_else(|| presented_token(&parts));
    let user = match token {
        Some(token) => app.submissions().authenticate(&token).await?,
        None => None,
    };
    Ok(match user {
        Some(user) => Json(json!({
            "code": 200, "message": "Token valid.", "valid": true, "user_name": user.username.as_str()
        }))
        .into_response(),
        None => Json(json!({ "code": 200, "message": "Token invalid.", "valid": false })).into_response(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_openapi_document_describes_exactly_the_served_endpoints() {
        let document: serde_json::Value =
            serde_json::from_str(OPENAPI_DOCUMENT).expect("valid JSON");
        assert_eq!(document["openapi"], "3.1.0");
        let paths = document["paths"].as_object().expect("paths");
        let mut described: Vec<(String, String)> = paths
            .iter()
            .flat_map(|(path, ops)| {
                ops.as_object()
                    .into_iter()
                    .flatten()
                    .map(move |(method, _)| (path.clone(), method.clone()))
            })
            .collect();
        described.sort();
        assert_eq!(
            described,
            [
                (SUBMIT_LISTENS.to_owned(), "post".to_owned()),
                (VALIDATE_TOKEN.to_owned(), "get".to_owned())
            ]
        );
        assert_eq!(
            document["components"]["schemas"]["SubmitListens"]["properties"]["payload"]["maxItems"],
            serde_json::json!(MAX_LISTENS)
        );
    }
}
