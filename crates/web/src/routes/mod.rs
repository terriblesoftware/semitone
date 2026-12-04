//! Route table. Each module owns the routes for one area of the site.

mod account;
mod admin;
mod browse;
mod catalog;
mod charts;
mod connections;
mod curation;
mod editing;
mod export;
mod home;
mod listens;
mod loves;
mod people;
mod pick;
mod profile;
mod ranking;
mod reports;
mod settings;
mod sso;
mod tags;

use axum::{Router, extract::State, http::StatusCode, routing::get};
use semitone_app::App;

use crate::{WebState, assets, error::WebError};

pub(crate) fn router() -> Router<WebState> {
    Router::new()
        .merge(home::routes())
        .merge(account::routes())
        .merge(profile::routes())
        .merge(settings::routes())
        .merge(connections::routes())
        .merge(catalog::routes())
        .merge(curation::routes())
        .merge(export::routes())
        .merge(reports::routes())
        .merge(charts::routes())
        .merge(browse::routes())
        .merge(loves::routes())
        .merge(listens::routes())
        .merge(people::routes())
        .merge(tags::routes())
        .merge(sso::routes())
        .merge(pick::routes())
        .merge(editing::routes())
        .merge(admin::routes())
        .merge(assets::routes())
        .merge(crate::api::routes())
        .route("/healthz", get(health))
        .fallback(not_found)
}

async fn health(State(app): State<App>) -> StatusCode {
    match app.health().await {
        Ok(()) => StatusCode::OK,
        Err(err) => {
            tracing::warn!(error = %err, "health check failed");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

async fn not_found() -> WebError {
    WebError::NotFound
}
