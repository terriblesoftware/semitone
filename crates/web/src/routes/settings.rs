//! Self-service account settings.

use askama::Template;
use axum::{
    Form, Router,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use semitone_app::{App, ChangePasswordError};
use semitone_domain::{
    account::{DisplayName, User},
    credentials::{NewPassword, PasswordAttempt},
};
use serde::Deserialize;
use tower_sessions::Session;

use crate::{
    WebState,
    auth::{self, SignedIn},
    error::WebError,
    form::{FieldErrors, optional},
    page::{Chrome, render, render_with},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/settings", get(page))
        .route("/settings/profile", post(update_profile))
        .route("/settings/password", post(change_password))
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    chrome: Chrome,
    username: String,
    display_name: String,
    profile_errors: FieldErrors,
    password_errors: FieldErrors,
    notice: Option<&'static str>,
}

impl SettingsPage {
    fn new(chrome: Chrome, user: &User) -> Self {
        Self {
            chrome,
            username: user.username.to_string(),
            display_name: user
                .display_name
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            profile_errors: FieldErrors::default(),
            password_errors: FieldErrors::default(),
            notice: None,
        }
    }
}

/// Which section was just saved (post/redirect/get).
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Saved {
    Profile,
    Password,
}

#[derive(Deserialize)]
struct SettingsQuery {
    saved: Option<Saved>,
}

async fn page(
    SignedIn(user): SignedIn,
    chrome: Chrome,
    Query(query): Query<SettingsQuery>,
) -> Result<Response, WebError> {
    let mut page = SettingsPage::new(chrome, &user);
    page.notice = query.saved.map(|saved| match saved {
        Saved::Profile => "Profile saved.",
        Saved::Password => "Password changed.",
    });
    render(&page)
}

#[derive(Deserialize)]
struct ProfileForm {
    display_name: String,
}

async fn update_profile(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    chrome: Chrome,
    Form(form): Form<ProfileForm>,
) -> Result<Response, WebError> {
    let mut errors = FieldErrors::default();
    let display_name = errors.check(
        "display_name",
        optional(&form.display_name, DisplayName::parse),
    );

    let Some((display_name,)) = errors.complete((display_name,)) else {
        let mut page = SettingsPage::new(chrome, &user);
        page.display_name = form.display_name;
        page.profile_errors = errors;
        return render_with(StatusCode::UNPROCESSABLE_ENTITY, &page);
    };

    if app
        .update_display_name(&user, display_name)
        .await?
        .is_some()
    {
        Ok(Redirect::to("/settings?saved=profile").into_response())
    } else {
        // The account vanished mid-request.
        auth::sign_out(&session).await?;
        Ok(Redirect::to("/login").into_response())
    }
}

#[derive(Deserialize)]
struct PasswordForm {
    current_password: String,
    new_password: String,
    new_password_confirm: String,
}

async fn change_password(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    chrome: Chrome,
    Form(form): Form<PasswordForm>,
) -> Result<Response, WebError> {
    let mut errors = FieldErrors::default();
    let current = errors.check(
        "current_password",
        PasswordAttempt::new(form.current_password),
    );
    if form.new_password != form.new_password_confirm {
        errors.add("new_password_confirm", "Passwords do not match.");
    }
    let new = errors.check("new_password", NewPassword::new(form.new_password));

    if let Some((current, new)) = errors.complete((current, new)) {
        match app.change_password(&user, current, new).await {
            Ok(()) => return Ok(Redirect::to("/settings?saved=password").into_response()),
            Err(ChangePasswordError::WrongPassword) => {
                errors.add("current_password", "That is not your current password.");
            }
            Err(ChangePasswordError::Internal(err)) => return Err(err.into()),
        }
    }

    let mut page = SettingsPage::new(chrome, &user);
    page.password_errors = errors;
    render_with(StatusCode::UNPROCESSABLE_ENTITY, &page)
}
