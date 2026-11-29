//! Instance-wide charts: what everyone here has been listening to.

use askama::Template;
use axum::{
    Router,
    extract::{Query, State},
    response::Response,
    routing::get,
};
use semitone_app::App;
use semitone_domain::stats::{Metric, Totals};

use super::{
    profile::{ProfileQuery, SpanControls},
    ranking::{self, RankRow, rank_rows, titled},
};
use crate::{
    WebState,
    error::WebError,
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new().route("/charts", get(page))
}

#[derive(Template)]
#[template(path = "charts.html")]
struct ChartsPage {
    chrome: Chrome,
    period: String,
    metric_is_time: bool,
    totals: Totals,
    listeners: u64,
    controls: SpanControls,
    artists: Vec<RankRow>,
    works: Vec<RankRow>,
    recordings: Vec<RankRow>,
}

async fn page(
    State(app): State<App>,
    chrome: Chrome,
    Query(query): Query<ProfileQuery>,
) -> Result<Response, WebError> {
    let (span, metric) = query.selection();
    let charts = app.stats().charts(span, metric, &chrome.time_zone).await?;
    let controls = SpanControls::new("/charts", span, metric);
    render(&ChartsPage {
        chrome,
        period: span.to_string(),
        metric_is_time: metric == Metric::Time,
        totals: charts.totals,
        listeners: charts.listeners,
        controls,
        artists: rank_rows(charts.top_artists, metric, ranking::artist),
        works: rank_rows(charts.top_works, metric, titled("work")),
        recordings: rank_rows(charts.top_recordings, metric, titled("recording")),
    })
}
