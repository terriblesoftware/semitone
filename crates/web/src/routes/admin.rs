//! Instance administration: users and invites.
//!
//! Authorization is decided by the application layer; this module only maps
//! its verdicts onto HTTP. Row actions are htmx-enhanced: with htmx they
//! swap the affected table row in place, without it they post and redirect.

use crate::extract::{Form, Path};
use askama::Template;
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use semitone_app::{AddJellyfinServerError, AdminError, App, JellyfinServerSummary, StatusChange};
use semitone_domain::{
    JellyfinServerId, UserId,
    account::{Role, User},
    invite::{Invite, InviteCode, InviteLifetime, InviteStatus},
};
use serde::Deserialize;
use time::OffsetDateTime;

use crate::{
    PublicUrl, WebState,
    auth::SignedIn,
    error::WebError,
    flash::Flash,
    format,
    htmx::Origin,
    page::{Chrome, render, render_with},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/admin", get(page))
        .route("/admin/users/{id}/role", post(change_role))
        .route("/admin/users/{id}/status", post(change_status))
        .route("/admin/invites", post(issue_invite))
        .route("/admin/invites/{code}/revoke", post(revoke_invite))
        .route("/admin/jellyfin", post(add_jellyfin_server))
        .route("/admin/musicbrainz/enrich", post(enrich_existing))
        .route("/admin/jellyfin/{id}/remove", post(remove_jellyfin_server))
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin.html")]
struct AdminPage {
    chrome: Chrome,
    users: Vec<UserRow>,
    invites: Vec<InviteRow>,
    lifetimes: Vec<Choice>,
    notice: Option<&'static str>,
    /// `None` when Jellyfin servers cannot be registered (no sealing key).
    jellyfin: Option<Vec<JellyfinServerSummary>>,
    /// Whether MusicBrainz enrichment is configured.
    musicbrainz: bool,
}

/// A single user row, rendered on its own for htmx swaps.
#[derive(Template)]
#[template(path = "admin_user_row.html")]
struct UserRowFragment {
    row: UserRow,
}

struct Choice {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

struct UserRow {
    id: UserId,
    username: String,
    public_name: String,
    roles: Vec<Choice>,
    active: bool,
    is_self: bool,
    joined: String,
    error: Option<&'static str>,
}

impl UserRow {
    fn new(user: &User, viewer: &User) -> Self {
        Self {
            id: user.id,
            username: user.username.to_string(),
            public_name: user.public_name().to_owned(),
            roles: Role::ALL
                .into_iter()
                .map(|role| Choice {
                    value: role.as_str(),
                    label: role.label(),
                    selected: role == user.role,
                })
                .collect(),
            active: user.is_active(),
            is_self: user.id == viewer.id,
            joined: format::date(user.created_at),
            error: None,
        }
    }
}

struct InviteRow {
    code: String,
    link: String,
    status: &'static str,
    available: bool,
    created: String,
    expires: Option<String>,
}

impl InviteRow {
    fn new(invite: &Invite, public_url: &PublicUrl, now: OffsetDateTime) -> Self {
        let status = invite.status(now);
        Self {
            code: invite.code.to_string(),
            link: public_url.absolute(&format!("/register?invite={}", invite.code)),
            status: match status {
                InviteStatus::Available => "Available",
                InviteStatus::Expired => "Expired",
                InviteStatus::Redeemed(_) => "Used",
            },
            available: status == InviteStatus::Available,
            created: format::date(invite.created_at),
            expires: invite.expires_at.map(format::date),
        }
    }
}

/// The user-facing explanation of an admin action that was refused for a
/// reason the admin can act on; anything else becomes an error response.
fn refusal(err: AdminError) -> Result<&'static str, WebError> {
    match err {
        AdminError::LastAdmin => Ok("The instance must keep at least one active admin."),
        AdminError::CannotDisableSelf => Ok("You cannot disable your own account."),
        AdminError::InviteNotFound => Ok("That invite no longer exists or has already been used."),
        AdminError::Forbidden(_) => Err(WebError::Forbidden),
        AdminError::UserNotFound => Err(WebError::NotFound),
        AdminError::Internal(err) => Err(err.into()),
    }
}

impl From<AdminError> for WebError {
    fn from(err: AdminError) -> Self {
        refusal(err).map_or_else(|err| err, WebError::BadRequest)
    }
}

async fn admin_page(
    state: &WebState,
    actor: &User,
    chrome: Chrome,
    notice: Option<&'static str>,
) -> Result<AdminPage, WebError> {
    let app = &state.app;
    let users = app.admin().list_users(actor).await?;
    let invites = app.admin().list_invites(actor).await?;
    let now = OffsetDateTime::now_utc();
    let jellyfin = if app.jellyfin().is_enabled() {
        Some(app.jellyfin().servers().await?)
    } else {
        None
    };
    Ok(AdminPage {
        chrome,
        jellyfin,
        musicbrainz: state.app.admin().musicbrainz_enabled(),
        users: users.iter().map(|user| UserRow::new(user, actor)).collect(),
        invites: invites
            .iter()
            .map(|invite| InviteRow::new(invite, &state.config.public_url, now))
            .collect(),
        lifetimes: InviteLifetime::ALL
            .into_iter()
            .map(|lifetime| Choice {
                value: lifetime.as_str(),
                label: lifetime.label(),
                selected: lifetime == InviteLifetime::OneWeek,
            })
            .collect(),
        notice,
    })
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn page(
    State(state): State<WebState>,
    SignedIn(actor): SignedIn,
    chrome: Chrome,
) -> Result<Response, WebError> {
    render(&admin_page(&state, &actor, chrome, None).await?)
}

/// Responds to a user-row action: the refreshed row for htmx, otherwise a
/// redirect back to the admin page (or the page with a notice on refusal).
async fn respond_with_row(
    state: &WebState,
    actor: &User,
    chrome: Chrome,
    origin: Origin,
    target: UserId,
    outcome: Result<User, AdminError>,
) -> Result<Response, WebError> {
    let (user, error) = match outcome {
        Ok(user) => (user, None),
        Err(err) => {
            let message = refusal(err)?;
            let user = state
                .app
                .accounts()
                .user(target)
                .await?
                .ok_or(WebError::NotFound)?;
            (user, Some(message))
        }
    };
    match origin {
        Origin::Htmx => {
            let mut row = UserRow::new(&user, actor);
            row.error = error;
            render(&UserRowFragment { row })
        }
        Origin::Browser => match error {
            None => Ok(Redirect::to("/admin").into_response()),
            Some(message) => render_with(
                StatusCode::CONFLICT,
                &admin_page(state, actor, chrome, Some(message)).await?,
            ),
        },
    }
}

#[derive(Deserialize)]
struct RoleForm {
    role: String,
}

async fn change_role(
    State(state): State<WebState>,
    SignedIn(actor): SignedIn,
    chrome: Chrome,
    origin: Origin,
    Path(target): Path<UserId>,
    Form(form): Form<RoleForm>,
) -> Result<Response, WebError> {
    let role: Role = form
        .role
        .parse()
        .map_err(|_| WebError::BadRequest("Unknown role."))?;
    let outcome = state.app.admin().change_role(&actor, target, role).await;
    respond_with_row(&state, &actor, chrome, origin, target, outcome).await
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum StatusAction {
    Enable,
    Disable,
}

#[derive(Deserialize)]
struct StatusForm {
    action: StatusAction,
}

async fn change_status(
    State(state): State<WebState>,
    SignedIn(actor): SignedIn,
    chrome: Chrome,
    origin: Origin,
    Path(target): Path<UserId>,
    Form(form): Form<StatusForm>,
) -> Result<Response, WebError> {
    let change = match form.action {
        StatusAction::Enable => StatusChange::Enable,
        StatusAction::Disable => StatusChange::Disable,
    };
    let outcome = state
        .app
        .admin()
        .change_status(&actor, target, change)
        .await;
    respond_with_row(&state, &actor, chrome, origin, target, outcome).await
}

#[derive(Deserialize)]
struct InviteForm {
    lifetime: String,
}

async fn issue_invite(
    State(app): State<App>,
    SignedIn(actor): SignedIn,
    Form(form): Form<InviteForm>,
) -> Result<Response, WebError> {
    let lifetime: InviteLifetime = form
        .lifetime
        .parse()
        .map_err(|_| WebError::BadRequest("Unknown invite lifetime."))?;
    app.admin().issue_invite(&actor, lifetime).await?;
    Ok(Redirect::to("/admin#invites").into_response())
}

async fn revoke_invite(
    State(state): State<WebState>,
    SignedIn(actor): SignedIn,
    chrome: Chrome,
    Path(code): Path<String>,
) -> Result<Response, WebError> {
    let code = InviteCode::parse(&code).map_err(|_| WebError::NotFound)?;
    match state.app.admin().revoke_invite(&actor, &code).await {
        Ok(()) => Ok(Redirect::to("/admin#invites").into_response()),
        Err(err) => {
            let notice = refusal(err)?;
            render_with(
                StatusCode::CONFLICT,
                &admin_page(&state, &actor, chrome, Some(notice)).await?,
            )
        }
    }
}

#[derive(Deserialize)]
struct JellyfinServerForm {
    name: String,
    url: String,
    api_key: String,
}

async fn add_jellyfin_server(
    State(app): State<App>,
    SignedIn(actor): SignedIn,
    session: tower_sessions::Session,
    Form(form): Form<JellyfinServerForm>,
) -> Result<Response, WebError> {
    let flash = match app
        .jellyfin()
        .add_server(&actor, &form.name, &form.url, &form.api_key)
        .await
    {
        Ok(_) => Flash::notice(
            "Jellyfin server added. Users can now link their accounts in their settings.",
        ),
        Err(AddJellyfinServerError::Forbidden(_)) => return Err(WebError::Forbidden),
        Err(AddJellyfinServerError::Internal(err)) => return Err(err.into()),
        Err(other) => Flash::alert(format::sentence(&other.to_string())),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/admin#jellyfin").into_response())
}

async fn enrich_existing(
    State(app): State<App>,
    SignedIn(actor): SignedIn,
    session: tower_sessions::Session,
) -> Result<Response, WebError> {
    let flash = match app.admin().enrich_existing(&actor).await {
        Ok(Some(0)) => Flash::notice("Every track is already linked to MusicBrainz."),
        Ok(Some(1)) => Flash::notice("1 track queued for a MusicBrainz lookup."),
        Ok(Some(n)) => Flash::notice(format!(
            "{n} tracks queued for MusicBrainz lookups. They run about one a second; \
             changes appear in Catalog changes, signed by MusicBrainz."
        )),
        Ok(None) => Flash::alert("MusicBrainz enrichment is not configured."),
        Err(err) => return Err(err.into()),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/admin#musicbrainz").into_response())
}

async fn remove_jellyfin_server(
    State(app): State<App>,
    SignedIn(actor): SignedIn,
    session: tower_sessions::Session,
    Path(id): Path<JellyfinServerId>,
) -> Result<Response, WebError> {
    let flash = match app.jellyfin().remove_server(&actor, id).await {
        Ok(true) => Flash::notice("Jellyfin server removed; its users were unlinked."),
        Ok(false) => Flash::alert("That server was already removed."),
        Err(AddJellyfinServerError::Forbidden(_)) => return Err(WebError::Forbidden),
        Err(AddJellyfinServerError::Internal(err)) => return Err(err.into()),
        Err(other) => Flash::alert(format::sentence(&other.to_string())),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/admin#jellyfin").into_response())
}
