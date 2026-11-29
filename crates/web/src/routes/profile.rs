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
    account::{Role, User, Username},
    listening::ListeningTime,
    love::{LoveTarget, Loved},
    stats::{Metric, NowPlaying, Period, RecentListen, Totals},
    time_zone::TimeZoneName,
};
use serde::Deserialize;

use super::{
    people::BookmarkButton,
    ranking::{self, RankRow, rank_rows, titled},
};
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
    loved: Vec<LovedRow>,
    /// The bookmark toggle, for a signed-in viewer on someone else's profile.
    bookmark: Option<BookmarkButton>,
}

/// A loved recording or work.
struct LovedRow {
    href: String,
    title: String,
    artists: String,
    kind: &'static str,
}

impl LovedRow {
    fn new(loved: Loved) -> Self {
        Self {
            href: format!("/{}/{}", loved.target.kind(), loved.target.id()),
            kind: match loved.target {
                LoveTarget::Recording(_) => "Recording",
                LoveTarget::Work(_) => "Work",
            },
            title: loved.title,
            artists: loved.artists.join(", "),
        }
    }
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
pub(super) struct Choice {
    pub(super) href: String,
    pub(super) label: &'static str,
    pub(super) selected: bool,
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

struct RecentRow {
    title: String,
    artists: String,
    release: Option<String>,
    when: String,
    played: ListeningTime,
    scrobbled: bool,
}

impl ListeningView {
    fn new(profile: ListeningProfile, zone: &TimeZoneName) -> Self {
        let metric = profile.metric;
        Self {
            period: profile.period.label(),
            totals: profile.totals,
            lifetime: profile.lifetime,
            metric_is_time: metric == Metric::Time,
            artists: rank_rows(profile.top_artists, metric, ranking::artist),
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

/// Period and metric switchers for a ranking page at `base`.
pub(super) fn choices(base: &str, period: Period, metric: Metric) -> (Vec<Choice>, Vec<Choice>) {
    let href = |period: Period, metric: Metric| {
        format!(
            "{base}?period={}&metric={}",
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
pub(super) struct ProfileQuery {
    pub(super) period: Option<String>,
    pub(super) metric: Option<String>,
}

impl ProfileQuery {
    /// The requested period and metric; unknown values fall back to
    /// defaults rather than erroring.
    pub(super) fn selection(self) -> (Period, Metric) {
        (
            self.period.and_then(|p| p.parse().ok()).unwrap_or_default(),
            self.metric.and_then(|m| m.parse().ok()).unwrap_or_default(),
        )
    }
}

/// Resolves a profile URL to a user visible to `viewer`.
pub(super) async fn visible_user(
    app: &App,
    viewer: Option<&User>,
    handle: &str,
) -> Result<User, WebError> {
    let username = Username::parse(handle).map_err(|_| WebError::NotFound)?;
    let user = app
        .accounts()
        .user_by_username(&username)
        .await?
        .ok_or(WebError::NotFound)?;
    if user.profile_visible_to(viewer) {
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

    let (period, metric) = query.selection();
    let (listening, now, loved) = tokio::try_join!(
        app.stats().profile(&user, period, metric),
        app.stats().now_playing(&user),
        app.loves().loved_by(&user),
    )?;
    let bookmark = BookmarkButton::for_viewer(&app, viewer.as_ref(), &user).await?;
    let (periods, metrics) = choices(&format!("/user/{}", user.username), period, metric);

    let chrome = Chrome::for_viewer(viewer.as_ref());
    render(&ProfilePage {
        listening: ListeningView::new(listening, &chrome.time_zone),
        chrome,
        is_own: viewer.as_ref().is_some_and(|v| v.id == user.id),
        profile: ProfileView::new(&user),
        now_playing: NowPlayingPanel::new(&user, now),
        loved: loved.into_iter().map(LovedRow::new).collect(),
        bookmark,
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
