//! Public user profiles: listening totals, rankings, history, now playing.

use askama::Template;
use axum::{
    Router,
    extract::{Path, Query, State},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use semitone_app::{App, ListeningProfile};
use semitone_domain::{
    account::{Permission, Role, User, Username},
    listening::{ListeningTime, ScrobbleCount},
    stats::{Metric, NowPlaying, Period, Ranked, RecentListen, TitledEntry, Totals},
    time_zone::TimeZoneName,
};
use serde::Deserialize;

use crate::{
    WebState,
    auth::Viewer,
    error::WebError,
    format,
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/user/{username}", get(page))
        .route("/user/{username}/now-playing", get(now_playing))
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "profile.html")]
struct ProfilePage {
    chrome: Chrome,
    profile: ProfileView,
    is_own: bool,
    now_playing: NowPlayingPanel,
    listening: ListeningView,
    periods: Vec<Choice>,
    metrics: Vec<Choice>,
}

/// The now-playing panel alone, refreshed in place by htmx.
#[derive(Template)]
#[template(path = "now_playing.html")]
struct NowPlayingFragment {
    now_playing: NowPlayingPanel,
}

struct ProfileView {
    username: String,
    public_name: String,
    has_display_name: bool,
    role_badge: Option<&'static str>,
    joined: String,
    disabled: bool,
}

impl ProfileView {
    fn new(user: &User) -> Self {
        Self {
            username: user.username.to_string(),
            public_name: user.public_name().to_owned(),
            has_display_name: user.display_name.is_some(),
            role_badge: (user.role != Role::User).then_some(user.role.label()),
            joined: format::date(user.created_at),
            disabled: !user.is_active(),
        }
    }
}

struct NowPlayingPanel {
    username: String,
    track: Option<NowPlayingView>,
}

struct NowPlayingView {
    title: String,
    artists: String,
    release: Option<String>,
    image: Option<String>,
    position: ListeningTime,
    duration: ListeningTime,
    playing: bool,
}

impl NowPlayingPanel {
    fn new(user: &User, now: Option<NowPlaying>) -> Self {
        Self {
            username: user.username.to_string(),
            track: now.map(|now| NowPlayingView {
                artists: now.artists.join(", "),
                image: now.image.map(|url| url.as_str().to_owned()),
                title: now.title,
                release: now.release,
                position: now.position,
                duration: now.duration,
                playing: now.playing,
            }),
        }
    }
}

/// A link that selects a period or metric, keeping the other selection.
struct Choice {
    href: String,
    label: &'static str,
    selected: bool,
}

struct ListeningView {
    period: &'static str,
    totals: Totals,
    lifetime: Totals,
    metric_is_time: bool,
    artists: Vec<RankRow>,
    works: Vec<RankRow>,
    recordings: Vec<RankRow>,
    recent: Vec<RecentRow>,
}

struct RankRow {
    rank: usize,
    /// The entry's catalog page.
    href: String,
    title: String,
    subtitle: String,
    time: ListeningTime,
    scrobbles: ScrobbleCount,
    /// This row's value of the ranking metric, against the top row's.
    value: u64,
    max: u64,
}

struct RecentRow {
    title: String,
    artists: String,
    release: Option<String>,
    when: String,
    played: ListeningTime,
    scrobbled: bool,
}

fn metric_value(totals: Totals, metric: Metric) -> u64 {
    match metric {
        Metric::Time => totals.time.as_millis(),
        Metric::Scrobbles => totals.scrobbles.get(),
    }
}

fn rank_rows<T>(
    entries: Vec<Ranked<T>>,
    metric: Metric,
    describe: impl Fn(T) -> (String, String, String),
) -> Vec<RankRow> {
    let max = entries
        .first()
        .map_or(0, |top| metric_value(top.totals, metric))
        .max(1);
    (1..)
        .zip(entries)
        .map(|(rank, entry)| {
            let (href, title, subtitle) = describe(entry.item);
            RankRow {
                rank,
                href,
                title,
                subtitle,
                time: entry.totals.time,
                scrobbles: entry.totals.scrobbles,
                value: metric_value(entry.totals, metric),
                max,
            }
        })
        .collect()
}

