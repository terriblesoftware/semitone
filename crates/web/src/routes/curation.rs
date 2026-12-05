//! Changing the catalog: edits, reverts, merge proposals, and the
//! community-wide views of what changed (recent changes, open merges).
//!
//! Writes follow post/redirect/get: the outcome is flashed and the editor
//! returns to the page they edited from.

use std::collections::HashMap;

use crate::extract::{Form, Path};
use askama::Template;
use axum::{
    Router,
    extract::State,
    response::{Redirect, Response},
    routing::{get, post},
};
use semitone_app::{App, EditError, ProposeMergeError};
use semitone_domain::{
    EditId, ProposalId,
    account::Permission,
    edit::{EntityRef, MergeTarget},
};
use tower_sessions::Session;

use super::catalog::{EditView, entity_path};
use crate::{
    WebState,
    auth::{SignedIn, Viewer},
    edit_form::{self, Invalid},
    error::WebError,
    flash::Flash,
    format::{self, sentence},
    page::{Chrome, render},
};

pub(super) fn routes() -> Router<WebState> {
    Router::new()
        .route("/catalog/edit", post(edit))
        .route("/catalog/works", post(create_work))
        .route("/catalog/performances", post(create_performance))
        .route("/catalog/edits/{id}/revert", post(revert))
        .route("/catalog/proposals", post(propose))
        .route("/edit/recent", get(recent_page))
        .route("/edit/merges", get(merges_page))
        .route("/edit/unmatched", get(unmatched_page))
        .route("/edit/merges/{id}/{decision}", post(decide))
}

type Fields = HashMap<String, String>;

/// Turns the outcome of an edit into a flash; internal errors propagate.
fn outcome(result: Result<EditId, EditError>, success: &str) -> Result<Flash, WebError> {
    match result {
        Ok(_) => Ok(Flash::notice(success)),
        Err(EditError::NoChange) => Ok(Flash::notice("Nothing to change.")),
        Err(EditError::Internal(err)) => Err(err.into()),
        Err(other) => Ok(Flash::alert(sentence(&other.to_string()))),
    }
}

async fn edit(
    State(app): State<App>,
    SignedIn(actor): SignedIn,
    session: Session,
    Form(fields): Form<Fields>,
) -> Result<Redirect, WebError> {
    let return_to = edit_form::return_to(&fields);
    let flash = match edit_form::parse(&fields) {
        Ok(form) => outcome(
            app.catalog().edit(&actor, form.edit, form.reason).await,
            "Saved.",
        )?,
        Err(Invalid(message)) => Flash::alert(message),
    };
    flash.set(&session).await?;
    Ok(Redirect::to(return_to.as_str()))
}

/// Creates a work, or a movement when a parent is given.
async fn create_work(
    State(app): State<App>,
    SignedIn(actor): SignedIn,
    session: Session,
    Form(fields): Form<Fields>,
) -> Result<Redirect, WebError> {
    let return_to = edit_form::return_to(&fields);
    let form = match edit_form::new_work(&fields) {
        Ok(form) => form,
        Err(Invalid(message)) => {
            Flash::alert(message).set(&session).await?;
            return Ok(Redirect::to(return_to.as_str()));
        }
    };
    let movement = form.placement.is_some();
    match app
        .catalog()
        .create_work(
            &actor,
            form.title,
            form.headline,
            form.placement,
            form.reason,
        )
        .await
    {
        Ok(work) => {
            let message = if movement {
                "Movement added."
            } else {
                "Work created."
            };
            Flash::notice(message).set(&session).await?;
            // A new movement is seen in its parent's list; a new work opens
            // where its composer and movements are added.
            Ok(Redirect::to(
                if movement {
                    return_to.as_str().to_owned()
                } else {
                    format!("/work/{work}/edit")
                }
                .as_str(),
            ))
        }
        Err(EditError::Internal(err)) => Err(err.into()),
        Err(other) => {
            Flash::alert(sentence(&other.to_string()))
                .set(&session)
                .await?;
            Ok(Redirect::to(return_to.as_str()))
        }
    }
}

/// Creates a performance of a work, then shows it.
async fn create_performance(
    State(app): State<App>,
    SignedIn(actor): SignedIn,
    session: Session,
    Form(fields): Form<Fields>,
) -> Result<Redirect, WebError> {
    let return_to = edit_form::return_to(&fields);
    let form = match edit_form::new_performance(&fields) {
        Ok(form) => form,
        Err(Invalid(message)) => {
            Flash::alert(message).set(&session).await?;
            return Ok(Redirect::to(return_to.as_str()));
        }
    };
    match app
        .catalog()
        .create_performance(&actor, form.work, form.title, form.reason)
        .await
    {
        Ok(performance) => {
            Flash::notice("Performance created. Group its recordings from their pages.")
                .set(&session)
                .await?;
            Ok(Redirect::to(&format!("/performance/{performance}")))
        }
        Err(EditError::Internal(err)) => Err(err.into()),
        Err(other) => {
            Flash::alert(sentence(&other.to_string()))
                .set(&session)
                .await?;
            Ok(Redirect::to(return_to.as_str()))
        }
    }
}

