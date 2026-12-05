//! Bookmarked people and listening comparisons, both on request only.

use crate::extract::{Form, Path};
use askama::Template;
use axum::{
    Router,
    extract::State,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use semitone_app::{App, PeopleError};
use semitone_domain::{account::User, listening::ListeningTime};
use serde::Deserialize;

use super::profile::visible_user;
use crate::{
    WebState,
    auth::SignedIn,
    error::WebError,
    htmx::Origin,
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/bookmarks", get(bookmarks))
        .route("/user/{username}/bookmark", post(toggle))
        .route("/user/{username}/compare", get(compare))
}

impl From<PeopleError> for WebError {
    fn from(err: PeopleError) -> Self {
        match err {
            PeopleError::NotVisible | PeopleError::OwnProfile => Self::NotFound,
            PeopleError::Internal(err) => err.into(),
        }
    }
}

/// The bookmark toggle on someone's profile.
#[derive(Template)]
#[template(path = "bookmark_button.html")]
pub(super) struct BookmarkButton {
    username: String,
    bookmarked: bool,
}

impl BookmarkButton {
    /// The toggle for `viewer` on `other`'s profile; `None` when signed
    /// out or on one's own profile.
    pub(super) async fn for_viewer(
        app: &App,
        viewer: Option<&User>,
        other: &User,
    ) -> Result<Option<Self>, WebError> {
        let Some(viewer) = viewer.filter(|v| v.id != other.id) else {
            return Ok(None);
        };
        let bookmarked = app.people().is_bookmarked(viewer, other).await?;
        Ok(Some(Self {
            username: other.username.to_string(),
            bookmarked,
        }))
    }
}

#[derive(Deserialize)]
struct ToggleForm {
    bookmarked: bool,
}

async fn toggle(
    State(app): State<App>,
    SignedIn(viewer): SignedIn,
    origin: Origin,
    Path(handle): Path<String>,
    Form(form): Form<ToggleForm>,
) -> Result<Response, WebError> {
    let other = visible_user(&app, Some(&viewer), &handle).await?;
    if form.bookmarked {
        app.people().bookmark(&viewer, &other).await?;
    } else {
        app.people().remove_bookmark(&viewer, &other).await?;
    }
    match origin {
        Origin::Htmx => render(&BookmarkButton {
            username: other.username.to_string(),
            bookmarked: form.bookmarked,
        }),
        Origin::Browser => Ok(Redirect::to(&format!("/user/{}", other.username)).into_response()),
    }
}

#[derive(Template)]
#[template(path = "bookmarks.html")]
struct BookmarksPage {
    chrome: Chrome,
    people: Vec<Person>,
}

struct Person {
    username: String,
    public_name: String,
}

async fn bookmarks(
    State(app): State<App>,
    SignedIn(viewer): SignedIn,
    chrome: Chrome,
) -> Result<Response, WebError> {
    let people = app
        .people()
        .bookmarks(&viewer)
        .await?
        .into_iter()
        .map(|p| Person {
            username: p.username.to_string(),
            public_name: p.public_name().to_owned(),
        })
        .collect();
    render(&BookmarksPage { chrome, people })
}

#[derive(Template)]
#[template(path = "compare.html")]
struct ComparePage {
    chrome: Chrome,
    username: String,
    public_name: String,
    similarity: Option<(u8, &'static str)>,
    artists: Vec<SharedRow>,
    works: Vec<SharedRow>,
}

struct SharedRow {
    href: String,
    title: String,
    mine: ListeningTime,
    theirs: ListeningTime,
}

async fn compare(
    State(app): State<App>,
    SignedIn(viewer): SignedIn,
    chrome: Chrome,
    Path(handle): Path<String>,
) -> Result<Response, WebError> {
    let other = visible_user(&app, Some(&viewer), &handle).await?;
    if handle != other.username.as_str() {
        return Ok(
            Redirect::permanent(&format!("/user/{}/compare", other.username)).into_response(),
        );
    }
    let comparison = app.people().compare(&viewer, &other).await?;
    render(&ComparePage {
        chrome,
        username: other.username.to_string(),
        public_name: other.public_name().to_owned(),
        similarity: comparison.similarity.map(|s| (s.percent(), s.label())),
        artists: comparison
            .artists
            .into_iter()
            .map(|s| SharedRow {
                href: format!("/artist/{}", s.item.id),
                title: s.item.name,
                mine: s.mine,
                theirs: s.theirs,
            })
            .collect(),
        works: comparison
            .works
            .into_iter()
            .map(|s| SharedRow {
                href: format!("/work/{}", s.item.id),
                title: s.item.title,
                mine: s.mine,
                theirs: s.theirs,
            })
            .collect(),
    })
}
