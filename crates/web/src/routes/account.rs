//! Signing in, registering, and signing out.

use crate::extract::{Form, Query};
use askama::Template;
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use semitone_app::{App, RegisterError, Registration, SignInError};
use semitone_domain::{
    account::{EmailAddress, Username},
    credentials::{NewPassword, PasswordAttempt},
    invite::InviteCode,
    registration::{AdmissionDenied, RegistrationOutlook},
};
use serde::Deserialize;
use tower_sessions::Session;

use crate::{
    WebState,
    auth::{self, Viewer},
    error::WebError,
    form::{FieldErrors, optional},
    page::{Chrome, render, render_with},
    redirect::LocalPath,
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/login", get(login_page).post(login))
        .route("/register", get(register_page).post(register))
        .route("/logout", post(logout))
}

// ---------------------------------------------------------------------------
// Sign in
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage {
    chrome: Chrome,
    login: String,
    next: LocalPath,
    error: Option<&'static str>,
}

#[derive(Deserialize)]
struct LoginQuery {
    next: Option<String>,
}

#[derive(Deserialize)]
struct LoginForm {
    login: String,
    password: String,
    #[serde(default)]
    next: String,
}

fn next_or_root(next: Option<&str>) -> LocalPath {
    next.and_then(LocalPath::parse)
        .unwrap_or_else(LocalPath::root)
}

async fn login_page(
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Query(query): Query<LoginQuery>,
) -> Result<Response, WebError> {
    let next = next_or_root(query.next.as_deref());
    if viewer.is_some() {
        return Ok(Redirect::to(next.as_str()).into_response());
    }
    render(&LoginPage {
        chrome,
        login: String::new(),
        next,
        error: None,
    })
}

async fn login(
    State(app): State<App>,
    session: Session,
    chrome: Chrome,
    Form(form): Form<LoginForm>,
) -> Result<Response, WebError> {
    let next = next_or_root(Some(&form.next));
    let outcome = match PasswordAttempt::new(form.password) {
        Ok(attempt) => app.accounts().sign_in(&form.login, attempt).await,
        Err(_) => Err(SignInError::InvalidCredentials),
    };
    let error = match outcome {
        Ok(user) => {
            auth::sign_in(&session, &user).await?;
            return Ok(Redirect::to(next.as_str()).into_response());
        }
        Err(SignInError::InvalidCredentials) => "Incorrect username or password.",
        Err(SignInError::Disabled) => "This account has been disabled.",
        Err(SignInError::Internal(err)) => return Err(err.into()),
    };
    render_with(
        StatusCode::UNPROCESSABLE_ENTITY,
        &LoginPage {
            chrome,
            login: form.login,
            next,
            error: Some(error),
        },
    )
}

// ---------------------------------------------------------------------------
// Register
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "register.html")]
struct RegisterPage {
    chrome: Chrome,
    outlook: RegistrationOutlook,
    values: RegisterValues,
    errors: FieldErrors,
}

/// What to put back into the form when re-rendering it. Never the password.
#[derive(Debug, Default)]
struct RegisterValues {
    username: String,
    email: String,
    invite: String,
}

#[derive(Deserialize)]
struct RegisterQuery {
    invite: Option<String>,
}

#[derive(Deserialize)]
struct RegisterForm {
    username: String,
    #[serde(default)]
    email: String,
    password: String,
    password_confirm: String,
    #[serde(default)]
    invite: String,
}

async fn register_page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Query(query): Query<RegisterQuery>,
) -> Result<Response, WebError> {
    if viewer.is_some() {
        return Ok(Redirect::to("/").into_response());
    }
    render(&RegisterPage {
        chrome,
        outlook: app.accounts().registration_outlook().await?,
        values: RegisterValues {
            invite: query.invite.unwrap_or_default(),
            ..Default::default()
        },
        errors: FieldErrors::default(),
    })
}

async fn register(
    State(app): State<App>,
    session: Session,
    chrome: Chrome,
    Form(form): Form<RegisterForm>,
) -> Result<Response, WebError> {
    let mut errors = FieldErrors::default();
    let username = errors.check("username", Username::parse(form.username.trim()));
    let email = errors.check("email", optional(&form.email, EmailAddress::parse));
    let invite = errors.check("invite", optional(&form.invite, InviteCode::parse));
    if form.password != form.password_confirm {
        errors.add("password_confirm", "Passwords do not match.");
    }
    let password = errors.check("password", NewPassword::new(form.password));
    let values = RegisterValues {
        username: form.username,
        email: form.email,
        invite: form.invite,
    };

    if let Some((username, email, password, invite)) =
        errors.complete((username, email, password, invite))
    {
        match app
            .accounts()
            .register(Registration {
                username,
                email,
                credential: semitone_domain::credentials::Credential::Password(password),
                invite,
            })
            .await
        {
            Ok(user) => {
                auth::sign_in(&session, &user).await?;
                return Ok(Redirect::to(&format!("/user/{}", user.username)).into_response());
            }
            Err(RegisterError::Denied(AdmissionDenied::InviteRequired)) => {
                errors.add("invite", "An invite is required to register here.");
            }
            Err(RegisterError::Denied(AdmissionDenied::Closed)) => {
                errors.add("form", "Registration is closed.");
            }
            Err(RegisterError::InvalidInvite) => {
                errors.add("invite", "This invite is unknown, expired or already used.");
            }
            Err(RegisterError::UsernameTaken) => {
                errors.add("username", "That username is already taken.");
            }
            Err(RegisterError::EmailTaken) => {
                errors.add("email", "That email address is already in use.");
            }
            // Only registrations through a provider carry an identity.
            Err(RegisterError::IdentityTaken) => {
                errors.add("form", "That sign-in already belongs to another account.");
            }
            Err(RegisterError::Internal(err)) => return Err(err.into()),
        }
    }

    render_with(
        StatusCode::UNPROCESSABLE_ENTITY,
        &RegisterPage {
            chrome,
            outlook: app.accounts().registration_outlook().await?,
            values,
            errors,
        },
    )
}

// ---------------------------------------------------------------------------
// Sign out
// ---------------------------------------------------------------------------

async fn logout(session: Session) -> Result<Redirect, WebError> {
    auth::sign_out(&session).await?;
    Ok(Redirect::to("/"))
}
