use askama::Template;
use axum::{
    Router,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};

use crate::{
    WebState,
    error::WebError,
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new().route("/", get(page))
}

/// The front page for visitors.
#[derive(Template)]
#[template(path = "home.html")]
struct HomePage {
    chrome: Chrome,
}

/// Visitors get the introduction; signed-in users their own profile, which
/// is their dashboard (now playing, recent listens, rankings).
async fn page(chrome: Chrome) -> Result<Response, WebError> {
    if let Some(viewer) = &chrome.viewer {
        return Ok(Redirect::to(&format!("/user/{}", viewer.username)).into_response());
    }
    render(&HomePage { chrome })
}
