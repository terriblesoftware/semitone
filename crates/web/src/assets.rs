//! Static assets, embedded in the binary at compile time.

use crate::{WebState, error::WebError};
use axum::{
    Router,
    extract::Path,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
    routing::get,
};

struct Asset {
    name: &'static str,
    content_type: &'static str,
    body: &'static [u8],
}

const ASSETS: &[Asset] = &[
    Asset {
        name: "style.css",
        content_type: "text/css; charset=utf-8",
        body: include_bytes!("../static/style.css"),
    },
    Asset {
        name: "htmx.min.js",
        content_type: "text/javascript; charset=utf-8",
        body: include_bytes!("../static/htmx.min.js"),
    },
    // Alegreya and Alegreya Sans (SIL Open Font License, static/fonts/OFL.txt).
    Asset {
        name: "alegreya-latin-ext-wght-normal.woff2",
        content_type: "font/woff2",
        body: include_bytes!("../static/fonts/alegreya-latin-ext-wght-normal.woff2"),
    },
    Asset {
        name: "alegreya-latin-wght-italic.woff2",
        content_type: "font/woff2",
        body: include_bytes!("../static/fonts/alegreya-latin-wght-italic.woff2"),
    },
    Asset {
        name: "alegreya-latin-wght-normal.woff2",
        content_type: "font/woff2",
        body: include_bytes!("../static/fonts/alegreya-latin-wght-normal.woff2"),
    },
    Asset {
        name: "alegreya-sans-latin-400-normal.woff2",
        content_type: "font/woff2",
        body: include_bytes!("../static/fonts/alegreya-sans-latin-400-normal.woff2"),
    },
    Asset {
        name: "alegreya-sans-latin-500-normal.woff2",
        content_type: "font/woff2",
        body: include_bytes!("../static/fonts/alegreya-sans-latin-500-normal.woff2"),
    },
    Asset {
        name: "alegreya-sans-latin-700-normal.woff2",
        content_type: "font/woff2",
        body: include_bytes!("../static/fonts/alegreya-sans-latin-700-normal.woff2"),
    },
    Asset {
        name: "alegreya-sans-latin-ext-400-normal.woff2",
        content_type: "font/woff2",
        body: include_bytes!("../static/fonts/alegreya-sans-latin-ext-400-normal.woff2"),
    },
    Asset {
        name: "alegreya-sans-latin-ext-500-normal.woff2",
        content_type: "font/woff2",
        body: include_bytes!("../static/fonts/alegreya-sans-latin-ext-500-normal.woff2"),
    },
    Asset {
        name: "alegreya-sans-latin-ext-700-normal.woff2",
        content_type: "font/woff2",
        body: include_bytes!("../static/fonts/alegreya-sans-latin-ext-700-normal.woff2"),
    },
];

pub(crate) fn routes() -> Router<WebState> {
    Router::new().route("/static/{name}", get(serve))
}

async fn serve(Path(name): Path<String>) -> Result<Response, WebError> {
    let asset = ASSETS
        .iter()
        .find(|a| a.name == name)
        .ok_or(WebError::NotFound)?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(asset.content_type),
            ),
            // URLs carry the release version, so a day of caching is safe.
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=86400"),
            ),
        ],
        asset.body,
    )
        .into_response())
}
