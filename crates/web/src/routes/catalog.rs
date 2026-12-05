//! Catalog pages: artists, works, recordings, their histories, and search.
//!
//! Pages show edit controls to everyone signed in (the catalog is a wiki);
//! locked entries and restructuring controls only to editors. The
//! application layer enforces the same rules regardless of what is shown.

use std::collections::HashMap;

use crate::extract::{Path, Query};
use askama::Template;
use axum::{Router, extract::State, response::Response, routing::get};
use semitone_app::{App, ListenedTo};
use semitone_domain::{
    EditId, PerformanceId, PersonId, RecordingId, WorkId,
    account::{Permission, User},
    browse::{
        Lookup, PerformanceDetails, PerformanceLine, PersonDetails, RecordingDetails,
        RecordingLine, SearchQuery, SearchResults, WorkDetails,
    },
    catalog::{PerformanceRole, WorkRole},
    edit::{EditAuthor, EditRecord, EntityRef},
    explore::Listener,
    listening::ListeningTime,
    love::LoveTarget,
    stats::Totals,
    tag::Tagged,
    time_zone::TimeZoneName,
};
use serde::Deserialize;

use super::{loves::LoveButton, tags::TagSection};
use crate::{
    WebState,
    art::Art,
    auth::Viewer,
    error::WebError,
    format,
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/artist/{id}", get(person_page))
        .route("/work/{id}", get(work_page))
        .route("/recording/{id}", get(recording_page))
        .route("/performance/{id}", get(performance_page))
        .route("/{kind}/{id}/history", get(history_page))
        .route("/search", get(search_page))
}

// ---------------------------------------------------------------------------
// Shared view pieces
// ---------------------------------------------------------------------------

/// What the viewer may do on a catalog page, from least to most. Each
/// level includes the ones before it, so "may lock but not edit" cannot
/// be expressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Abilities {
    /// Signed out, or the entry is locked against this viewer.
    Read,
    /// May make ordinary edits to this (unlocked) entry.
    Edit,
    /// May also lock, merge, and edit locked entries.
    Restructure,
}

impl Abilities {
    pub(super) fn new(viewer: Option<&User>, locked: bool) -> Self {
        match viewer {
            Some(v) if v.can(Permission::RestructureCatalog) => Self::Restructure,
            Some(v) if v.can(Permission::EditCatalog) && !locked => Self::Edit,
            _ => Self::Read,
        }
    }

    pub(super) fn edit(self) -> bool {
        self >= Self::Edit
    }

    pub(super) fn restructure(self) -> bool {
        self == Self::Restructure
    }
}

/// The page URL of an entity, if it has one.
pub(super) fn entity_path(entity: EntityRef) -> Option<String> {
    match entity {
        EntityRef::Person(id) => Some(format!("/artist/{id}")),
        EntityRef::Work(id) => Some(format!("/work/{id}")),
        EntityRef::Recording(id) => Some(format!("/recording/{id}")),
        EntityRef::Performance(id) => Some(format!("/performance/{id}")),
        EntityRef::Release(_) | EntityRef::SourceTrack(_) => None,
    }
}

/// One edit, as history lists show it.
pub(super) struct EditView {
    pub(super) id: EditId,
    pub(super) summary: String,
    pub(super) author: Option<String>,
    pub(super) author_label: String,
    pub(super) when: String,
    pub(super) reason: Option<String>,
    pub(super) reverts: Option<EditId>,
    pub(super) reverted_by: Option<EditId>,
    pub(super) can_revert: bool,
    /// Pages of the entities the edit touched.
    pub(super) links: Vec<String>,
}

impl EditView {
    pub(super) fn new(record: EditRecord, viewer_can_edit: bool, zone: &TimeZoneName) -> Self {
        let (author, author_label) = match record.author {
            EditAuthor::User { username, .. } => (Some(username.to_string()), username.to_string()),
            EditAuthor::DeletedUser => (None, "deleted user".to_owned()),
            EditAuthor::MusicBrainz => (None, "MusicBrainz".to_owned()),
        };
        Self {
            id: record.id,
            summary: record.edit.to_string(),
            links: record
                .edit
                .entities()
                .into_iter()
                .filter_map(entity_path)
                .collect(),
            author,
            author_label,
            when: format::date_time(record.created_at, zone),
            reason: record.reason,
            reverts: record.reverts,
            reverted_by: record.reverted_by,
            can_revert: viewer_can_edit && record.revertible && record.reverted_by.is_none(),
        }
    }
}

