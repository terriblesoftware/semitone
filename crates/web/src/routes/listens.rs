//! A user's listens as rows people can act on, as on Last.fm: every
//! title, artist and work links to its catalog page (where it can be
//! corrected), and owners can delete a listen. Also the full, paginated
//! history.

use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, Query, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use semitone_app::App;
use std::collections::HashSet;

use semitone_domain::{
    ListenId, RecordingId,
    account::User,
    listening::ListeningTime,
    love::LoveTarget,
    stats::{RecentListen, WorkRef},
    time_zone::TimeZoneName,
};
use serde::Deserialize;
use time::OffsetDateTime;
use tower_sessions::Session;

use super::{loves::LoveButton, profile::visible_user};
use crate::{
    WebState,
    art::Art,
    auth::{SignedIn, Viewer},
    error::WebError,
    flash::Flash,
    format,
    page::{Chrome, render},
    redirect::LocalPath,
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/user/{username}/history", get(history))
        .route("/user/{username}/listens/{id}/delete", post(delete))
}

/// One listen, as a row in a list.
pub(super) struct ListenRow {
    pub(super) id: i64,
    pub(super) art: Art,
    pub(super) title: String,
    pub(super) recording: Option<String>,
    /// (link, name) per headliner.
    pub(super) artists: Vec<(String, String)>,
    /// The whole work, then the movement if the recording is of one.
    pub(super) work: Option<(String, String)>,
    pub(super) movement: Option<(String, String)>,
    /// The work's page, for the menu (even when the row does not show it).
    pub(super) work_link: Option<String>,
    pub(super) release: Option<String>,
    /// "12 min ago"; `when_exact` is the full date and time.
    pub(super) when: String,
    pub(super) when_exact: String,
    pub(super) played: ListeningTime,
    pub(super) scrobbled: bool,
    /// The viewer's love toggle for the recording (signed in, matched).
    pub(super) love: Option<LoveButton>,
}

/// Whether `title` already names `work` (starts with it), ignoring case
/// and spacing.
fn names(title: &str, work: &str) -> bool {
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    norm(title).starts_with(&norm(work))
}

impl ListenRow {
    /// `loved`: the viewer's loved recordings among those listed, or
    /// `None` when signed out.
    pub(super) fn new(
        listen: RecentListen,
        zone: &TimeZoneName,
        now: OffsetDateTime,
        loved: Option<&HashSet<RecordingId>>,
    ) -> Self {
        let link = |w: &WorkRef| (format!("/work/{}", w.id), w.title.clone());
        let (work, movement) = match (&listen.whole_work, &listen.work) {
            // The title usually names the work already ("Symphony No. 3:
            // I. Dies irae"; a song is its own work): repeating it says
            // nothing, so the row shows the album instead. "Go to work"
            // stays in the row's menu.
            (Some(whole), _) if names(&listen.title, &whole.title) => (None, None),
            (None, Some(work)) if names(&listen.title, &work.title) => (None, None),
            (Some(whole), Some(movement)) => (Some(link(whole)), Some(link(movement))),
            (None, work) => (work.as_ref().map(link), None),
            (Some(whole), None) => (Some(link(whole)), None),
        };
        let love = listen.recording.zip(loved).map(|(recording, loved)| {
            LoveButton::compact(LoveTarget::Recording(recording), loved.contains(&recording))
        });
        let work_link = listen
            .whole_work
            .as_ref()
            .or(listen.work.as_ref())
            .map(|w| format!("/work/{}", w.id));
        Self {
            id: listen.id.get(),
            work_link,
            art: Art::with_image(
                listen.release.as_deref().unwrap_or(&listen.title),
                listen.image.as_deref(),
            ),
            recording: listen.recording.map(|id| format!("/recording/{id}")),
            artists: listen
                .artists
                .into_iter()
                .map(|a| (format!("/artist/{}", a.id), a.name))
                .collect(),
            work,
            movement,
            when: format::ago(listen.started_at, now, zone),
            when_exact: format::date_time(listen.started_at, zone),
            title: listen.title,
            release: listen.release,
            played: listen.played,
            scrobbled: listen.scrobbled,
            love,
        }
    }

