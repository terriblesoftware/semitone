//! What every full page shares: the layout's view of the visitor, and
//! rendering templates into responses.

use askama::Template;
use axum::{
    extract::FromRequestParts,
    http::{StatusCode, request::Parts},
    response::{Html, IntoResponse, Response},
};
use semitone_domain::{
    account::{Permission, User},
    time_zone::TimeZoneName,
};

use tower_sessions::Session;

use crate::{WebState, art::Art, auth::Viewer, error::WebError, flash::Flash};

/// Layout data for a full page. Every page template has a `chrome` field.
#[derive(Debug, Clone)]
pub(crate) struct Chrome {
    pub(crate) viewer: Option<NavViewer>,
    /// A one-shot message left by the previous request (post/redirect/get).
    pub(crate) flash: Option<Flash>,
    /// Times are shown on the viewer's wall clock (UTC when signed out).
    pub(crate) time_zone: TimeZoneName,
    /// Appended to asset URLs so browsers refetch them after an upgrade.
    pub(crate) asset_version: &'static str,
    /// The OpenID provider's name, when signing in with one is possible.
    pub(crate) sso: Option<String>,
    /// The requested path, to mark where the visitor is in the navigation.
    pub(crate) path: String,
}

/// The signed-in visitor, as the navigation bar needs them.
#[derive(Debug, Clone)]
pub(crate) struct NavViewer {
    pub(crate) username: String,
    pub(crate) public_name: String,
    pub(crate) art: Art,
    pub(crate) is_admin: bool,
}

impl Chrome {
    pub(crate) fn for_viewer(viewer: Option<&User>) -> Self {
        Self {
            viewer: viewer.map(|user| NavViewer {
                username: user.username.to_string(),
                public_name: user.public_name().to_owned(),
                art: Art::named(user.public_name()),
                is_admin: user.can(Permission::ManageUsers),
            }),
            flash: None,
            time_zone: viewer.map_or_else(TimeZoneName::utc, |user| user.time_zone.clone()),
            asset_version: env!("CARGO_PKG_VERSION"),
            sso: None,
            path: String::new(),
        }
    }

    /// Whether the page is in the site section at `prefix` (for `aria-current`).
    pub(crate) fn in_section(&self, prefix: &str) -> bool {
        self.path == prefix || self.path.starts_with(&format!("{prefix}/"))
    }
}

impl FromRequestParts<WebState> for Chrome {
    type Rejection = WebError;

    async fn from_request_parts(parts: &mut Parts, state: &WebState) -> Result<Self, WebError> {
        let Viewer(user) = Viewer::from_request_parts(parts, state).await?;
        let mut chrome = Self::for_viewer(user.as_ref());
        chrome.sso = state.config.oidc.as_ref().map(|sso| sso.label.clone());
        chrome.path = parts.uri.path().to_owned();
        // Only full pages show (and so consume) flash messages.
        if let Some(session) = parts.extensions.get::<Session>() {
            chrome.flash = Flash::take(session).await?;
        }
        Ok(chrome)
    }
}

/// Renders `template` as a `200 OK` HTML response.
pub(crate) fn render(template: &impl Template) -> Result<Response, WebError> {
    render_with(StatusCode::OK, template)
}

/// Renders `template` as an HTML response with `status`.
pub(crate) fn render_with(
    status: StatusCode,
    template: &impl Template,
) -> Result<Response, WebError> {
    Ok((status, Html(template.render()?)).into_response())
}
