//! Tagging works, people and recordings by vote.

use semitone_db::tags;
use semitone_domain::{
    account::User,
    tag::{AppliedTag, InvalidTagName, TagKind, TagName, Tagged, Vote},
};
use thiserror::Error;
use time::OffsetDateTime;

use crate::{InternalError, TagService, error::internal_error_conversions};

#[derive(Debug, Error)]
pub enum TagError {
    #[error(transparent)]
    InvalidName(#[from] InvalidTagName),
    #[error("there is no such entry to tag")]
    Unknown,
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(TagError);

impl TagService<'_> {
    /// Votes for (or against) tag `name` on `target`. A new tag is created
    /// with `kind`; an existing one keeps the kind it has.
    pub async fn vote(
        self,
        user: &User,
        target: Tagged,
        name: &str,
        kind: TagKind,
        vote: Vote,
    ) -> Result<(), TagError> {
        let name = TagName::parse(name)?;
        let mut tx = self.app.db.begin().await?;
        let exists = tags::vote(
            &mut tx,
            user.id,
            target,
            &name,
            kind,
            vote,
            OffsetDateTime::now_utc(),
        )
        .await?;
        if !exists {
            return Err(TagError::Unknown);
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn withdraw(self, user: &User, target: Tagged, name: &str) -> Result<(), TagError> {
        let name = TagName::parse(name)?;
        Ok(tags::withdraw(self.app.db.pool(), user.id, target, &name).await?)
    }

    /// The tags on `target`, with `viewer`'s own votes.
    pub async fn on(
        self,
        target: Tagged,
        viewer: Option<&User>,
    ) -> Result<Vec<AppliedTag>, InternalError> {
        Ok(tags::on(self.app.db.pool(), target, viewer.map(|v| v.id)).await?)
    }
}
