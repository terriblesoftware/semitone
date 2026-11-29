//! Public user profiles.

use askama::Template;
use axum::{
    Router,
    extract::{Path, State},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use semitone_app::App;
use semitone_domain::{
    account::{Permission, Role, User, Username},
    listening::{ListeningTime, ScrobbleCount},
};

use crate::{
    WebState,
    auth::Viewer,
    error::WebError,
    format,
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new().route("/user/{username}", get(page))
}

#[derive(Template)]
#[template(path = "profile.html")]
struct ProfilePage {
    chrome: Chrome,
    profile: ProfileView,
    is_own: bool,
}

struct ProfileView {
    username: String,
    public_name: String,
    has_display_name: bool,
    role_badge: Option<&'static str>,
    joined: String,
    disabled: bool,
    listening_time: ListeningTime,
    scrobbles: ScrobbleCount,
}

impl ProfileView {
    fn new(user: &User) -> Self {
        Self {
            username: user.username.to_string(),
            public_name: user.public_name().to_owned(),
            has_display_name: user.display_name.is_some(),
            role_badge: (user.role != Role::User).then_some(user.role.label()),
            joined: format::date(user.created_at),
            disabled: !user.is_active(),
            // Listening data arrives with the Spotify integration (M1).
            listening_time: ListeningTime::ZERO,
            scrobbles: ScrobbleCount::ZERO,
        }
    }
}

async fn page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    Path(handle): Path<String>,
) -> Result<Response, WebError> {
    let username = Username::parse(&handle).map_err(|_| WebError::NotFound)?;
    let user = app
        .user_by_username(&username)
        .await?
        .ok_or(WebError::NotFound)?;

    // Disabled accounts are hidden from everyone but admins.
    let sees_disabled = viewer
        .as_ref()
        .is_some_and(|v| v.can(Permission::ManageUsers));
    if !user.is_active() && !sees_disabled {
        return Err(WebError::NotFound);
    }
    // One canonical URL per profile, in the casing its owner chose.
    if handle != user.username.as_str() {
        return Ok(Redirect::permanent(&format!("/user/{}", user.username)).into_response());
    }

    render(&ProfilePage {
        chrome: Chrome::for_viewer(viewer.as_ref()),
        is_own: viewer.as_ref().is_some_and(|v| v.id == user.id),
        profile: ProfileView::new(&user),
    })
}
