//! What every full page shares: the layout's view of the visitor, and
//! rendering templates into responses.

use askama::Template;
use axum::{
    extract::FromRequestParts,
    http::{StatusCode, request::Parts},
    response::{Html, IntoResponse, Response},
};
use semitone_domain::account::{Permission, User};

use crate::{WebState, auth::Viewer, error::WebError};

/// Layout data for a full page. Every page template has a `chrome` field.
#[derive(Debug, Clone)]
pub(crate) struct Chrome {
    pub(crate) viewer: Option<NavViewer>,
    /// Appended to asset URLs so browsers refetch them after an upgrade.
    pub(crate) asset_version: &'static str,
}

/// The signed-in visitor, as the navigation bar needs them.
#[derive(Debug, Clone)]
pub(crate) struct NavViewer {
    pub(crate) username: String,
    pub(crate) is_admin: bool,
}

impl Chrome {
    pub(crate) fn for_viewer(viewer: Option<&User>) -> Self {
        Self {
            viewer: viewer.map(|user| NavViewer {
                username: user.username.to_string(),
                is_admin: user.can(Permission::ManageUsers),
            }),
            asset_version: env!("CARGO_PKG_VERSION"),
        }
    }
}

impl FromRequestParts<WebState> for Chrome {
    type Rejection = WebError;

    async fn from_request_parts(parts: &mut Parts, state: &WebState) -> Result<Self, WebError> {
        let Viewer(user) = Viewer::from_request_parts(parts, state).await?;
        Ok(Self::for_viewer(user.as_ref()))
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