    /// Rows for `listens`, with `viewer`'s love toggles.
    pub(super) async fn for_viewer(
        app: &App,
        viewer: Option<&User>,
        listens: Vec<RecentListen>,
        zone: &TimeZoneName,
    ) -> Result<Vec<Self>, WebError> {
        let loved = match viewer {
            Some(viewer) => {
                let recordings: Vec<_> = listens.iter().filter_map(|l| l.recording).collect();
                Some(app.loves().loved_among(viewer, &recordings).await?)
            }
            None => None,
        };
        let now = OffsetDateTime::now_utc();
        Ok(listens
            .into_iter()
            .map(|l| Self::new(l, zone, now, loved.as_ref()))
            .collect())
    }
}

#[derive(Template)]
#[template(path = "listening_history.html")]
struct HistoryPage {
    chrome: Chrome,
    username: String,
    public_name: String,
    /// The owner's username when they are the viewer (enables actions).
    owner: Option<String>,
    rows: Vec<ListenRow>,
    /// The current page's path, to come back to after deleting.
    path: String,
    older: Option<String>,
}

#[derive(Deserialize)]
struct HistoryQuery {
    /// `<unix seconds>.<listen id>`: show listens older than this one.
    before: Option<String>,
}

fn parse_cursor(cursor: &str) -> Option<(OffsetDateTime, ListenId)> {
    let (at, id) = cursor.split_once('.')?;
    let at = OffsetDateTime::from_unix_timestamp_nanos(at.parse().ok()?).ok()?;
    Some((at, ListenId::from_raw(id.parse().ok()?)))
}

async fn history(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Path(handle): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Response, WebError> {
    let user = visible_user(&app, viewer.as_ref(), &handle).await?;
    let before = query.before.as_deref().and_then(parse_cursor);
    let listens = app.listens().history(&user, before).await?;
    let older = listens.last().filter(|_| listens.len() >= 50).map(|last| {
        format!(
            "/user/{}/history?before={}.{}",
            user.username,
            last.started_at.unix_timestamp_nanos(),
            last.id
        )
    });
    let path = match &query.before {
        Some(before) => format!("/user/{}/history?before={before}", user.username),
        None => format!("/user/{}/history", user.username),
    };
    let zone = chrome.time_zone.clone();
    render(&HistoryPage {
        chrome,
        username: user.username.to_string(),
        public_name: user.public_name().to_owned(),
        owner: viewer
            .as_ref()
            .filter(|v| v.id == user.id)
            .map(|v| v.username.to_string()),
        rows: ListenRow::for_viewer(&app, viewer.as_ref(), listens, &zone).await?,
        path,
        older,
    })
}

#[derive(Deserialize)]
struct DeleteForm {
    return_to: Option<String>,
}

/// Deletes one of the signed-in user's own listens.
async fn delete(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    session: Session,
    Path((handle, id)): Path<(String, i64)>,
    Form(form): Form<DeleteForm>,
) -> Result<Response, WebError> {
    if !handle.eq_ignore_ascii_case(user.username.as_str()) {
        return Err(WebError::Forbidden);
    }
    let flash = if app.listens().delete(&user, ListenId::from_raw(id)).await? {
        Flash::notice("Listen deleted.")
    } else {
        Flash::alert("That listen no longer exists.")
    };
    flash.set(&session).await?;
    let back = form
        .return_to
        .as_deref()
        .and_then(LocalPath::parse)
        .unwrap_or_else(|| {
            LocalPath::parse(&format!("/user/{}", user.username)).unwrap_or_else(LocalPath::root)
        });
    Ok(Redirect::to(back.as_str()).into_response())
}
