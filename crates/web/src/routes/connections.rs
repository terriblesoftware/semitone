//! Connecting external music services.
//!
//! Starting the Spotify flow is a plain link (GET), not a form: browsers
//! apply the CSP `form-action` directive to the redirect that follows a form
//! submission, which would block the hop to accounts.spotify.com. Starting
//! an authorization is harmless to trigger cross-site; the callback is what
//! must be (and is) bound to this session, via the OAuth `state`.

use crate::extract::Query;
use axum::{
    Router,
    extract::State,
    response::Redirect,
    routing::{get, post},
};
use semitone_app::{App, ConnectSpotifyError, PendingAuthorization};
use serde::Deserialize;
use tower_sessions::Session;

use crate::{WebState, auth::SignedIn, error::WebError, flash::Flash, format::sentence};

/// Session key for the authorization in flight.
const PENDING_KEY: &str = "spotify_pending";

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/connections/spotify/authorize", get(authorize))
        .route("/connections/spotify/callback", get(callback))
        .route("/connections/spotify/disconnect", post(disconnect))
}

async fn authorize(
    State(app): State<App>,
    SignedIn(_): SignedIn,
    session: Session,
) -> Result<Redirect, WebError> {
    match app.spotify().begin_connection() {
        Ok(redirect) => {
            session.insert(PENDING_KEY, redirect.pending).await?;
            Ok(Redirect::to(redirect.url.as_str()))
        }
        Err(ConnectSpotifyError::NotConfigured) => Err(WebError::NotFound),
        Err(err) => Err(WebError::Internal(err.into())),
    }
}

/// What Spotify appends to the redirect URI: `code` on success, `error`
/// (e.g. `access_denied`) otherwise; `state` either way.
#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    error: Option<String>,
    #[serde(default)]
    state: String,
}

async fn callback(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    Query(query): Query<CallbackQuery>,
) -> Result<Redirect, WebError> {
    // One-shot: a pending authorization is consumed by its first callback.
    let pending: Option<PendingAuthorization> = session.remove(PENDING_KEY).await?;

    let flash = match (pending, query.code, query.error) {
        (_, _, Some(error)) if error == "access_denied" => {
            Flash::alert("Spotify access was not granted, so nothing was connected.")
        }
        (_, _, Some(error)) => Flash::alert(format!("Spotify reported an error: {error}.")),
        (Some(pending), Some(code), None) => {
            match app
                .spotify()
                .complete_connection(&user, pending, &query.state, &code)
                .await
            {
                Ok(connection) => Flash::notice(format!(
                    "Connected to Spotify as {}. Your listening will now be tracked.",
                    connection
                        .display_name
                        .unwrap_or(connection.spotify_user_id)
                )),
                Err(ConnectSpotifyError::Internal(err)) => return Err(err.into()),
                Err(ConnectSpotifyError::NotConfigured) => return Err(WebError::NotFound),
                Err(other) => Flash::alert(sentence(&other.to_string())),
            }
        }
        _ => Flash::alert("That Spotify authorization could not be verified. Please try again."),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/settings"))
}

async fn disconnect(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
) -> Result<Redirect, WebError> {
    app.spotify().disconnect(&user).await?;
    Flash::notice("Spotify disconnected. Your listening history is kept.")
        .set(&session)
        .await?;
    Ok(Redirect::to("/settings"))
}
