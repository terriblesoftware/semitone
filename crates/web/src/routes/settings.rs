//! Self-service account settings.

use askama::Template;
use axum::{
    Form, Router,
    extract::State,
    extract::{DefaultBodyLimit, Multipart},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use semitone_app::{
    App, ChangePasswordError, CreateTokenError, ImportError, ImportSummary, JellyfinServerSummary,
    LinkJellyfinError, PlayImportError, SpotifyConnection,
};
use semitone_domain::{
    ApiTokenId, JellyfinServerId,
    account::{DisplayName, ProfileVisibility, User},
    connection::ConnectionStatus,
    credentials::{NewPassword, PasswordAttempt},
    listening::ImportStatus,
    time_zone::TimeZoneName,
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
        .route("/settings/jellyfin/link", post(link_jellyfin))
        .route("/settings/jellyfin/unlink", post(unlink_jellyfin))
        .route("/settings/tokens", post(create_token))
        .route("/settings/tokens/{id}/revoke", post(revoke_token))
        .route(
            "/settings/import/spotify",
            post(import_spotify).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route(
            "/settings/import/listenbrainz",
            post(import_listenbrainz).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
        .route("/settings/import/lastfm", post(import_lastfm))
        .route(
            "/settings/import/finamp",
            post(import_finamp).layer(DefaultBodyLimit::max(MAX_UPLOAD_BYTES)),
        )
}

/// Spotify exports are split into files of about 12 MB; allow a full set.
const MAX_UPLOAD_BYTES: usize = 512 * 1024 * 1024;

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    chrome: Chrome,
    username: String,
    /// The OpenID providers the account signs in through.
    identities: Vec<String>,
    /// Whether the account has a password (else it signs in through a provider).
    has_password: bool,
    display_name: String,
    time_zone: String,
    /// Suggestions for the time zone field.
    time_zones: Vec<String>,
    visibilities: Vec<VisibilityOption>,
    profile_errors: FieldErrors,
    password_errors: FieldErrors,
    spotify: SpotifySection,
    imports: Vec<ImportView>,
    /// Whether a Spotify export can be imported (an active connection).
    spotify_import: bool,
    /// Whether Last.fm history can be imported (an API key is configured).
    lastfm_import: bool,
    tokens: Vec<TokenView>,
    jellyfin: JellyfinSection,
}

/// The Jellyfin integration, as the settings page shows it.
enum JellyfinSection {
    /// No server is registered on this instance.
    Unavailable,
    Unlinked(Vec<JellyfinServerSummary>),
    Linked {
        server: String,
        username: String,
    },
}

/// An API token, as its owner sees it (never the secret).
struct TokenView {
    id: i64,
    name: String,
    created: String,
    last_used: Option<String>,
}

/// One choice of profile visibility.
struct VisibilityOption {
    value: &'static str,
    label: &'static str,
    selected: bool,
}

fn visibility_options(selected: ProfileVisibility) -> Vec<VisibilityOption> {
    ProfileVisibility::ALL
        .into_iter()
        .map(|v| VisibilityOption {
            value: v.as_str(),
            label: v.label(),
            selected: v == selected,
        })
        .collect()
}

/// One history import, as its owner sees it.
struct ImportView {
    source: &'static str,
    started: String,
    running: bool,
    entries: u32,
    imported: u32,
    skipped: u32,
}

impl ImportView {
    fn new(import: &ImportSummary, zone: &TimeZoneName) -> Self {
        Self {
            source: import.source.label(),
            started: format::date_time(import.created_at, zone),
            running: import.status == ImportStatus::Running,
            entries: import.entries,
            imported: import.imported,
            skipped: import.skipped,
        }
    }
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
    async fn load(app: &App, chrome: Chrome, user: &User) -> Result<Self, WebError> {
        let spotify = SpotifySection::new(
            app.spotify().is_enabled(),
            app.spotify().connection(user).await?,
        );
        let zone = chrome.time_zone.clone();
        Ok(Self {
            chrome,
            username: user.username.to_string(),
            identities: app.accounts().external_identities(user).await?,
            has_password: app.accounts().has_password(user).await?,
            display_name: user
                .display_name
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            time_zone: user.time_zone.to_string(),
            time_zones: TimeZoneName::all(),
            visibilities: visibility_options(user.visibility),
            profile_errors: FieldErrors::default(),
            password_errors: FieldErrors::default(),
            spotify_import: matches!(&spotify, SpotifySection::Connected(c) if !c.revoked),
            spotify,
            jellyfin: match app.jellyfin().link_of(user).await? {
                Some(link) => JellyfinSection::Linked {
                    server: link.server_name,
                    username: link.jellyfin_username,
                },
                None => match app.jellyfin().servers().await? {
                    servers if servers.is_empty() => JellyfinSection::Unavailable,
                    servers => JellyfinSection::Unlinked(servers),
                },
            },
            tokens: app
                .submissions()
                .tokens(user)
                .await?
                .into_iter()
                .map(|t| TokenView {
                    id: t.id.get(),
                    name: t.name,
                    created: format::date(t.created_at),
                    last_used: t.last_used_at.map(|at| format::date_time(at, &zone)),
                })
                .collect(),
            lastfm_import: app.imports().lastfm_enabled(),
            imports: app
                .imports()
                .all(user)
                .await?
                .into_iter()
                .map(|import| ImportView::new(&import, &zone))
                .collect(),
        })
    }
}

async fn page(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    chrome: Chrome,
) -> Result<Response, WebError> {
    render(&SettingsPage::load(&app, chrome, &user).await?)
}

#[derive(Deserialize)]
struct ProfileForm {
    display_name: String,
    time_zone: String,
    visibility: String,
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

    let time_zone = errors.check("time_zone", TimeZoneName::parse(&form.time_zone));
    let visibility = errors.check(
        "visibility",
        ProfileVisibility::parse(&form.visibility).ok_or("choose who can see your profile"),
    );

    let Some((display_name, time_zone, visibility)) =
        errors.complete((display_name, time_zone, visibility))
    else {
        let mut page = SettingsPage::load(&app, chrome, &user).await?;
        page.display_name = form.display_name;
        page.time_zone = form.time_zone;
        if let Some(visibility) = ProfileVisibility::parse(&form.visibility) {
            page.visibilities = visibility_options(visibility);
        }
        page.profile_errors = errors;
        return render_with(StatusCode::UNPROCESSABLE_ENTITY, &page);
    };

    let accounts = app.accounts();
    if accounts
        .update_display_name(&user, display_name)
        .await?
        .is_some()
        && accounts.update_time_zone(&user, &time_zone).await?
        && accounts.update_visibility(&user, visibility).await?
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

    let mut page = SettingsPage::load(&app, chrome, &user).await?;
    page.password_errors = errors;
    render_with(StatusCode::UNPROCESSABLE_ENTITY, &page)
}

/// The non-empty files uploaded in the `files` field.
async fn uploaded_files(mut multipart: Multipart) -> Result<Vec<Vec<u8>>, WebError> {
    let mut files = Vec::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| WebError::BadRequest("Unreadable upload."))?
    {
        if field.name() == Some("files") {
            let bytes = field
                .bytes()
                .await
                .map_err(|_| WebError::BadRequest("Unreadable upload."))?;
            if !bytes.is_empty() {
                files.push(bytes.to_vec());
            }
        }
    }
    Ok(files)
}

const IMPORT_STARTED: &str =
    "Import started. Your history fills in over the next minutes; reload to see progress.";

async fn import_listenbrainz(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    multipart: Multipart,
) -> Result<Response, WebError> {
    let files = uploaded_files(multipart).await?;
    let flash = match app.imports().listenbrainz(&user, &files).await {
        Ok(_) => Flash::notice(IMPORT_STARTED),
        Err(PlayImportError::Internal(err)) => return Err(err.into()),
        Err(other) => Flash::alert(format::sentence(&other.to_string())),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/settings#import").into_response())
}

async fn import_finamp(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    multipart: Multipart,
) -> Result<Response, WebError> {
    let files = uploaded_files(multipart).await?;
    let flash = match app.imports().finamp(&user, &files).await {
        Ok(_) => Flash::notice(IMPORT_STARTED),
        Err(PlayImportError::Internal(err)) => return Err(err.into()),
        Err(other) => Flash::alert(format::sentence(&other.to_string())),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/settings#import").into_response())
}

#[derive(Deserialize)]
struct LastFmForm {
    username: String,
}

async fn import_lastfm(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    Form(form): Form<LastFmForm>,
) -> Result<Response, WebError> {
    let flash = match app.imports().lastfm(&user, &form.username).await {
        Ok(_) => Flash::notice(IMPORT_STARTED),
        Err(PlayImportError::Internal(err)) => return Err(err.into()),
        Err(other) => Flash::alert(format::sentence(&other.to_string())),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/settings#import").into_response())
}

async fn import_spotify(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    multipart: Multipart,
) -> Result<Response, WebError> {
    let files = uploaded_files(multipart).await?;
    let flash = match app.spotify().import_history(&user, &files).await {
        Ok(_) => Flash::notice(IMPORT_STARTED),
        Err(ImportError::Internal(err)) => return Err(err.into()),
        Err(other) => Flash::alert(format::sentence(&other.to_string())),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/settings#import").into_response())
}

#[derive(Deserialize)]
struct TokenForm {
    name: String,
}

async fn create_token(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    Form(form): Form<TokenForm>,
) -> Result<Response, WebError> {
    let flash = match app.submissions().create_token(&user, &form.name).await {
        Ok(token) => Flash::notice(format!(
            "Your new token is {} — copy it now; it will not be shown again.",
            token.expose()
        )),
        Err(CreateTokenError::Internal(err)) => return Err(err.into()),
        Err(other) => Flash::alert(format::sentence(&other.to_string())),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/settings#tokens").into_response())
}

async fn revoke_token(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    axum::extract::Path(id): axum::extract::Path<ApiTokenId>,
) -> Result<Response, WebError> {
    if app.submissions().revoke_token(&user, id).await? {
        Flash::notice("Token revoked. Players using it can no longer submit listens.")
            .set(&session)
            .await?;
    }
    Ok(Redirect::to("/settings#tokens").into_response())
}

#[derive(Deserialize)]
struct JellyfinLinkForm {
    server: JellyfinServerId,
    username: String,
    #[serde(default)]
    password: String,
}

async fn link_jellyfin(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    Form(form): Form<JellyfinLinkForm>,
) -> Result<Response, WebError> {
    let flash = match app
        .jellyfin()
        .link(&user, form.server, &form.username, &form.password)
        .await
    {
        Ok(()) => Flash::notice(
            "Jellyfin linked. Listening in Finamp and other Jellyfin clients is now tracked.",
        ),
        Err(LinkJellyfinError::Internal(err)) => return Err(err.into()),
        Err(other) => Flash::alert(format::sentence(&other.to_string())),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/settings#jellyfin").into_response())
}

async fn unlink_jellyfin(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
) -> Result<Response, WebError> {
    app.jellyfin().unlink(&user).await?;
    Flash::notice("Jellyfin unlinked. Your listening history is kept.")
        .set(&session)
        .await?;
    Ok(Redirect::to("/settings#jellyfin").into_response())
}
