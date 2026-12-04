//! Loving recordings and works.

use semitone_db::{loves, stats::Limit};
use semitone_domain::{
    account::User,
    love::{LoveTarget, Loved},
};
use thiserror::Error;
use time::OffsetDateTime;

use crate::{InternalError, LoveService, error::internal_error_conversions};

#[derive(Debug, Error)]
pub enum LoveError {
    #[error("there is no such entry to love")]
    Unknown,
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(LoveError);

/// How many loves a profile lists.
const LOVED: Limit = Limit::new(20);

impl LoveService<'_> {
    /// Loves `target`; loving it again changes nothing.
    pub async fn love(self, user: &User, target: LoveTarget) -> Result<(), LoveError> {
        if loves::love(
            self.app.db.pool(),
            user.id,
            target,
            OffsetDateTime::now_utc(),
        )
        .await?
        {
            Ok(())
        } else {
            Err(LoveError::Unknown)
        }
    }

    pub async fn unlove(self, user: &User, target: LoveTarget) -> Result<(), InternalError> {
        Ok(loves::unlove(self.app.db.pool(), user.id, target).await?)
    }

    pub async fn is_loved(self, user: &User, target: LoveTarget) -> Result<bool, InternalError> {
        Ok(loves::is_loved(self.app.db.pool(), user.id, target).await?)
    }

    /// `user`'s loves, most recent first.
    pub async fn loved_by(self, user: &User) -> Result<Vec<Loved>, InternalError> {
        Ok(loves::loved_by(self.app.db.pool(), user.id, LOVED).await?)
    }

    /// Which of `recordings` `user` loves (for marking lists).
    pub async fn loved_among(
        self,
        user: &User,
        recordings: &[semitone_domain::RecordingId],
    ) -> Result<std::collections::HashSet<semitone_domain::RecordingId>, InternalError> {
        Ok(loves::loved_among(self.app.db.pool(), user.id, recordings).await?)
    }
}
