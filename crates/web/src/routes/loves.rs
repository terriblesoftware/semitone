//! Loving recordings and works: a toggle that htmx swaps in place, and
//! that still works as a plain form without JavaScript.

use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, State},
    response::{IntoResponse, Redirect, Response},
    routing::post,
};
use semitone_app::{App, LoveError};
use semitone_domain::{account::User, love::LoveTarget};
use serde::Deserialize;

use crate::{WebState, auth::SignedIn, error::WebError, htmx::Origin, page::render};

pub(super) fn routes() -> Router<WebState> {
    Router::new().route("/love/{kind}/{id}", post(toggle))
}

/// The love toggle for one entry, as the viewer sees it.
#[derive(Template)]
#[template(path = "love_button.html")]
pub(super) struct LoveButton {
    kind: &'static str,
    id: i64,
    loved: bool,
}

impl LoveButton {
    /// The toggle for `target`, or `None` when signed out.
    pub(super) async fn for_viewer(
        app: &App,
        viewer: Option<&User>,
        target: LoveTarget,
    ) -> Result<Option<Self>, WebError> {
        let Some(viewer) = viewer else {
            return Ok(None);
        };
        let loved = app.loves().is_loved(viewer, target).await?;
        Ok(Some(Self {
            kind: target.kind(),
            id: target.id(),
            loved,
        }))
    }
}

#[derive(Deserialize)]
struct ToggleForm {
    /// The state wanted: "true" to love, "false" to stop.
    loved: bool,
}

async fn toggle(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    origin: Origin,
    Path((kind, id)): Path<(String, i64)>,
    Form(form): Form<ToggleForm>,
) -> Result<Response, WebError> {
    let target = LoveTarget::parse(&kind, id).ok_or(WebError::NotFound)?;
    if form.loved {
        app.loves()
            .love(&user, target)
            .await
            .map_err(|err| match err {
                LoveError::Unknown => WebError::NotFound,
                LoveError::Internal(err) => err.into(),
            })?;
    } else {
        app.loves().unlove(&user, target).await?;
    }
    match origin {
        Origin::Htmx => render(&LoveButton {
            kind: target.kind(),
            id,
            loved: form.loved,
        }),
        Origin::Browser => Ok(Redirect::to(&format!("/{}/{id}", target.kind())).into_response()),
    }
}