pub(super) struct Choice {
    pub(super) value: &'static str,
    pub(super) label: &'static str,
    pub(super) selected: bool,
}

fn choices<T: Copy + PartialEq>(
    all: &[T],
    selected: Option<T>,
    name: fn(T) -> (&'static str, &'static str),
) -> Vec<Choice> {
    all.iter()
        .map(|&v| {
            let (value, label) = name(v);
            Choice {
                value,
                label,
                selected: selected == Some(v),
            }
        })
        .collect()
}

pub(super) fn work_roles() -> Vec<Choice> {
    choices(WorkRole::ALL, Some(WorkRole::Composer), |r| {
        (r.as_str(), r.label())
    })
}

pub(super) fn performance_roles() -> Vec<Choice> {
    choices(PerformanceRole::ALL, Some(PerformanceRole::Primary), |r| {
        (r.as_str(), r.label())
    })
}

/// Resolves a lookup to the entity, a redirect to its merge survivor, or 404.
fn found<T, Id>(lookup: Lookup<T, Id>) -> Option<T> {
    match lookup {
        Lookup::Found(found) => Some(found),
        _ => None,
    }
}

pub(super) fn resolve<T, Id: std::fmt::Display>(
    lookup: Lookup<T, Id>,
    path: &str,
) -> Result<T, WebError> {
    match lookup {
        Lookup::Found(found) => Ok(found),
        Lookup::MergedInto(into) => Err(WebError::Moved(format!("/{path}/{into}"))),
        Lookup::Missing => Err(WebError::NotFound),
    }
}

// ---------------------------------------------------------------------------
// Artists
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "artist.html")]
struct PersonPage {
    chrome: Chrome,
    /// This page's path, for return-to fields and sub-pages.
    path: String,
    person: PersonDetails,
    can: Abilities,
    art: Art,
    tags: TagSection,
    listeners: Vec<ListenerRow>,
}

/// Someone who listens to an entry, among the profiles the viewer may see.
pub(super) struct ListenerRow {
    username: String,
    name: String,
    time: ListeningTime,
}

impl ListenerRow {
    fn rows(listeners: Vec<Listener>) -> Vec<Self> {
        listeners
            .into_iter()
            .map(|l| Self {
                username: l.user.username.to_string(),
                name: l.user.public_name().to_owned(),
                time: l.time,
            })
            .collect()
    }
}

async fn person_page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Path(id): Path<PersonId>,
) -> Result<Response, WebError> {
    let lookup = app.catalog().person(id).await?;
    let person = resolve(lookup, "artist")?;
    let can = Abilities::new(viewer.as_ref(), person.locked);
    let tags = TagSection::load(&app, Tagged::Person(person.id), viewer.as_ref()).await?;
    let listeners = app
        .explore()
        .listeners(viewer.as_ref(), ListenedTo::Person(person.id))
        .await?;
    render(&PersonPage {
        listeners: ListenerRow::rows(listeners),
        tags,
        chrome,
        path: format!("/artist/{}", person.id),
        art: Art::named(&person.name),
        person,
        can,
    })
}

// ---------------------------------------------------------------------------
// Works
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "work.html")]
struct WorkPage {
    chrome: Chrome,
    path: String,
    work: WorkDetails,
    can: Abilities,
    art: Art,
    /// The work's recordings side by side, most listened first.
    performances: Vec<Performance>,
    /// Whether the viewer is signed in (and so has a "you" column).
    personal: bool,
    love: Option<LoveButton>,
    tags: TagSection,
    listeners: Vec<ListenerRow>,
    /// Performances of this work, compared.
    performance_rows: Vec<PerformanceRow>,
    /// (movements the viewer heard, movement count), for a signed-in viewer
    /// of a work with movements.
    completion: Option<(usize, usize)>,
}

/// A performance of a work, compared with the others.
struct PerformanceRow {
    line: PerformanceLine,
    mine: Option<ListeningTime>,
    value: u64,
    max: u64,
}

