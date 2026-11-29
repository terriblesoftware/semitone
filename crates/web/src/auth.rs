//! Who is making this request: session-backed authentication extractors.

use axum::{
    extract::FromRequestParts,
    http::request::Parts,
    response::{IntoResponse, Redirect, Response},
};
use semitone_domain::{UserId, account::User};
use tower_sessions::Session;

use crate::{WebState, error::WebError};

/// Session key holding the signed-in user's id. The session stores nothing
/// else about the user: the account is reloaded on every request, so role
/// changes and disabling take effect immediately.
const USER_KEY: &str = "user";

/// The signed-in, active user making this request, if any.
///
/// Resolved at most once per request and cached in the request extensions,
/// so any number of extractors can depend on it.
#[derive(Debug, Clone)]
pub(crate) struct Viewer(pub(crate) Option<User>);

impl FromRequestParts<WebState> for Viewer {
    type Rejection = WebError;

    async fn from_request_parts(parts: &mut Parts, state: &WebState) -> Result<Self, WebError> {
        if let Some(cached) = parts.extensions.get::<Self>() {
            return Ok(cached.clone());
        }
        let session = session(parts)?;
        let user = match session.get::<UserId>(USER_KEY).await? {
            None => None,
            Some(id) => match state.app.accounts().user(id).await? {
                Some(user) if user.is_active() => Some(user),
                // Deleted or disabled since signing in: end the session.
                _ => {
                    session.flush().await?;
                    None
                }
            },
        };
        let viewer = Self(user);
        parts.extensions.insert(viewer.clone());
        Ok(viewer)
    }
}

/// A signed-in user. Requests without one are redirected to sign in, and
/// sent back to where they were afterwards.
#[derive(Debug, Clone)]
pub(crate) struct SignedIn(pub(crate) User);

impl FromRequestParts<WebState> for SignedIn {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &WebState) -> Result<Self, Response> {
        match Viewer::from_request_parts(parts, state).await {
            Ok(Viewer(Some(user))) => Ok(Self(user)),
            Ok(Viewer(None)) => {
                let here = parts.uri.path_and_query().map_or("/", |pq| pq.as_str());
                let query = serde_urlencoded::to_string([("next", here)]).unwrap_or_default();
                Err(Redirect::to(&format!("/login?{query}")).into_response())
            }
            Err(err) => Err(err.into_response()),
        }
    }
}

fn session(parts: &Parts) -> Result<Session, WebError> {
    parts
        .extensions
        .get::<Session>()
        .cloned()
        .ok_or_else(|| WebError::Internal("session layer is not installed".into()))
}

/// Binds `session` to `user`, under a fresh session id to prevent fixation.
pub(crate) async fn sign_in(session: &Session, user: &User) -> Result<(), WebError> {
    session.cycle_id().await?;
    session.insert(USER_KEY, user.id).await?;
    Ok(())
}

pub(crate) async fn sign_out(session: &Session) -> Result<(), WebError> {
    session.flush().await?;
    Ok(())
}
