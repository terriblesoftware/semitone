//! Browsing the catalog, and who listens to what, always at the viewer's
//! request.

use semitone_db::explore::{self, ListenedTo};
use semitone_domain::{
    account::User,
    explore::{BrowsePage, BrowseQuery, Listener},
};

use crate::{ExploreService, InternalError};

/// How many listeners an entry's page shows.
const LISTENERS: usize = 10;

impl ExploreService<'_> {
    pub async fn browse(
        self,
        viewer: Option<&User>,
        query: &BrowseQuery,
    ) -> Result<BrowsePage, InternalError> {
        let db = self.app.db.pool();
        let composer_name = async {
            match query.composer() {
                Some(person) => explore::person_name(db, person).await,
                None => Ok(None),
            }
        };
        let ((entries, more), facets, composer) = tokio::try_join!(
            explore::page(db, query, viewer.map(|v| v.id)),
            explore::facets(db, query.kind()),
            composer_name,
        )?;
        Ok(BrowsePage {
            entries,
            more,
            facets,
            composer,
        })
    }

    /// Who listens most to `target`, among the profiles `viewer` may see.
    pub async fn listeners(
        self,
        viewer: Option<&User>,
        target: ListenedTo,
    ) -> Result<Vec<Listener>, InternalError> {
        // Fetch extra, since some may not be visible to this viewer.
        let candidates = explore::listeners(self.app.db.pool(), target, 50).await?;
        Ok(candidates
            .into_iter()
            .filter(|l| l.user.profile_visible_to(viewer))
            .take(LISTENERS)
            .collect())
    }
}