fn performance_rows(
    lines: Vec<PerformanceLine>,
    recordings: &[RecordingLine],
    mine: &HashMap<RecordingId, Totals>,
) -> Vec<PerformanceRow> {
    let max = lines
        .iter()
        .map(|l| l.totals.time.as_millis())
        .max()
        .unwrap_or(0)
        .max(1);
    lines
        .into_iter()
        .map(|line| {
            let own = recordings
                .iter()
                .filter(|r| r.performance == Some(line.id))
                .filter_map(|r| mine.get(&r.id))
                .fold(ListeningTime::ZERO, |sum, t| sum + t.time);
            PerformanceRow {
                mine: (own > ListeningTime::ZERO).then_some(own),
                value: line.totals.time.as_millis(),
                max,
                line,
            }
        })
        .collect()
}

/// One recording of a work, compared with the others.
struct Performance {
    line: RecordingLine,
    /// The viewer's own listening, if any.
    mine: Option<Totals>,
    /// Everyone's time against the most listened recording's.
    value: u64,
    max: u64,
}

fn performances(
    lines: Vec<RecordingLine>,
    mine: &HashMap<RecordingId, Totals>,
) -> Vec<Performance> {
    let mut lines = lines;
    // Most listened first; the viewer's own favourites break ties.
    lines.sort_by_key(|l| {
        (
            std::cmp::Reverse(l.totals.time),
            std::cmp::Reverse(mine.get(&l.id).map(|t| t.time)),
            l.id,
        )
    });
    let max = lines
        .first()
        .map_or(0, |l| l.totals.time.as_millis())
        .max(1);
    lines
        .into_iter()
        .map(|line| Performance {
            mine: mine.get(&line.id).copied(),
            value: line.totals.time.as_millis(),
            max,
            line,
        })
        .collect()
}

async fn work_page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Path(id): Path<WorkId>,
) -> Result<Response, WebError> {
    let lookup = app.catalog().work(id).await?;
    let mut work = resolve(lookup, "work")?;
    let mine = match &viewer {
        Some(viewer) => app.stats().own_recordings(viewer, work.id).await?,
        None => HashMap::new(),
    };
    let performance_rows = performance_rows(
        std::mem::take(&mut work.performances),
        &work.recordings,
        &mine,
    );
    let completion = (viewer.is_some() && !work.movements.is_empty()).then(|| {
        let heard: std::collections::BTreeSet<_> = work
            .recordings
            .iter()
            .filter(|r| r.work != work.id && mine.contains_key(&r.id))
            .map(|r| r.work)
            .collect();
        (heard.len(), work.movements.len())
    });
    let performances = performances(std::mem::take(&mut work.recordings), &mine);
    let love = LoveButton::for_viewer(&app, viewer.as_ref(), LoveTarget::Work(work.id)).await?;
    let tags = TagSection::load(&app, Tagged::Work(work.id), viewer.as_ref()).await?;
    let listeners = app
        .explore()
        .listeners(viewer.as_ref(), ListenedTo::Work(work.id))
        .await?;
    render(&WorkPage {
        performance_rows,
        completion,
        listeners: ListenerRow::rows(listeners),
        tags,
        love,
        performances,
        personal: viewer.is_some(),
        chrome,
        path: format!("/work/{}", work.id),
        can: Abilities::new(viewer.as_ref(), work.locked),
        art: Art::named(&work.title),
        work,
    })
}

// ---------------------------------------------------------------------------
// Recordings
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "recording.html")]
struct RecordingPage {
    chrome: Chrome,
    path: String,
    recording: RecordingDetails,
    can: Abilities,
    art: Art,
    /// Links to each source at its provider.
    source_links: Vec<Option<String>>,
    love: Option<LoveButton>,
    tags: TagSection,
}

async fn recording_page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Path(id): Path<RecordingId>,
) -> Result<Response, WebError> {
    let lookup = app.catalog().recording(id).await?;
    let recording = resolve(lookup, "recording")?;
    let love =
        LoveButton::for_viewer(&app, viewer.as_ref(), LoveTarget::Recording(recording.id)).await?;
    let tags = TagSection::load(&app, Tagged::Recording(recording.id), viewer.as_ref()).await?;
    render(&RecordingPage {
        tags,
        love,
        chrome,
        path: format!("/recording/{}", recording.id),
        can: Abilities::new(viewer.as_ref(), recording.locked),
        art: Art::named(&recording.title),
        source_links: recording
            .sources
            .iter()
            .map(|s| s.provider.item_url(&s.external_id))
            .collect(),
        recording,
    })
}