async fn revert(
    State(app): State<App>,
    SignedIn(actor): SignedIn,
    session: Session,
    Path(id): Path<EditId>,
    Form(fields): Form<Fields>,
) -> Result<Redirect, WebError> {
    let return_to = edit_form::return_to(&fields);
    let flash = match edit_form::reason(&fields) {
        Ok(reason) => outcome(app.catalog().revert(&actor, id, reason).await, "Reverted.")?,
        Err(Invalid(message)) => Flash::alert(message),
    };
    flash.set(&session).await?;
    Ok(Redirect::to(return_to.as_str()))
}

async fn propose(
    State(app): State<App>,
    SignedIn(actor): SignedIn,
    session: Session,
    Form(fields): Form<Fields>,
) -> Result<Redirect, WebError> {
    let return_to = edit_form::return_to(&fields);
    let parsed = edit_form::merge_target(&fields)
        .and_then(|target| Ok((target, edit_form::reason(&fields)?)));
    let flash = match parsed {
        Err(Invalid(message)) => Flash::alert(message),
        Ok((target, reason)) => match app.catalog().propose_merge(&actor, target, reason).await {
            Ok(_) => Flash::notice("Merge proposed. An editor will review it."),
            Err(ProposeMergeError::Internal(err)) => return Err(err.into()),
            Err(other) => Flash::alert(sentence(&other.to_string())),
        },
    };
    flash.set(&session).await?;
    Ok(Redirect::to(return_to.as_str()))
}

// ---------------------------------------------------------------------------
// Recent changes
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "unmatched.html")]
struct UnmatchedPage {
    chrome: Chrome,
    tracks: Vec<UnmatchedRow>,
    can_edit: bool,
}

struct UnmatchedRow {
    id: i64,
    title: String,
    provider: &'static str,
    seen: String,
}

/// Provider tracks matched to no recording (an editor unmatched them):
/// their listens count nowhere until they are matched again.
async fn unmatched_page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
) -> Result<Response, WebError> {
    let tracks = app
        .catalog()
        .unmatched()
        .await?
        .into_iter()
        .map(|t| UnmatchedRow {
            id: t.id.get(),
            title: t.title,
            provider: t.provider.label(),
            seen: crate::format::date(t.first_seen_at),
        })
        .collect();
    let can_edit = viewer
        .as_ref()
        .is_some_and(|v| v.can(Permission::EditCatalog));
    render(&UnmatchedPage {
        chrome,
        tracks,
        can_edit,
    })
}

#[derive(Template)]
#[template(path = "recent_changes.html")]
struct RecentPage {
    chrome: Chrome,
    edits: Vec<EditView>,
}

async fn recent_page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
) -> Result<Response, WebError> {
    let can_edit = viewer
        .as_ref()
        .is_some_and(|v| v.can(Permission::EditCatalog));
    let edits = app.catalog().recent_edits().await?;
    let edits = edits
        .into_iter()
        .map(|e| EditView::new(e, can_edit, &chrome.time_zone))
        .collect();
    render(&RecentPage { chrome, edits })
}

// ---------------------------------------------------------------------------
// Merge proposals
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "merges.html")]
struct MergesPage {
    chrome: Chrome,
    proposals: Vec<ProposalView>,
    can_decide: bool,
}

struct ProposalView {
    id: i64,
    kind: &'static str,
    from: String,
    into: String,
    author: Option<String>,
    reason: Option<String>,
    when: String,
}

fn merge_paths(target: MergeTarget) -> (&'static str, String, String) {
    let [from, into] = target.entities();
    let kind = match target {
        MergeTarget::Persons { .. } => "artist",
        MergeTarget::Works { .. } => "work",
        MergeTarget::Recordings { .. } => "recording",
    };
    let path = |e: EntityRef| entity_path(e).unwrap_or_default();
    (kind, path(from), path(into))
}

async fn merges_page(
    State(app): State<App>,
    Viewer(viewer): Viewer,
    chrome: Chrome,
) -> Result<Response, WebError> {
    let proposals = app.catalog().open_proposals().await?;
    render(&MergesPage {
        chrome,
        can_decide: viewer
            .as_ref()
            .is_some_and(|v| v.can(Permission::RestructureCatalog)),
        proposals: proposals
            .into_iter()
            .map(|p| {
                let (kind, from, into) = merge_paths(p.target);
                ProposalView {
                    id: p.id.get(),
                    kind,
                    from,
                    into,
                    author: p.author,
                    reason: p.reason,
                    when: format::date(p.created_at),
                }
            })
            .collect(),
    })
}

/// An editor's answer to a merge proposal, from the URL.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Decision {
    Accept,
    Reject,
}

async fn decide(
    State(app): State<App>,
    SignedIn(actor): SignedIn,
    session: Session,
    Path((id, decision)): Path<(ProposalId, Decision)>,
) -> Result<Redirect, WebError> {
    let accept = matches!(decision, Decision::Accept);
    let flash = match app.catalog().resolve_proposal(&actor, id, accept).await {
        Ok(Some(_)) => Flash::notice("Merged."),
        Ok(None) => Flash::notice("Proposal rejected."),
        Err(EditError::Internal(err)) => return Err(err.into()),
        Err(other) => Flash::alert(sentence(&other.to_string())),
    };
    flash.set(&session).await?;
    Ok(Redirect::to("/edit/merges"))
}
