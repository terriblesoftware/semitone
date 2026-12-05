//! Search-as-you-type pickers for edit forms. Typing into a picker's search
//! box asks this endpoint for matches, which arrive as radio buttons inside
//! the same form: choosing one is selecting it, with no script of our own
//! (the CSP allows none). Without JavaScript, the search box itself accepts
//! a pasted page link or id.

use crate::extract::{Path, Query};
use askama::Template;
use axum::{Router, extract::State, response::Response, routing::get};
use semitone_app::App;
use semitone_domain::browse::SearchQuery;
use std::collections::HashMap;

use crate::{WebState, art::Art, error::WebError, page::render};

pub(super) fn routes() -> Router<WebState> {
    Router::new().route("/pick/{kind}", get(pick))
}

/// Matches for one picker.
#[derive(Template)]
#[template(path = "pick_results.html")]
struct PickResults {
    field: String,
    options: Vec<PickOption>,
    /// Whether anything was typed (to tell "no matches" from "start typing").
    searched: bool,
}

struct PickOption {
    id: i64,
    label: String,
    detail: String,
    art: Art,
}

/// Field names are form keys chosen by our own templates: letters,
/// digits and underscores only.
fn valid_field(field: &str) -> bool {
    !field.is_empty()
        && field.len() <= 32
        && field.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What a picker chooses, from the URL.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum PickKind {
    Artist,
    Work,
    Recording,
}

async fn pick(
    State(app): State<App>,
    Path(kind): Path<PickKind>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response, WebError> {
    let field = params
        .get("field")
        .filter(|f| valid_field(f))
        .ok_or(WebError::BadRequest("unknown field"))?
        .clone();
    // htmx sends the search box's own value, named `<field>_query`.
    let text = params
        .get(&format!("{field}_query"))
        .map(|q| q.trim())
        .unwrap_or_default();
    let Some(query) = SearchQuery::parse(text) else {
        return render(&PickResults {
            field,
            options: Vec::new(),
            searched: !text.is_empty(),
        });
    };
    let found = app.catalog().search(&query).await?;
    let options: Vec<PickOption> = match kind {
        PickKind::Artist => found
            .persons
            .into_iter()
            .map(|p| PickOption {
                id: p.id.get(),
                art: Art::named(&p.name),
                label: p.name,
                detail: String::new(),
            })
            .collect(),
        PickKind::Work => found
            .works
            .into_iter()
            .map(|w| PickOption {
                id: w.id.get(),
                art: Art::named(&w.title),
                detail: w.catalog_number.unwrap_or_default(),
                label: w.title,
            })
            .collect(),
        PickKind::Recording => found
            .recordings
            .into_iter()
            .map(|r| PickOption {
                id: r.id.get(),
                art: Art::named(&r.title),
                detail: r.artists.join(", "),
                label: r.title,
            })
            .collect(),
    };
    render(&PickResults {
        field,
        options: options.into_iter().take(8).collect(),
        searched: true,
    })
}
