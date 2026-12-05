//! Signing in (and linking accounts) through an OpenID provider.
//!
//! Starting a sign-in stores the flow's secrets (state, nonce, PKCE
//! verifier) in the visitor's session; the callback takes them out again,
//! so each can be used once, and only by the session that started it.

use crate::extract::{Form, Query};
use axum::{
    Router,
    extract::State,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use semitone_app::{App, ExternalProfile, ExternalSignInError, LinkExternalError};
use semitone_domain::{
    account::EmailAddress,
    credentials::{ExternalIdentity, NewPassword},
    invite::InviteCode,
};
use serde::{Deserialize, Serialize};
use tower_sessions::Session;

use crate::{
    OIDC_CALLBACK_PATH, WebState,
    auth::{self, SignedIn, Viewer},
    error::WebError,
    flash::Flash,
    format,
    redirect::LocalPath,
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/login/oidc", get(start))
        .route(OIDC_CALLBACK_PATH, get(callback))
        .route("/settings/sign-in/link", post(link))
        .route("/settings/sign-in/unlink", post(unlink))
        .route("/settings/sign-in/password", post(first_password))
}

const PENDING_KEY: &str = "oidc.pending";

/// A sign-in in progress.
#[derive(Serialize, Deserialize)]
struct PendingSignIn {
    oidc: semitone_oidc::Pending,
    /// Where to go afterwards.
    return_to: String,
    /// An invite, for creating an account on an invite-only instance.
    invite: Option<String>,
    /// Linking to the signed-in account rather than signing in.
    link: bool,
}

#[derive(Deserialize)]
struct StartQuery {
    next: Option<String>,
    invite: Option<String>,
}

async fn begin(
    state: &WebState,
    session: &Session,
    return_to: LocalPath,
    invite: Option<String>,
    link: bool,
) -> Result<Response, WebError> {
    let Some(sso) = &state.config.oidc else {
        return Err(WebError::NotFound);
    };
    let Ok(provider) = sso
        .provider()
        .await
        .inspect_err(|err| tracing::warn!(error = %err, "OpenID provider unavailable"))
    else {
        Flash::alert(format!(
            "{} could not be reached. Try again in a moment.",
            sso.label
        ))
        .set(session)
        .await?;
        return Ok(Redirect::to("/login").into_response());
    };
    let (url, oidc) = provider.begin().map_err(|e| WebError::Internal(e.into()))?;
    let pending = PendingSignIn {
        oidc,
        return_to: return_to.as_str().to_owned(),
        invite,
        link,
    };
    session.insert(PENDING_KEY, pending).await?;
    Ok(Redirect::to(url.as_str()).into_response())
}

async fn start(
    State(state): State<WebState>,
    session: Session,
    Query(query): Query<StartQuery>,
) -> Result<Response, WebError> {
    let return_to = query
        .next
        .as_deref()
        .and_then(LocalPath::parse)
        .unwrap_or_else(LocalPath::root);
    let invite = query
        .invite
        .map(|i| i.trim().to_owned())
        .filter(|i| !i.is_empty());
    begin(&state, &session, return_to, invite, false).await
}

async fn link(
    State(state): State<WebState>,
    SignedIn(_): SignedIn,
    session: Session,
) -> Result<Response, WebError> {
    let return_to = LocalPath::parse("/settings#sign-in").unwrap_or_else(LocalPath::root);
    begin(&state, &session, return_to, None, true).await
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    /// Set by the provider when the person cancelled or was refused.
    error: Option<String>,
}

async fn callback(
    State(state): State<WebState>,
    Viewer(viewer): Viewer,
    session: Session,
    Query(query): Query<CallbackQuery>,
) -> Result<Response, WebError> {
    let Some(sso) = &state.config.oidc else {
        return Err(WebError::NotFound);
    };
    let Some(pending) = session.remove::<PendingSignIn>(PENDING_KEY).await? else {
        return fail(&session, "That sign-in has expired. Please start again.").await;
    };
    let (Some(code), Some(returned_state), None) = (query.code, query.state, query.error) else {
        return fail(
            &session,
            format!("Signing in with {} was cancelled.", sso.label),
        )
        .await;
    };
    let provider = sso
        .provider()
        .await
        .map_err(|e| WebError::Internal(e.into()))?;
    let identity = match provider
        .complete(pending.oidc, &code, &returned_state)
        .await
    {
        Ok(identity) => identity,
        Err(err) => {
            tracing::warn!(error = %err, "OpenID sign-in failed");
            return fail(
                &session,
                format!(
                    "Signing in with {} did not work. Please try again.",
                    sso.label
                ),
            )
            .await;
        }
    };
    let external = ExternalIdentity::new(&identity.issuer, &identity.subject)
        .map_err(|e| WebError::Internal(e.into()))?;
    let app = &state.app;
    let return_to = LocalPath::parse(&pending.return_to).unwrap_or_else(LocalPath::root);

    if pending.link {
        let Some(user) = viewer else {
            return fail(&session, "Sign in first, then link your account.").await;
        };
        let flash = match app.accounts().link_external(&user, &external).await {
            Ok(()) => Flash::notice(format!("You can now sign in with {}.", sso.label)),
            Err(LinkExternalError::Internal(err)) => return Err(err.into()),
            Err(other) => Flash::alert(format::sentence(&other.to_string())),
        };
        flash.set(&session).await?;
        return Ok(Redirect::to(return_to.as_str()).into_response());
    }

    let profile = ExternalProfile {
        preferred_username: identity.preferred_username,
        email: identity
            .email
            .as_deref()
            .and_then(|e| EmailAddress::parse(e).ok()),
    };
    let invite = pending
        .invite
        .as_deref()
        .and_then(|i| InviteCode::parse(i).ok());
    match app
        .accounts()
        .sign_in_external(external, &profile, invite)
        .await
    {
        Ok(user) => {
            auth::sign_in(&session, &user).await?;
            Ok(Redirect::to(return_to.as_str()).into_response())
        }
        Err(ExternalSignInError::Internal(err)) => Err(err.into()),
        Err(other) => fail(&session, format::sentence(&other.to_string())).await,
    }
}

/// Reports a failed sign-in on the login page.
async fn fail(session: &Session, message: impl Into<String>) -> Result<Response, WebError> {
    Flash::alert(message.into()).set(session).await?;
    Ok(Redirect::to("/login").into_response())
}

#[derive(Deserialize)]
struct UnlinkForm {
    issuer: String,
}

async fn unlink(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    Form(form): Form<UnlinkForm>,
) -> Result<Response, WebError> {
    let flash = if app.accounts().unlink_external(&user, &form.issuer).await? {
        Flash::notice("Unlinked.")
    } else {
        Flash::alert("Set a password first: this is your only way to sign in.")
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/settings#sign-in").into_response())
}

#[derive(Deserialize)]
struct FirstPasswordForm {
    new_password: String,
    confirm_password: String,
}

/// Gives an account created through a provider a password too.
async fn first_password(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    Form(form): Form<FirstPasswordForm>,
) -> Result<Response, WebError> {
    let flash = if form.new_password == form.confirm_password {
        match NewPassword::new(form.new_password) {
            Err(err) => Flash::alert(format::sentence(&err.to_string())),
            Ok(password) => {
                if app.accounts().set_first_password(&user, password).await? {
                    Flash::notice("Password set. You can now also sign in with it.")
                } else {
                    Flash::alert("You already have a password; change it below.")
                }
            }
        }
    } else {
        Flash::alert("The passwords do not match.")
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/settings#sign-in").into_response())
}
