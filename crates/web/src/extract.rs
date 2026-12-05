//! Axum's `Form` and `Path`, answering a request they cannot parse with
//! Semitone's own error page instead of the framework's plain text.
//!
//! A URL segment that does not parse (an unknown kind, a non-numeric id)
//! names no page, so it is a 404; a form that does not parse was not
//! sent by our pages, so it is a 400 with a sentence a person can act on.

use axum::{
    extract::{FromRequest, FromRequestParts, Request},
    http::request::Parts,
};
use serde::de::DeserializeOwned;

use crate::error::WebError;

/// A form body, as [`axum::Form`].
pub(crate) struct Form<T>(pub(crate) T);

impl<T, S> FromRequest<S> for Form<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = WebError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        axum::Form::<T>::from_request(request, state)
            .await
            .map(|axum::Form(value)| Self(value))
            .map_err(|rejection| {
                tracing::debug!(%rejection, "unreadable form");
                WebError::BadRequest("That form could not be read. Reload the page and try again.")
            })
    }
}

/// URL path parameters, as [`axum::extract::Path`].
pub(crate) struct Path<T>(pub(crate) T);

impl<T, S> FromRequestParts<S> for Path<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = WebError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(value)| Self(value))
            .map_err(|_| WebError::NotFound)
    }
}

/// A query string, as [`axum::extract::Query`].
pub(crate) struct Query<T>(pub(crate) T);

impl<T, S> FromRequestParts<S> for Query<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = WebError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        axum::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Query(value)| Self(value))
            .map_err(|rejection| {
                tracing::debug!(%rejection, "unreadable query");
                WebError::BadRequest("That address has a part that could not be read.")
            })
    }
}
