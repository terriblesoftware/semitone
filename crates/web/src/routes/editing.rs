//! Edit pages: everything about one recording, work or artist that can be
//! corrected, phrased as the questions people actually have ("Which piece
//! is this?", "Who composed it?"), each with its current answer and a way
//! to change it. Every change is an ordinary catalog edit: compare-and-set,
//! recorded in history, revertible, and refused on locked entries for
//! anyone but editors.

use askama::Template;
use axum::{
    Router,
    extract::{Path, State},
    response::Response,
    routing::get,
};
use semitone_app::App;
use semitone_domain::{
    PersonId, RecordingId, WorkId,
    browse::{PerformanceLine, PersonDetails, RecordingDetails, WorkCredit, WorkDetails, WorkRef},
    catalog::{Headline, WorkRole},
};

use super::catalog::{Abilities, Choice, performance_roles, resolve, work_roles};
use crate::{
    WebState,
    auth::Viewer,
    error::WebError,
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/recording/{id}/edit", get(recording))
        .route("/work/{id}/edit", get(work))
        .route("/artist/{id}/edit", get(artist))
}

/// A movement of a work, as the edit page names it.
struct Movement {
    id: WorkId,
    title: String,
    /// Its number within the work, if known.
    position: Option<String>,
}

/// The whole work a recording belongs to, and the movement if it is one.
struct Piece {
    whole: WorkDetails,
    /// The movement, when the recording is of one.
    movement: Option<Movement>,
}

impl Piece {
    fn composers(&self) -> Vec<&WorkCredit> {
        self.whole
            .credits
            .iter()
            .filter(|c| c.role == WorkRole::Composer)
            .collect()
    }

    fn by_composer(&self) -> bool {
        self.whole.headline == Headline::Composer
    }
}

#[derive(Template)]
#[template(path = "edit_recording.html")]
struct RecordingEdit {
    chrome: Chrome,
    path: String,
    recording: RecordingDetails,
    piece: Piece,
    /// Performances of the whole work, to choose from.
    performances: Vec<PerformanceLine>,
    roles: Vec<Choice>,
    can: Abilities,
}

async fn recording(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Path(id): Path<RecordingId>,
) -> Result<Response, WebError> {
    let recording = resolve(app.catalog().recording(id).await?, "recording")?;
    let node = resolve(app.catalog().work(recording.work).await?, "work")?;
    let piece = match node.ancestors.first() {
        None => Piece {
            whole: node,
            movement: None,
        },
        Some(root) => {
            let root = root.id;
            let movement = Movement {
                id: node.id,
                title: node.title.clone(),
                position: node.position.map(|p| p.to_string()),
            };
            Piece {
                whole: resolve(app.catalog().work(root).await?, "work")?,
                movement: Some(movement),
            }
        }
    };
    let performances = piece.whole.performances.clone();
    let locked = recording.locked;
    render(&RecordingEdit {
        chrome,
        path: format!("/recording/{}/edit", recording.id),
        recording,
        piece,
        performances,
        roles: performance_roles(),
        can: Abilities::new(viewer.as_ref(), locked),
    })
}

#[derive(Template)]
#[template(path = "edit_work.html")]
struct WorkEdit {
    chrome: Chrome,
    path: String,
    work: WorkDetails,
    /// The whole work's id, when this is a movement.
    parent: Option<WorkRef>,
    roles: Vec<Choice>,
    can: Abilities,
}

impl WorkEdit {
    fn by_composer(&self) -> bool {
        self.work.headline == Headline::Composer
    }
}

async fn work(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Path(id): Path<WorkId>,
) -> Result<Response, WebError> {
    let work = resolve(app.catalog().work(id).await?, "work")?;
    let parent = work.ancestors.last().cloned();
    let locked = work.locked;
    render(&WorkEdit {
        chrome,
        path: format!("/work/{}/edit", work.id),
        work,
        parent,
        roles: work_roles(),
        can: Abilities::new(viewer.as_ref(), locked),
    })
}

#[derive(Template)]
#[template(path = "edit_artist.html")]
struct ArtistEdit {
    chrome: Chrome,
    path: String,
    person: PersonDetails,
    can: Abilities,
}

async fn artist(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
    Path(id): Path<PersonId>,
) -> Result<Response, WebError> {
    let person = resolve(app.catalog().person(id).await?, "artist")?;
    let locked = person.locked;
    render(&ArtistEdit {
        chrome,
        path: format!("/artist/{}/edit", person.id),
        person,
        can: Abilities::new(viewer.as_ref(), locked),
    })
}
