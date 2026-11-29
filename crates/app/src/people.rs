//! Other listeners: bookmarks (a private shortcut list) and compatibility
//! (computed when someone asks). Nothing here is ever pushed to anyone.

use semitone_db::{
    bookmarks::{self, BookmarkError},
    stats::{self, Limit},
};
use semitone_domain::{
    WorkId,
    account::User,
    compatibility::{Shared, Similarity, compare},
    stats::{ArtistEntry, Metric, Scope, TimeWindow, TitledEntry},
};
use thiserror::Error;
use time::OffsetDateTime;

use crate::{InternalError, PeopleService, error::internal_error_conversions};

#[derive(Debug, Error)]
pub enum PeopleError {
    /// The other profile does not exist for this viewer (kept
    /// indistinguishable from a missing account).
    #[error("no such profile")]
    NotVisible,
    #[error("that is your own profile")]
    OwnProfile,
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(PeopleError);

/// Two people's listening, side by side.
#[derive(Debug, Clone)]
pub struct Comparison {
    /// `None` until both have listened to something.
    pub similarity: Option<Similarity>,
    pub artists: Vec<Shared<ArtistEntry>>,
    pub works: Vec<Shared<TitledEntry<WorkId>>>,
}

/// How many entries of each person's history are compared: enough for
/// any real library's long tail.
const DEPTH: Limit = Limit::new(5000);
const SHARED: usize = 10;

impl PeopleService<'_> {
    fn check(viewer: &User, other: &User) -> Result<(), PeopleError> {
        if viewer.id == other.id {
            Err(PeopleError::OwnProfile)
        } else if other.profile_visible_to(Some(viewer)) {
            Ok(())
        } else {
            Err(PeopleError::NotVisible)
        }
    }

    pub async fn bookmark(self, viewer: &User, other: &User) -> Result<(), PeopleError> {
        Self::check(viewer, other)?;
        bookmarks::add(
            self.app.db.pool(),
            viewer.id,
            other.id,
            OffsetDateTime::now_utc(),
        )
        .await
        .map_err(|err| match err {
            BookmarkError::OwnProfile => PeopleError::OwnProfile,
            BookmarkError::Db(db) => db.into(),
        })
    }

    pub async fn remove_bookmark(self, viewer: &User, other: &User) -> Result<(), InternalError> {
        Ok(bookmarks::remove(self.app.db.pool(), viewer.id, other.id).await?)
    }

    pub async fn is_bookmarked(self, viewer: &User, other: &User) -> Result<bool, InternalError> {
        Ok(bookmarks::exists(self.app.db.pool(), viewer.id, other.id).await?)
    }

    /// The people `viewer` bookmarked whose profiles they can still see.
    pub async fn bookmarks(self, viewer: &User) -> Result<Vec<User>, InternalError> {
        let people = bookmarks::of(self.app.db.pool(), viewer.id).await?;
        Ok(people
            .into_iter()
            .filter(|p| p.profile_visible_to(Some(viewer)))
            .collect())
    }

    /// Compares `viewer`'s listening with `other`'s, over all time.
    pub async fn compare(self, viewer: &User, other: &User) -> Result<Comparison, PeopleError> {
        Self::check(viewer, other)?;
        let db = self.app.db.pool();
        let (mine, theirs) = (Scope::User(viewer.id), Scope::User(other.id));
        let all = TimeWindow::ALL;
        let (my_artists, their_artists, my_works, their_works) = tokio::try_join!(
            stats::top_artists(db, mine, all, Metric::Time, DEPTH),
            stats::top_artists(db, theirs, all, Metric::Time, DEPTH),
            stats::top_works(db, mine, all, Metric::Time, DEPTH),
            stats::top_works(db, theirs, all, Metric::Time, DEPTH),
        )?;
        let (similarity, artists) = compare(my_artists, their_artists, |a| a.id, SHARED);
        let (_, works) = compare(my_works, their_works, |w| w.id, SHARED);
        Ok(Comparison {
            similarity,
            artists,
            works,
        })
    }
}
