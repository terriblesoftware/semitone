//! Curating the shared catalog: browsing, wiki-style edits with history and
//! revert, and merges (proposed by anyone, performed by editors).

use semitone_db::{
    browse::{self, ProposeError},
    catalog,
    edits::{self, ApplyError, NewEdit, RecordError},
};
use semitone_domain::{
    EditId, PerformanceId, PersonId, ProposalId, RecordingId, WorkId,
    account::{Permission, PermissionDenied, User},
    browse::{
        Lookup, MergeProposal, PerformanceDetails, PersonDetails, RecordingDetails, SearchQuery,
        SearchResults, UnmatchedTrack, WorkDetails,
    },
    catalog::{Headline, Placement, Title},
    edit::{CatalogEdit, EditQuota, EditReason, EditRecord, EditSource, EntityRef, MergeTarget},
};
use thiserror::Error;
use time::{Duration, OffsetDateTime};

use crate::{CatalogService, InternalError, error::internal_error_conversions};

/// Who is making an edit.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Editor<'a> {
    User(&'a User),
    MusicBrainz,
}

/// How many entries history lists and queues show.
const LIST_LIMIT: i64 = 100;
const SEARCH_LIMIT: i64 = 20;

#[derive(Debug, Error)]
pub enum EditError {
    #[error("that change does nothing")]
    NoChange,
    #[error(transparent)]
    Forbidden(#[from] PermissionDenied),
    #[error("you have made too many edits recently; please wait a while")]
    QuotaExceeded,
    #[error("someone else changed this in the meantime; reload and try again")]
    Conflict,
    #[error("that no longer exists")]
    NotFound(EntityRef),
    #[error("that was merged into another entry; edit that one instead")]
    Merged(EntityRef),
    #[error("a work cannot become part of itself")]
    Cycle,
    #[error("a recording can only belong to a performance of its own work; regroup it first")]
    OutsidePerformance,
    #[error("that edit cannot be undone automatically")]
    NotRevertible,
    #[error("no such edit")]
    UnknownEdit,
    #[error("that edit has already been reverted")]
    AlreadyReverted,
    #[error("no such open proposal")]
    UnknownProposal,
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(EditError);

impl From<ApplyError> for EditError {
    fn from(err: ApplyError) -> Self {
        match err {
            ApplyError::Conflict => Self::Conflict,
            ApplyError::NotFound(entity) => Self::NotFound(entity),
            ApplyError::Merged(entity) => Self::Merged(entity),
            ApplyError::Cycle => Self::Cycle,
            ApplyError::OutsidePerformance => Self::OutsidePerformance,
            ApplyError::Unsupported => Self::NotRevertible,
            ApplyError::Db(db) => db.into(),
        }
    }
}

impl From<RecordError> for EditError {
    fn from(err: RecordError) -> Self {
        match err {
            RecordError::AlreadyReverted => Self::AlreadyReverted,
            RecordError::Db(db) => db.into(),
        }
    }
}

#[derive(Debug, Error)]
pub enum ProposeMergeError {
    #[error("an entry cannot be merged into itself")]
    SameEntity,
    #[error("this merge has already been proposed")]
    AlreadyProposed,
    #[error(transparent)]
    Forbidden(#[from] PermissionDenied),
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(ProposeMergeError);

impl CatalogService<'_> {
    // -- Browsing ------------------------------------------------------------

    pub async fn person(
        self,
        id: PersonId,
    ) -> Result<Lookup<PersonDetails, PersonId>, InternalError> {
        let mut conn = self.app.db.connection().await?;
        Ok(browse::person(&mut conn, id).await?)
    }

    pub async fn work(self, id: WorkId) -> Result<Lookup<WorkDetails, WorkId>, InternalError> {
        let mut conn = self.app.db.connection().await?;
        Ok(browse::work(&mut conn, id).await?)
    }

    pub async fn recording(
        self,
        id: RecordingId,
    ) -> Result<Lookup<RecordingDetails, RecordingId>, InternalError> {
        let mut conn = self.app.db.connection().await?;
        Ok(browse::recording(&mut conn, id).await?)
    }

    pub async fn search(self, query: &SearchQuery) -> Result<SearchResults, InternalError> {
        let mut conn = self.app.db.connection().await?;
        Ok(browse::search(&mut conn, query, SEARCH_LIMIT).await?)
    }

    pub async fn unmatched(self) -> Result<Vec<UnmatchedTrack>, InternalError> {
        let mut conn = self.app.db.connection().await?;
        Ok(browse::unmatched_tracks(&mut conn, LIST_LIMIT).await?)
    }

    pub async fn history(self, entity: EntityRef) -> Result<Vec<EditRecord>, InternalError> {
        Ok(edits::for_entity(self.app.db.pool(), entity, LIST_LIMIT).await?)
    }

    pub async fn recent_edits(self) -> Result<Vec<EditRecord>, InternalError> {
        Ok(edits::recent(self.app.db.pool(), LIST_LIMIT).await?)
    }

    // -- Editing -------------------------------------------------------------

    /// Applies an edit on behalf of `actor`, recording it in the history.
    pub async fn edit(
        self,
        actor: &User,
        edit: CatalogEdit,
        reason: Option<EditReason>,
    ) -> Result<EditId, EditError> {
        self.commit(Editor::User(actor), &edit, reason.as_ref(), None)
            .await
    }

    /// Undoes an earlier edit by applying its inverse, which only succeeds
    /// if nothing it touched has changed since.
    pub async fn revert(
        self,
        actor: &User,
        target: EditId,
        reason: Option<EditReason>,
    ) -> Result<EditId, EditError> {
        let found = edits::revert_target(self.app.db.pool(), target)
            .await?
            .ok_or(EditError::UnknownEdit)?;
        if found.already_reverted {
            return Err(EditError::AlreadyReverted);
        }
        let inverse = found.inverse.ok_or(EditError::NotRevertible)?;
        self.commit(Editor::User(actor), &inverse, reason.as_ref(), Some(target))
            .await
    }

    /// Creates a new whole work.
    pub async fn performance(
        self,
        id: PerformanceId,
    ) -> Result<Lookup<PerformanceDetails, PerformanceId>, InternalError> {
        let mut conn = self.app.db.connection().await?;
        Ok(browse::performance(&mut conn, id).await?)
    }

    /// Creates an (empty) performance of `work`; recordings are then
    /// grouped into it with ordinary edits.
    pub async fn create_performance(
        self,
        actor: &User,
        work: WorkId,
        title: Title,
        reason: Option<EditReason>,
    ) -> Result<PerformanceId, EditError> {
        actor.authorize(Permission::EditCatalog)?;
        let mut tx = self.app.db.begin().await?;
        self.check_quota(&mut tx, actor).await?;
        let locked = edits::any_locked(
            &mut tx,
            &std::collections::BTreeSet::from([EntityRef::Work(work)]),
        )
        .await?;
        actor.authorize(if locked {
            Permission::RestructureCatalog
        } else {
            Permission::EditCatalog
        })?;
        let performance = catalog::insert_performance(&mut *tx, work, &title)
            .await?
            .ok_or(EditError::NotFound(EntityRef::Work(work)))?;
        let edit = CatalogEdit::CreatePerformance {
            performance,
            work,
            title,
        };
        edits::record(
            &mut tx,
            &NewEdit {
                source: EditSource::User,
                actor: Some(actor.id),
                edit: &edit,
                reason: reason.as_ref(),
                reverts: None,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(performance)
    }

    /// Creates a work, or (with `placement`) a movement of another work.
    /// Creation and placement are two edits in history, applied atomically;
    /// placing under a locked work needs an editor, as any edit to it does.
    pub async fn create_work(
        self,
        actor: &User,
        title: Title,
        headline: Headline,
        placement: Option<Placement>,
        reason: Option<EditReason>,
    ) -> Result<WorkId, EditError> {
        actor.authorize(Permission::EditCatalog)?;
        let mut tx = self.app.db.begin().await?;
        self.check_quota(&mut tx, actor).await?;
        let work = catalog::insert_work(&mut *tx, &title, None, headline).await?;
        let edit = CatalogEdit::CreateWork {
            work,
            title,
            headline,
        };
        edits::record(
            &mut tx,
            &NewEdit {
                source: EditSource::User,
                actor: Some(actor.id),
                edit: &edit,
                reason: reason.as_ref(),
                reverts: None,
            },
        )
        .await?;
        if let Some(placement) = placement {
            let place = CatalogEdit::SetPlacement {
                work,
                from: None,
                to: Some(placement),
            };
            self.commit_in(&mut tx, Editor::User(actor), &place, reason.as_ref(), None)
                .await?;
        }
        tx.commit().await?;
        Ok(work)
    }

    /// The one path every edit takes: quota, permission (lock-aware),
    /// compare-and-set application, and history, all in one transaction.
    pub(crate) async fn commit(
        self,
        editor: Editor<'_>,
        edit: &CatalogEdit,
        reason: Option<&EditReason>,
        reverts: Option<EditId>,
    ) -> Result<EditId, EditError> {
        if edit.is_noop() {
            return Err(EditError::NoChange);
        }
        let mut tx = self.app.db.begin().await?;
        let id = self
            .commit_in(&mut tx, editor, edit, reason, reverts)
            .await?;
        tx.commit().await?;
        tracing::info!(edit = %id, summary = %edit, "catalog edited");
        Ok(id)
    }

    /// [`Self::commit`] within the caller's transaction, so several edits
    /// can form one atomic change.
    async fn commit_in(
        self,
        tx: &mut semitone_db::Transaction,
        editor: Editor<'_>,
        edit: &CatalogEdit,
        reason: Option<&EditReason>,
        reverts: Option<EditId>,
    ) -> Result<EditId, EditError> {
        let touches_locked = edits::any_locked(&mut *tx, &edit.entities()).await?;
        let required = edit.required_permission(touches_locked);
        let (source, actor) = match editor {
            Editor::User(user) => {
                self.check_quota(tx, user).await?;
                user.authorize(required)?;
                (EditSource::User, Some(user.id))
            }
            // Automated sources make ordinary edits only: they never merge,
            // and never touch what editors have locked.
            Editor::MusicBrainz => {
                if required != Permission::EditCatalog {
                    return Err(EditError::Forbidden(PermissionDenied(required)));
                }
                (EditSource::MusicBrainz, None)
            }
        };

        edits::apply(&mut *tx, edit).await?;
        Ok(edits::record(
            &mut *tx,
            &NewEdit {
                source,
                actor,
                edit,
                reason,
                reverts,
            },
        )
        .await?)
    }

    async fn check_quota(
        self,
        tx: &mut semitone_db::Transaction,
        actor: &User,
    ) -> Result<(), EditError> {
        let now = OffsetDateTime::now_utc();
        let recent =
            edits::count_by_actor_since(&mut **tx, actor.id, now - Duration::hours(1)).await?;
        if EditQuota::DEFAULT.allows(actor, recent, now) {
            Ok(())
        } else {
            Err(EditError::QuotaExceeded)
        }
    }

    // -- Merges --------------------------------------------------------------

    /// Asks editors to merge two entries. Open to every user.
    pub async fn propose_merge(
        self,
        actor: &User,
        target: MergeTarget,
        reason: Option<EditReason>,
    ) -> Result<ProposalId, ProposeMergeError> {
        actor.authorize(Permission::EditCatalog)?;
        if target.is_reflexive() {
            return Err(ProposeMergeError::SameEntity);
        }
        let mut conn = self.app.db.connection().await?;
        browse::propose_merge(
            &mut conn,
            target,
            Some(actor.id),
            reason.as_ref().map(EditReason::as_str),
        )
        .await
        .map_err(|err| match err {
            ProposeError::AlreadyProposed => ProposeMergeError::AlreadyProposed,
            ProposeError::Db(db) => db.into(),
        })
    }

    pub async fn open_proposals(self) -> Result<Vec<MergeProposal>, InternalError> {
        let mut conn = self.app.db.connection().await?;
        Ok(browse::open_proposals(&mut conn, LIST_LIMIT).await?)
    }

    /// Accepts (performing the merge) or rejects a proposal. Editors only.
    pub async fn resolve_proposal(
        self,
        actor: &User,
        proposal: ProposalId,
        accept: bool,
    ) -> Result<Option<EditId>, EditError> {
        actor.authorize(Permission::RestructureCatalog)?;
        let mut tx = self.app.db.begin().await?;
        let target = browse::open_proposal(&mut tx, proposal)
            .await?
            .ok_or(EditError::UnknownProposal)?;
        let merged = if accept {
            let edit = CatalogEdit::Merge(target);
            edits::apply(&mut tx, &edit).await?;
            let id = edits::record(
                &mut tx,
                &NewEdit {
                    source: EditSource::User,
                    actor: Some(actor.id),
                    edit: &edit,
                    reason: None,
                    reverts: None,
                },
            )
            .await?;
            Some(id)
        } else {
            None
        };
        browse::resolve_proposal(&mut tx, proposal, actor.id, merged).await?;
        tx.commit().await?;
        Ok(merged)
    }
}