// ---------------------------------------------------------------------------
// History
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "history.html")]
struct HistoryPage {
    chrome: Chrome,
    title: String,
    back: String,
    edits: Vec<EditView>,
}

/// The kinds of catalog page, as their URLs name them.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PageKind {
    Artist,
    Work,
    Recording,
    Performance,
}

impl PageKind {
    fn entity(self, id: i64) -> EntityRef {
        match self {
            Self::Artist => EntityRef::Person(PersonId::from_raw(id)),
            Self::Work => EntityRef::Work(WorkId::from_raw(id)),
            Self::Recording => EntityRef::Recording(RecordingId::from_raw(id)),
            Self::Performance => EntityRef::Performance(PerformanceId::from_raw(id)),
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Artist => "artist",
            Self::Work => "work",
            Self::Recording => "recording",
            Self::Performance => "performance",
        }
    }
}

async fn history_page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Path((kind, id)): Path<(PageKind, i64)>,
) -> Result<Response, WebError> {
    let entity = kind.entity(id);
    let can_edit = viewer
        .as_ref()
        .is_some_and(|v| v.can(Permission::EditCatalog));
    // The entry's current name, for the heading (merged or missing
    // entries keep their number).
    let catalog = app.catalog();
    let name = match entity {
        EntityRef::Person(id) => found(catalog.person(id).await?).map(|p| p.name),
        EntityRef::Work(id) => found(catalog.work(id).await?).map(|w| w.title),
        EntityRef::Recording(id) => found(catalog.recording(id).await?).map(|r| r.title),
        EntityRef::Performance(id) => found(catalog.performance(id).await?).map(|p| p.title),
        _ => None,
    };
    let edits = app.catalog().history(entity).await?;
    let edits = edits
        .into_iter()
        .map(|e| EditView::new(e, can_edit, &chrome.time_zone))
        .collect();
    render(&HistoryPage {
        edits,
        chrome,
        title: match name {
            Some(name) => format!("History of “{name}”"),
            None => format!("History of {} #{id}", kind.noun()),
        },
        back: entity_path(entity).unwrap_or_else(|| "/".to_owned()),
    })
}

// ---------------------------------------------------------------------------
// Performances
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "performance.html")]
struct PerformancePage {
    chrome: Chrome,
    path: String,
    performance: PerformanceDetails,
    can: Abilities,
    /// The viewer's own time per recording, in the page's order.
    mine: Vec<Option<ListeningTime>>,
    /// Movements of this performance the viewer has heard, when signed in.
    heard: Option<usize>,
}

async fn performance_page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Path(id): Path<PerformanceId>,
) -> Result<Response, WebError> {
    let lookup = app.catalog().performance(id).await?;
    let performance = resolve(lookup, "performance")?;
    let own = match &viewer {
        Some(viewer) => Some(app.stats().own_recordings(viewer, performance.work).await?),
        None => None,
    };
    let mine: Vec<_> = performance
        .recordings
        .iter()
        .map(|r| own.as_ref().and_then(|own| own.get(&r.id)).map(|t| t.time))
        .collect();
    let heard = own.as_ref().map(|_| {
        let movements: std::collections::BTreeSet<_> = performance
            .recordings
            .iter()
            .zip(&mine)
            .filter(|(r, time)| r.work != performance.work && time.is_some())
            .map(|(r, _)| r.work)
            .collect();
        movements.len()
    });
    render(&PerformancePage {
        chrome,
        path: format!("/performance/{}", performance.id),
        can: Abilities::new(viewer.as_ref(), performance.locked),
        performance,
        mine,
        heard,
    })
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "search.html")]
struct SearchPage {
    chrome: Chrome,
    query: String,
    results: Option<SearchResults>,
}

#[derive(Deserialize)]
struct SearchParams {
    #[serde(default)]
    q: String,
}

async fn search_page(
    State(app): State<App>,
    chrome: Chrome,
    Query(params): Query<SearchParams>,
) -> Result<Response, WebError> {
    let results = match SearchQuery::parse(&params.q) {
        Some(query) => Some(app.catalog().search(&query).await?),
        None => None,
    };
    render(&SearchPage {
        chrome,
        query: params.q,
        results,
    })
}