fn titled<Id: std::fmt::Display>(
    kind: &'static str,
) -> impl Fn(TitledEntry<Id>) -> (String, String, String) {
    move |entry| {
        (
            format!("/{kind}/{}", entry.id),
            entry.title,
            entry.artists.join(", "),
        )
    }
}

impl ListeningView {
    fn new(profile: ListeningProfile, zone: &TimeZoneName) -> Self {
        let metric = profile.metric;
        Self {
            period: profile.period.label(),
            totals: profile.totals,
            lifetime: profile.lifetime,
            metric_is_time: metric == Metric::Time,
            artists: rank_rows(profile.top_artists, metric, |artist| {
                (format!("/artist/{}", artist.id), artist.name, String::new())
            }),
            works: rank_rows(profile.top_works, metric, titled("work")),
            recordings: rank_rows(profile.top_recordings, metric, titled("recording")),
            recent: profile
                .recent
                .into_iter()
                .map(|listen| RecentRow::new(listen, zone))
                .collect(),
        }
    }
}

impl RecentRow {
    fn new(listen: RecentListen, zone: &TimeZoneName) -> Self {
        Self {
            title: listen.title,
            artists: listen.artists.join(", "),
            release: listen.release,
            when: format::date_time(listen.started_at, zone),
            played: listen.played,
            scrobbled: listen.scrobbled,
        }
    }
}

fn choices(username: &str, period: Period, metric: Metric) -> (Vec<Choice>, Vec<Choice>) {
    let href = |period: Period, metric: Metric| {
        format!(
            "/user/{username}?period={}&metric={}",
            period.as_str(),
            metric.as_str()
        )
    };
    let periods = Period::ALL
        .into_iter()
        .map(|p| Choice {
            href: href(p, metric),
            label: p.label(),
            selected: p == period,
        })
        .collect();
    let metrics = Metric::ALL
        .into_iter()
        .map(|m| Choice {
            href: href(period, m),
            label: m.label(),
            selected: m == metric,
        })
        .collect();
    (periods, metrics)
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ProfileQuery {
    period: Option<String>,
    metric: Option<String>,
}

/// Resolves a profile URL to a user visible to `viewer`.
async fn visible_user(app: &App, viewer: Option<&User>, handle: &str) -> Result<User, WebError> {
    let username = Username::parse(handle).map_err(|_| WebError::NotFound)?;
    let user = app
        .accounts()
        .user_by_username(&username)
        .await?
        .ok_or(WebError::NotFound)?;
    // Disabled accounts are hidden from everyone but admins.
    let sees_disabled = viewer.is_some_and(|v| v.can(Permission::ManageUsers));
    if user.is_active() || sees_disabled {
        Ok(user)
    } else {
        Err(WebError::NotFound)
    }
}

async fn page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    Path(handle): Path<String>,
    Query(query): Query<ProfileQuery>,
) -> Result<Response, WebError> {
    let user = visible_user(&app, viewer.as_ref(), &handle).await?;
    // One canonical URL per profile, in the casing its owner chose.
    if handle != user.username.as_str() {
        return Ok(Redirect::permanent(&format!("/user/{}", user.username)).into_response());
    }

    // Unknown values fall back to defaults rather than erroring.
    let period: Period = query
        .period
        .and_then(|p| p.parse().ok())
        .unwrap_or_default();
    let metric: Metric = query
        .metric
        .and_then(|m| m.parse().ok())
        .unwrap_or_default();
    let (listening, now) = tokio::try_join!(
        app.stats().profile(&user, period, metric),
        app.stats().now_playing(&user),
    )?;
    let (periods, metrics) = choices(user.username.as_str(), period, metric);

    let chrome = Chrome::for_viewer(viewer.as_ref());
    render(&ProfilePage {
        listening: ListeningView::new(listening, &chrome.time_zone),
        chrome,
        is_own: viewer.as_ref().is_some_and(|v| v.id == user.id),
        profile: ProfileView::new(&user),
        now_playing: NowPlayingPanel::new(&user, now),
        periods,
        metrics,
    })
}

async fn now_playing(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    Path(handle): Path<String>,
) -> Result<Response, WebError> {
    let user = visible_user(&app, viewer.as_ref(), &handle).await?;
    let now = app.stats().now_playing(&user).await?;
    render(&NowPlayingFragment {
        now_playing: NowPlayingPanel::new(&user, now),
    })
}
