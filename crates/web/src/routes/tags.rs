//! Tagging catalog entries by vote. The section is swapped in place by
//! htmx and works as plain forms without JavaScript.

use crate::extract::{Form, Path};
use askama::Template;
use axum::{
    Router,
    extract::State,
    response::{IntoResponse, Redirect, Response},
    routing::post,
};
use semitone_app::{App, TagError};
use semitone_domain::{
    account::User,
    tag::{AppliedTag, TagKind, Tagged, Vote},
};
use serde::Deserialize;
use tower_sessions::Session;

use crate::{
    WebState, auth::SignedIn, error::WebError, flash::Flash, format, htmx::Origin, page::render,
};

pub(super) fn routes() -> Router<WebState> {
    Router::new().route("/tags/{kind}/{id}", post(vote))
}

/// The tags on one catalog entry, with voting controls for signed-in viewers.
#[derive(Template)]
#[template(path = "tag_section.html")]
pub(super) struct TagSection {
    action: String,
    tags: Vec<TagView>,
    signed_in: bool,
    kinds: Vec<(&'static str, &'static str)>,
    error: Option<String>,
}

struct TagView {
    name: String,
    kind: &'static str,
    score: i64,
    voted_up: bool,
    voted_down: bool,
}

impl TagSection {
    pub(super) async fn load(
        app: &App,
        target: Tagged,
        viewer: Option<&User>,
    ) -> Result<Self, WebError> {
        let tags = app.tags().on(target, viewer).await?;
        Ok(Self::new(target, tags, viewer.is_some()))
    }

    fn new(target: Tagged, tags: Vec<AppliedTag>, signed_in: bool) -> Self {
        Self {
            action: format!("/tags/{}/{}", target.kind(), target.id()),
            tags: tags
                .into_iter()
                .map(|t| TagView {
                    kind: t.kind.label(),
                    score: t.score,
                    voted_up: t.mine == Some(Vote::Up),
                    voted_down: t.mine == Some(Vote::Down),
                    name: t.name.to_string(),
                })
                .collect(),
            signed_in,
            kinds: TagKind::ALL
                .into_iter()
                .map(|k| (k.as_str(), k.label()))
                .collect(),
            error: None,
        }
    }
}

#[derive(Deserialize)]
struct VoteForm {
    name: String,
    /// Only used when the tag is new.
    #[serde(default)]
    kind: Option<String>,
    vote: VoteChoice,
}

/// What a tag button asks for.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum VoteChoice {
    Up,
    Down,
    Withdraw,
}

async fn vote(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    origin: Origin,
    Path((kind, id)): Path<(String, i64)>,
    Form(form): Form<VoteForm>,
) -> Result<Response, WebError> {
    let target = Tagged::parse(&kind, id).ok_or(WebError::NotFound)?;
    let tag_kind = form
        .kind
        .as_deref()
        .and_then(TagKind::parse)
        .unwrap_or(TagKind::Other);
    let tags = app.tags();
    let outcome = match form.vote {
        VoteChoice::Up => {
            tags.vote(&user, target, &form.name, tag_kind, Vote::Up)
                .await
        }
        VoteChoice::Down => {
            tags.vote(&user, target, &form.name, tag_kind, Vote::Down)
                .await
        }
        VoteChoice::Withdraw => tags.withdraw(&user, target, &form.name).await,
    };
    let error = match outcome {
        Ok(()) => None,
        Err(TagError::Unknown) => return Err(WebError::NotFound),
        Err(TagError::Internal(err)) => return Err(err.into()),
        Err(TagError::InvalidName(err)) => Some(format::sentence(&err.to_string())),
    };
    match origin {
        Origin::Htmx => {
            let mut section = TagSection::load(&app, target, Some(&user)).await?;
            section.error = error;
            render(&section)
        }
        Origin::Browser => {
            if let Some(error) = error {
                Flash::alert(error).set(&session).await?;
            }
            Ok(Redirect::to(&format!("/{}/{id}#tags", target.kind())).into_response())
        }
    }
}
