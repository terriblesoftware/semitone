//! Instance administration: managing users and invites, and catalog-wide
//! maintenance.

use semitone_db::{Lock, catalog, invites, users};
use semitone_domain::{
    UserId,
    account::{AccountStatus, Permission, PermissionDenied, Role, User},
    invite::{Invite, InviteCode, InviteLifetime},
};
use thiserror::Error;
use time::OffsetDateTime;

use crate::{AdminService, InternalError, entropy, error::internal_error_conversions, jobs::Job};

#[derive(Debug, Error)]
pub enum AdminError {
    #[error(transparent)]
    Forbidden(#[from] PermissionDenied),
    #[error("no such user")]
    UserNotFound,
    #[error("no such unredeemed invite")]
    InviteNotFound,
    #[error("the instance must keep at least one active admin")]
    LastAdmin,
    #[error("you cannot disable your own account")]
    CannotDisableSelf,
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(AdminError);

/// An administrative change to a single account.
#[derive(Debug, Clone, Copy)]
enum Amendment {
    Role(Role),
    Status(AccountStatus),
}

impl Amendment {
    fn applied_to(self, user: &User) -> User {
        let mut amended = user.clone();
        match self {
            Self::Role(role) => amended.role = role,
            Self::Status(status) => amended.status = status,
        }
        amended
    }
}

/// A requested change to an account's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusChange {
    Enable,
    Disable,
}

impl AdminService<'_> {
    /// Whether MusicBrainz enrichment is configured on this instance.
    #[must_use]
    pub fn musicbrainz_enabled(self) -> bool {
        self.app.musicbrainz.is_some()
    }

    /// Queues a MusicBrainz lookup for every track not yet linked there:
    /// new tracks are looked up as they arrive, but tracks seen before
    /// enrichment was enabled are not. Returns how many were queued, or
    /// `None` when enrichment is not configured. Lookups already queued
    /// are not queued twice.
    pub async fn enrich_existing(self, actor: &User) -> Result<Option<usize>, AdminError> {
        actor.authorize(Permission::RestructureCatalog)?;
        if self.app.musicbrainz.is_none() {
            return Ok(None);
        }
        let tracks = catalog::unenriched_source_tracks(self.app.db.pool()).await?;
        for &track in &tracks {
            self.app.enqueue(Job::EnrichSourceTrack { track }).await?;
        }
        Ok(Some(tracks.len()))
    }

    /// All users, oldest first.
    pub async fn list_users(self, actor: &User) -> Result<Vec<User>, AdminError> {
        actor.authorize(Permission::ManageUsers)?;
        Ok(users::list(self.app.db.pool()).await?)
    }

    pub async fn change_role(
        self,
        actor: &User,
        target: UserId,
        role: Role,
    ) -> Result<User, AdminError> {
        actor.authorize(Permission::ManageUsers)?;
        self.amend_account(target, Amendment::Role(role)).await
    }

    pub async fn change_status(
        self,
        actor: &User,
        target: UserId,
        change: StatusChange,
    ) -> Result<User, AdminError> {
        actor.authorize(Permission::ManageUsers)?;
        let status = match change {
            StatusChange::Enable => AccountStatus::Active,
            StatusChange::Disable if actor.id == target => {
                return Err(AdminError::CannotDisableSelf);
            }
            StatusChange::Disable => AccountStatus::Disabled {
                since: OffsetDateTime::now_utc(),
            },
        };
        self.amend_account(target, Amendment::Status(status)).await
    }

    /// Applies an amendment that may change who is an active admin, refusing
    /// any amendment that would leave the instance without one.
    async fn amend_account(self, target: UserId, amendment: Amendment) -> Result<User, AdminError> {
        let mut tx = self.app.db.begin().await?;
        tx.lock(Lock::AdminRoster).await?;

        let before = users::find(&mut *tx, target)
            .await?
            .ok_or(AdminError::UserNotFound)?;
        // Judge the effect through the domain's own notion of "active admin".
        let removes_an_admin =
            before.is_active_admin() && !amendment.applied_to(&before).is_active_admin();
        if removes_an_admin && users::count_active_admins(&mut *tx).await? <= 1 {
            return Err(AdminError::LastAdmin);
        }

        let updated = match amendment {
            Amendment::Role(role) => users::update_role(&mut *tx, target, role).await?,
            Amendment::Status(status) => users::update_status(&mut *tx, target, status).await?,
        }
        .ok_or(AdminError::UserNotFound)?;

        tx.commit().await?;
        tracing::info!(user = %updated.id, ?amendment, "account amended");
        Ok(updated)
    }

    /// All invites, newest first.
    pub async fn list_invites(self, actor: &User) -> Result<Vec<Invite>, AdminError> {
        actor.authorize(Permission::IssueInvites)?;
        Ok(invites::list(self.app.db.pool()).await?)
    }

    pub async fn issue_invite(
        self,
        actor: &User,
        lifetime: InviteLifetime,
    ) -> Result<Invite, AdminError> {
        actor.authorize(Permission::IssueInvites)?;
        let invite = Invite::issue(
            entropy::invite_code()?,
            actor.id,
            OffsetDateTime::now_utc(),
            lifetime,
        );
        invites::insert(self.app.db.pool(), &invite).await?;
        Ok(invite)
    }

    /// Withdraws an invite that has not been redeemed yet.
    pub async fn revoke_invite(self, actor: &User, code: &InviteCode) -> Result<(), AdminError> {
        actor.authorize(Permission::IssueInvites)?;
        if invites::delete_unredeemed(self.app.db.pool(), code).await? {
            Ok(())
        } else {
            Err(AdminError::InviteNotFound)
        }
    }
}
