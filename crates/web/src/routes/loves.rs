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

use crate::{
    WebState, auth::SignedIn, error::WebError, htmx::Origin, page::render, redirect::LocalPath,
};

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
    /// An icon-only heart, for rows in lists.
    compact: bool,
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
            compact: false,
        }))
    }

    /// An icon-only heart for a row, whose loved state is already known.
    pub(super) fn compact(target: LoveTarget, loved: bool) -> Self {
        Self {
            kind: target.kind(),
            id: target.id(),
            loved,
            compact: true,
        }
    }
}

#[derive(Deserialize)]
struct ToggleForm {
    /// The state wanted: "true" to love, "false" to stop.
    loved: bool,
    /// Set by icon-only toggles, so the swapped-in one stays compact.
    #[serde(default)]
    compact: bool,
    /// Where a plain (non-htmx) form returns to.
    return_to: Option<String>,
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
            compact: form.compact,
        }),
        Origin::Browser => {
            let back = form.return_to.as_deref().and_then(LocalPath::parse);
            let entity = format!("/{}/{id}", target.kind());
            Ok(
                Redirect::to(back.as_ref().map_or(entity.as_str(), LocalPath::as_str))
                    .into_response(),
            )
        }
    }
}
