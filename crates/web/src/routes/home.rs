use askama::Template;
use axum::{Router, response::Response, routing::get};

use crate::{
    WebState,
    error::WebError,
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new().route("/", get(page))
}

#[derive(Template)]
#[template(path = "home.html")]
struct HomePage {
    chrome: Chrome,
}

async fn page(chrome: Chrome) -> Result<Response, WebError> {
    render(&HomePage { chrome })
}
