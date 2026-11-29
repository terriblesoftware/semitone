//! Browsing the catalog: the viewer chooses what, how it is filtered and
//! how it is sorted. The URL holds the whole state, so a browse can be
//! bookmarked or shared.

use askama::Template;
use axum::{
    Router,
    extract::{RawQuery, State},
    response::Response,
    routing::get,
};
use semitone_app::App;
use semitone_domain::{
    PersonId,
    account::{Permission, User},
    explore::{BrowseKind, BrowsePage, BrowseQuery, BrowseSort, Heard},
    listening::ListeningTime,
    tag::{TagKind, TagName},
};
use url::form_urlencoded;

use super::profile::Choice;
use crate::{
    WebState,
    auth::Viewer,
    error::WebError,
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new().route("/browse", get(page))
}

/// Parses `/browse?kind=works&tag=sonata&tag=romantic&composer=3&heard=…&sort=…&page=…`.
/// Unknown or malformed values are ignored, never an error.
fn parse(raw: Option<&str>, signed_in: bool) -> BrowseQuery {
    let (mut kind, mut tags, mut composer, mut heard, mut sort, mut page) = (
        BrowseKind::default(),
        Vec::new(),
        None,
        Heard::default(),
        BrowseSort::default(),
        0,
    );
    for (key, value) in form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        match &*key {
            "kind" => kind = BrowseKind::parse(&value).unwrap_or_default(),
            "tag" => tags.extend(TagName::parse(&value).ok()),
            "composer" => composer = value.parse().ok().map(PersonId::from_raw),
            "heard" => heard = Heard::parse(&value).unwrap_or_default(),
            "sort" => sort = BrowseSort::parse(&value).unwrap_or_default(),
            "page" => page = value.parse().unwrap_or(0).min(10_000),
            _ => {}
        }
    }
    BrowseQuery::new(kind, tags, composer, heard, sort, page, signed_in)
}

/// The URL of `query`, so links keep every other choice.
fn href(query: &BrowseQuery) -> String {
    let mut url = form_urlencoded::Serializer::new(String::new());
    url.append_pair("kind", query.kind().as_str());
    for tag in query.tags() {
        url.append_pair("tag", tag.as_str());
    }
    if let Some(composer) = query.composer() {
        url.append_pair("composer", &composer.to_string());
    }
    if query.heard() != Heard::Any {
        url.append_pair("heard", query.heard().as_str());
    }
    if query.sort() != BrowseSort::Title {
        url.append_pair("sort", query.sort().as_str());
    }
    if query.page() > 0 {
        url.append_pair("page", &query.page().to_string());
    }
    format!("/browse?{}", url.finish())
}

#[derive(Template)]
#[template(path = "browse.html")]
struct BrowsePageView {
    chrome: Chrome,
    signed_in: bool,
    /// Whether the viewer may create works.
    can_create: bool,
    kind: &'static str,
    kinds: Vec<Choice>,
    groups: Vec<FacetGroup>,
    composer: Option<(String, String)>,
    heard: Vec<(&'static str, &'static str, bool)>,
    sorts: Vec<(&'static str, &'static str, bool)>,
    rows: Vec<Row>,
    previous: Option<String>,
    next: Option<String>,
}

struct FacetGroup {
    label: &'static str,
    facets: Vec<Facet>,
}

struct Facet {
    name: String,
    count: u64,
    checked: bool,
}

struct Row {
    href: String,
    title: String,
    credits: String,
    everyone: ListeningTime,
    mine: ListeningTime,
}

impl BrowsePageView {
    fn new(chrome: Chrome, viewer: Option<&User>, query: &BrowseQuery, page: BrowsePage) -> Self {
        let signed_in = viewer.is_some();
        let kind = query.kind();
        let groups = TagKind::ALL
            .into_iter()
            .map(|tag_kind| FacetGroup {
                label: tag_kind.label(),
                facets: page
                    .facets
                    .iter()
                    .filter(|f| f.kind == tag_kind)
                    .map(|f| Facet {
                        name: f.name.to_string(),
                        count: f.count,
                        checked: query.tags().contains(&f.name),
                    })
                    .collect(),
            })
            .filter(|g| !g.facets.is_empty())
            .collect();
        let entity = match kind {
            BrowseKind::Works => "work",
            BrowseKind::Artists => "artist",
        };
        let without_composer = BrowseQuery::new(
            kind,
            query.tags().to_vec(),
            None,
            query.heard(),
            query.sort(),
            0,
            signed_in,
        );
        Self {
            chrome,
            signed_in,
            can_create: viewer.is_some_and(|v| v.can(Permission::EditCatalog)),
            kind: kind.as_str(),
            kinds: BrowseKind::ALL
                .iter()
                .map(|&k| Choice {
                    href: format!("/browse?kind={}", k.as_str()),
                    label: k.label(),
                    selected: k == kind,
                })
                .collect(),
            groups,
            composer: page
                .composer
                .zip(query.composer())
                .map(|(name, _)| (name, href(&without_composer))),
            heard: Heard::ALL
                .iter()
                .map(|&h| (h.as_str(), h.label(), h == query.heard()))
                .collect(),
            sorts: BrowseSort::ALL
                .iter()
                .filter(|&&s| signed_in || s != BrowseSort::Mine)
                .map(|&s| (s.as_str(), s.label(), s == query.sort()))
                .collect(),
            rows: page
                .entries
                .into_iter()
                .map(|e| Row {
                    href: format!("/{entity}/{}", e.id),
                    title: e.title,
                    credits: e.credits.join(", "),
                    everyone: e.everyone,
                    mine: e.mine,
                })
                .collect(),
            previous: query
                .page()
                .checked_sub(1)
                .map(|p| href(&query.with_page(p))),
            next: page.more.then(|| href(&query.with_page(query.page() + 1))),
        }
    }
}

async fn page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    RawQuery(raw): RawQuery,
) -> Result<Response, WebError> {
    let signed_in = viewer.is_some();
    let query = parse(raw.as_deref(), signed_in);
    let page = app.explore().browse(viewer.as_ref(), &query).await?;
    render(&BrowsePageView::new(chrome, viewer.as_ref(), &query, page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_round_trip() {
        let raw =
            "kind=works&tag=Sonata&tag=romantic&composer=7&heard=not-yet&sort=mine&page=2&junk=1";
        let query = parse(Some(raw), true);
        assert_eq!(
            href(&query),
            "/browse?kind=works&tag=sonata&tag=romantic&composer=7&heard=not-yet&sort=mine&page=2"
        );
        assert_eq!(parse(href(&query).strip_prefix("/browse?"), true), query);
        assert_eq!(
            href(&parse(Some(raw), false)),
            "/browse?kind=works&tag=sonata&tag=romantic&composer=7&page=2"
        );
        assert_eq!(
            href(&parse(Some("kind=nonsense&page=x"), true)),
            "/browse?kind=works"
        );
    }
}
