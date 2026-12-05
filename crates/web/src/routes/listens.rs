//! A user's listens as rows people can act on, as on Last.fm: every
//! title, artist and work links to its catalog page (where it can be
//! corrected), and owners can delete a listen. Also the full, paginated
//! history.

use crate::extract::{Form, Path, Query};
use askama::Template;
use axum::{
    Router,
    extract::State,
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
    stats::{ListenedWork, RecentListen, WorkRef},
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

/// Listens per history page (as the listening service pages them).
const HISTORY_PAGE: usize = semitone_app::HISTORY_PAGE as usize;

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/user/{username}/history", get(history))
        .route("/user/{username}/listens/{id}/delete", post(delete))
}

/// A page to link to, and what to call it.
pub(super) struct Link {
    pub(super) href: String,
    pub(super) title: String,
}

/// A listen's work as links: the whole work, then the movement if any.
pub(super) struct WorkLinks {
    pub(super) whole: Link,
    pub(super) movement: Option<Link>,
}

/// One listen, as a row in a list.
pub(super) struct ListenRow {
    pub(super) id: ListenId,
    pub(super) art: Art,
    pub(super) title: String,
    pub(super) recording: Option<String>,
    /// (link, name) per headliner.
    pub(super) artists: Vec<(String, String)>,
    /// The work, when the row shows it (not when the title already says it).
    pub(super) work: Option<WorkLinks>,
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
        let link = |w: &WorkRef| Link {
            href: format!("/work/{}", w.id),
            title: w.title.clone(),
        };
        // The title usually names the work already ("Symphony No. 3:
        // I. Dies irae"; a song is its own work): repeating it says
        // nothing, so the row shows the album instead. "Go to work" stays
        // in the row's menu.
        let work = listen
            .work
            .as_ref()
            .filter(|work| !names(&listen.title, &work.whole().title))
            .map(|work| match work {
                ListenedWork::Whole(whole) => WorkLinks {
                    whole: link(whole),
                    movement: None,
                },
                ListenedWork::Movement { movement, of } => WorkLinks {
                    whole: link(of),
                    movement: Some(link(movement)),
                },
            });
        let love = listen.recording.zip(loved).map(|(recording, loved)| {
            LoveButton::compact(LoveTarget::Recording(recording), loved.contains(&recording))
        });
        let work_link = listen
            .work
            .as_ref()
            .map(|w| format!("/work/{}", w.whole().id));
        Self {
            id: listen.id,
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
    /// Show listens older than this one.
    before: Option<String>,
}

/// A place in a listening history: just after a listen, so the next page
/// starts with the listens older than it. Written in URLs as
/// `<unix nanoseconds>.<listen id>`; this type owns both directions, so
/// what a page links to always parses back to the same place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HistoryCursor {
    started_at: OffsetDateTime,
    id: ListenId,
}

impl HistoryCursor {
    fn after(listen: &RecentListen) -> Self {
        Self {
            started_at: listen.started_at,
            id: listen.id,
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let (at, id) = text.split_once('.')?;
        Some(Self {
            started_at: OffsetDateTime::from_unix_timestamp_nanos(at.parse().ok()?).ok()?,
            id: ListenId::from_raw(id.parse().ok()?),
        })
    }
}

impl std::fmt::Display for HistoryCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.started_at.unix_timestamp_nanos(), self.id)
    }
}

async fn history(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Path(handle): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Response, WebError> {
    let user = visible_user(&app, viewer.as_ref(), &handle).await?;
    let before = query.before.as_deref().and_then(HistoryCursor::parse);
    let listens = app
        .listens()
        .history(&user, before.map(|c| (c.started_at, c.id)))
        .await?;
    let page = |cursor: Option<HistoryCursor>| match cursor {
        Some(cursor) => format!("/user/{}/history?before={cursor}", user.username),
        None => format!("/user/{}/history", user.username),
    };
    let older = listens
        .last()
        .filter(|_| listens.len() >= HISTORY_PAGE)
        .map(|last| page(Some(HistoryCursor::after(last))));
    let path = page(before);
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
    Path((handle, id)): Path<(String, ListenId)>,
    Form(form): Form<DeleteForm>,
) -> Result<Response, WebError> {
    if !handle.eq_ignore_ascii_case(user.username.as_str()) {
        return Err(WebError::Forbidden);
    }
    let flash = if app.listens().delete(&user, id).await? {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_cursors_survive_the_url() {
        let cursor = HistoryCursor {
            started_at: OffsetDateTime::from_unix_timestamp_nanos(1_700_000_000_123_456_789)
                .unwrap(),
            id: ListenId::from_raw(42),
        };
        assert_eq!(HistoryCursor::parse(&cursor.to_string()), Some(cursor));
        assert_eq!(HistoryCursor::parse("nonsense"), None);
        assert_eq!(HistoryCursor::parse("1.x"), None);
    }
}
