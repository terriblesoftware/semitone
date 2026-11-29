//! Recognising htmx requests, which want an HTML fragment back instead of a
//! full page or a redirect.

use std::convert::Infallible;

use axum::{extract::FromRequestParts, http::request::Parts};

/// Whether this request was issued by htmx (`HX-Request: true`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Htmx,
    Browser,
}

impl<S: Sync> FromRequestParts<S> for Origin {
    type Rejection = Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _: &S,
    ) -> impl Future<Output = Result<Self, Infallible>> + Send {
        let htmx = parts
            .headers
            .get("hx-request")
            .is_some_and(|value| value.as_bytes() == b"true");
        std::future::ready(Ok(if htmx { Self::Htmx } else { Self::Browser }))
    }
}
