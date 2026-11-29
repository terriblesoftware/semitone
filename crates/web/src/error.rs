use askama::Template;
use axum::{
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
};
use semitone_app::InternalError;

/// A request that cannot be answered with the page it asked for.
#[derive(Debug)]
pub(crate) enum WebError {
    NotFound,
    /// The resource lives elsewhere now (e.g. it was merged); a permanent
    /// redirect to the given local path.
    Moved(String),
    Forbidden,
    BadRequest(&'static str),
    /// Something broke that the visitor cannot fix. Logged; never shown.
    Internal(Box<dyn std::error::Error + Send + Sync>),
}

impl From<InternalError> for WebError {
    fn from(err: InternalError) -> Self {
        Self::Internal(err.into())
    }
}

impl From<tower_sessions::session::Error> for WebError {
    fn from(err: tower_sessions::session::Error) -> Self {
        Self::Internal(err.into())
    }
}

impl From<askama::Error> for WebError {
    fn from(err: askama::Error) -> Self {
        Self::Internal(err.into())
    }
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage {
    status: StatusCode,
    message: &'static str,
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::Moved(location) => return Redirect::permanent(&location).into_response(),
            Self::NotFound => (StatusCode::NOT_FOUND, "There is nothing here."),
            Self::Forbidden => (StatusCode::FORBIDDEN, "You are not allowed to do that."),
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, message),
            Self::Internal(err) => {
                tracing::error!(error = %err, source = ?err.source(), "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong on our side. Please try again later.",
                )
            }
        };
        match (ErrorPage { status, message }).render() {
            Ok(body) => (status, Html(body)).into_response(),
            // The error page itself failed to render: fall back to plain text.
            Err(_) => (status, message).into_response(),
        }
    }
}
