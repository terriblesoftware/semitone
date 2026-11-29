//! Self-service account settings.

use askama::Template;
use axum::{
    Form, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use semitone_app::{App, ChangePasswordError, SpotifyConnection};
use semitone_domain::{
    account::{DisplayName, User},
    connection::ConnectionStatus,
    credentials::{NewPassword, PasswordAttempt},
};
use serde::Deserialize;
use tower_sessions::Session;

use crate::{
    WebState,
    auth::{self, SignedIn},
    error::WebError,
    flash::Flash,
    form::{FieldErrors, optional},
    format,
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
    flash: Option<Flash>,
    username: String,
    display_name: String,
    profile_errors: FieldErrors,
    password_errors: FieldErrors,
    spotify: SpotifySection,
}

/// The state of the Spotify integration, as the settings page shows it.
enum SpotifySection {
    /// The instance has no Spotify app configured.
    Unavailable,
    Disconnected,
    Connected(ConnectedSpotify),
}

struct ConnectedSpotify {
    name: String,
    since: String,
    /// Spotify no longer accepts our access; reconnecting is required.
    revoked: bool,
    problem: Option<String>,
}

impl SpotifySection {
    fn new(enabled: bool, connection: Option<SpotifyConnection>) -> Self {
        match (enabled, connection) {
            (false, _) => Self::Unavailable,
            (true, None) => Self::Disconnected,
            (true, Some(connection)) => Self::Connected(ConnectedSpotify {
                name: connection
                    .display_name
                    .unwrap_or(connection.spotify_user_id),
                since: format::date(connection.connected_at),
                revoked: connection.status == ConnectionStatus::Revoked,
                problem: connection.last_error,
            }),
        }
    }
}

impl SettingsPage {
    async fn load(
        app: &App,
        session: &Session,
        chrome: Chrome,
        user: &User,
    ) -> Result<Self, WebError> {
        Ok(Self {
            chrome,
            flash: Flash::take(session).await?,
            username: user.username.to_string(),
            display_name: user
                .display_name
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            profile_errors: FieldErrors::default(),
            password_errors: FieldErrors::default(),
            spotify: SpotifySection::new(
                app.spotify().is_enabled(),
                app.spotify().connection(user).await?,
            ),
        })
    }
}

async fn page(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    chrome: Chrome,
) -> Result<Response, WebError> {
    render(&SettingsPage::load(&app, &session, chrome, &user).await?)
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
        let mut page = SettingsPage::load(&app, &session, chrome, &user).await?;
        page.display_name = form.display_name;
        page.profile_errors = errors;
        return render_with(StatusCode::UNPROCESSABLE_ENTITY, &page);
    };

    if app
        .accounts()
        .update_display_name(&user, display_name)
        .await?
        .is_some()
    {
        Flash::notice("Profile saved.").set(&session).await?;
        Ok(Redirect::to("/settings").into_response())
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
    session: Session,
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
        match app.accounts().change_password(&user, current, new).await {
            Ok(()) => {
                Flash::notice("Password changed.").set(&session).await?;
                return Ok(Redirect::to("/settings").into_response());
            }
            Err(ChangePasswordError::WrongPassword) => {
                errors.add("current_password", "That is not your current password.");
            }
            Err(ChangePasswordError::Internal(err)) => return Err(err.into()),
        }
    }

    let mut page = SettingsPage::load(&app, &session, chrome, &user).await?;
    page.password_errors = errors;
    render_with(StatusCode::UNPROCESSABLE_ENTITY, &page)
}
