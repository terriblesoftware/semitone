//! Catalog enrichment from MusicBrainz.
//!
//! A newly seen track with an ISRC is looked up: ISRC → MusicBrainz
//! recording → the work it performs → that work's composers and, for a
//! movement, its whole work. The findings are applied as ordinary,
//! attributed catalog edits (author: MusicBrainz), so they show up in the
//! history, can be reverted like anyone's, and never touch locked entries.
//!
//! Every step is idempotent: re-running enrichment on an enriched track
//! changes nothing.

use semitone_db::{
    browse::{self, ProposeError},
    catalog::{self, CreditedPerson, EnrichmentLookup},
};
use semitone_domain::{
    PersonId, RecordingId, SourceTrackId, WorkId,
    catalog::{Headline, Mbid, PerformanceRole, Placement, Position, Title, WorkRole},
    edit::{CatalogEdit, EntityRef, MergeTarget},
};
use semitone_musicbrainz::{
    MbArtist, MbRecording, MbWork, MbWorkRef, MusicBrainz, MusicBrainzError,
};

use crate::{App, EditError, InternalError, catalog::Editor};

impl From<MusicBrainzError> for InternalError {
    fn from(err: MusicBrainzError) -> Self {
        if err.is_transient() {
            Self::Retryable(err.to_string())
        } else {
            Self::Startup(err.to_string())
        }
    }
}

impl App {
    pub(crate) async fn enrich_source_track(
        &self,
        track: SourceTrackId,
    ) -> Result<(), InternalError> {
        let Some(musicbrainz) = &self.musicbrainz else {
            return Ok(());
        };
        let Some(subject) = catalog::enrichment_subject(self.db.pool(), track).await? else {
            return Ok(());
        };
        if subject.recording_mbid.is_some() {
            return Ok(());
        }
        let enrichment = Enrichment {
            app: self,
            musicbrainz,
        };
        let mbid = match &subject.lookup {
            EnrichmentLookup::Recording(mbid) => Some(*mbid),
            EnrichmentLookup::Isrc(isrc) => {
                musicbrainz.recordings_by_isrc(isrc).await?.first().copied()
            }
        };
        let found = match mbid {
            Some(mbid) => musicbrainz.recording(mbid).await?,
            None => None,
        };
        match found {
            Some(found) if !found.works.is_empty() => {
                enrichment
                    .recording(subject.recording, subject.work, &found)
                    .await
            }
            Some(found) => {
                enrichment
                    .recording(subject.recording, subject.work, &found)
                    .await?;
                enrichment
                    .find_composer(subject.recording, subject.work)
                    .await
            }
            None => {
                enrichment
                    .find_composer(subject.recording, subject.work)
                    .await
            }
        }
    }
}

struct Enrichment<'a> {
    app: &'a App,
    musicbrainz: &'a MusicBrainz,
}

impl Enrichment<'_> {
    /// Applies one edit as MusicBrainz. Edits that no longer apply (the state
    /// moved on, or an editor locked the entry) are skipped: people win.
    async fn edit(&self, edit: CatalogEdit) -> Result<bool, InternalError> {
        match self
            .app
            .catalog()
            .commit(Editor::MusicBrainz, &edit, None, None)
            .await
        {
            Ok(_) => Ok(true),
            Err(EditError::Internal(err)) => Err(err),
            Err(skipped) => {
                tracing::debug!(%edit, reason = %skipped, "skipped a MusicBrainz edit");
                Ok(false)
            }
        }
    }

    async fn recording(
        &self,
        recording: RecordingId,
        work: WorkId,
        found: &MbRecording,
    ) -> Result<(), InternalError> {
        let db = self.app.db.pool();
        // Another local recording is this one. Merging is for people to
        // decide, so propose it to editors (once) and stop here.
        if let Some(existing) = catalog::find_recording_by_mbid(db, found.id).await? {
            if existing != recording {
                let target = MergeTarget::Recordings {
                    from: recording,
                    into: existing,
                };
                let reason = format!("Both are MusicBrainz recording {}", found.id);
                let mut conn = self.app.db.connection().await?;
                match browse::propose_merge(&mut conn, target, None, Some(&reason)).await {
                    Ok(_) | Err(ProposeError::AlreadyProposed) => {}
                    Err(ProposeError::Db(err)) => return Err(err.into()),
                }
            }
            return Ok(());
        }
        if !self
            .edit(link(EntityRef::Recording(recording), found.id))
            .await?
        {
            return Ok(());
        }

        let Some(work_ref) = found.works.first() else {
            return Ok(());
        };
        let Some(mb_work) = self.musicbrainz.work(work_ref.id).await? else {
            return Ok(());
        };
        let work = self.work_for(recording, work, &mb_work).await?;
        let whole_work = match &mb_work.part_of {
            Some((parent, position)) => self.place_under(work, parent, *position).await?,
            None => work,
        };
        self.credit(recording, whole_work, &mb_work, &found.performers)
            .await
    }

    /// Finds the composer of a whole work MusicBrainz could not reach from
    /// the recording (its ISRC is unknown there, or it names no work). Each
    /// artist the provider listed is tried as the composer, in order: the
    /// artist is looked up by name (MusicBrainz knows Рахманинов as "Sergei
    /// Rachmaninoff" only by alias), then that artist's works are searched
    /// for the local title. A work counts only if MusicBrainz credits that
    /// very artist as its composer and its title carries the same numbers
    /// (No. 1, Op. 28) as the local one. Performer credits are left alone:
    /// without a MusicBrainz recording there is no telling whether the
    /// composer also plays.
    async fn find_composer(
        &self,
        recording: RecordingId,
        work: WorkId,
    ) -> Result<(), InternalError> {
        /// Artists tried, in the provider's order (composers come first).
        const CANDIDATES: usize = 3;
        let db = self.app.db.pool();
        let Some(root) = catalog::root_work(db, work).await? else {
            return Ok(());
        };
        if root.has_composer || root.mbid.is_some() {
            return Ok(());
        }
        let credited = catalog::recording_credits(db, recording).await?;
        let candidates = credited
            .iter()
            .filter(|c| c.role == PerformanceRole::Primary)
            .take(CANDIDATES);
        for candidate in candidates {
            let artists = self.musicbrainz.search_artists(&candidate.name).await?;
            let Some((artist, _)) = artists
                .into_iter()
                .find(|(a, score)| *score >= 95 && same_person(a.name.as_str(), &candidate.name))
            else {
                continue;
            };
            for found in self
                .musicbrainz
                .search_works(artist.id, &root.title)
                .await?
            {
                let Some(mb_work) = self.musicbrainz.work(found).await? else {
                    continue;
                };
                if !mb_work.composers.iter().any(|c| c.id == artist.id) {
                    continue;
                }
                // A movement stands for its whole work.
                let (whole, whole_title) = match &mb_work.part_of {
                    Some((parent, _)) => (parent.id, parent.title.as_str()),
                    None => (mb_work.id, mb_work.title.as_str()),
                };
                if !same_numbers(&root.title, whole_title) {
                    continue;
                }
                return self
                    .credit_found_composer(&root, whole, candidate, &artist)
                    .await;
            }
        }
        Ok(())
    }

    async fn credit_found_composer(
        &self,
        root: &catalog::RootWork,
        whole: Mbid,
        person: &CreditedPerson,
        composer: &MbArtist,
    ) -> Result<(), InternalError> {
        let db = self.app.db.pool();
        // Link the work, unless another local work already is this one (a
        // duplicate for people to merge; crediting still helps meanwhile).
        if catalog::find_work_by_mbid(db, whole).await?.is_none() {
            self.edit(link(EntityRef::Work(root.id), whole)).await?;
        }
        if person.mbid.is_none()
            && catalog::find_person_by_mbid(db, composer.id)
                .await?
                .is_none()
        {
            self.edit(link(EntityRef::Person(person.id), composer.id))
                .await?;
        }
        if !catalog::has_work_credit(db, root.id, person.id, WorkRole::Composer).await? {
            self.edit(CatalogEdit::SetWorkCredit {
                work: root.id,
                person: person.id,
                role: WorkRole::Composer,
                present: true,
            })
            .await?;
        }
        if root.headline == Headline::Performer {
            self.edit(CatalogEdit::SetHeadline {
                work: root.id,
                from: Headline::Performer,
                to: Headline::Composer,
            })
            .await?;
        }
        Ok(())
    }

    /// The local work for `mb_work`, moving the recording there if needed.
    async fn work_for(
        &self,
        recording: RecordingId,
        current: WorkId,
        mb_work: &MbWork,
    ) -> Result<WorkId, InternalError> {
        let db = self.app.db.pool();
        if let Some(known) = catalog::find_work_by_mbid(db, mb_work.id).await? {
            if known != current {
                self.edit(CatalogEdit::MoveRecording {
                    recording,
                    from: current,
                    to: known,
                })
                .await?;
            }
            return Ok(known);
        }
        let state = catalog::work_state(db, current).await?;
        match state {
            // The work ingestion created for this track is the one MusicBrainz knows.
            Some(state) if state.mbid.is_none() => {
                self.edit(link(EntityRef::Work(current), mb_work.id))
                    .await?;
                Ok(current)
            }
            // The current work is already something else in MusicBrainz.
            _ => {
                let title = movement_title(
                    &mb_work.title,
                    mb_work.part_of.as_ref().map(|(p, _)| &p.title),
                );
                let created = self.create_work(&title, mb_work.id).await?;
                self.edit(CatalogEdit::MoveRecording {
                    recording,
                    from: current,
                    to: created,
                })
                .await?;
                Ok(created)
            }
        }
    }

    /// Makes `work` a movement of the local counterpart of `parent`.
    async fn place_under(
        &self,
        work: WorkId,
        parent: &MbWorkRef,
        position: Option<Position>,
    ) -> Result<WorkId, InternalError> {
        let db = self.app.db.pool();
        let Some(state) = catalog::work_state(db, work).await? else {
            return Ok(work);
        };
        let local_parent = match catalog::find_work_by_mbid(db, parent.id).await? {
            Some(known) => known,
            None => match state.placement {
                // Ingestion already grouped it under an unlinked whole work: link that.
                Some(current)
                    if catalog::work_state(db, current.parent)
                        .await?
                        .is_some_and(|p| p.mbid.is_none()) =>
                {
                    self.edit(link(EntityRef::Work(current.parent), parent.id))
                        .await?;
                    current.parent
                }
                _ => self.create_work(&parent.title, parent.id).await?,
            },
        };
        let position = position
            .or(state.placement.map(|p| p.position))
            .unwrap_or(Position::FIRST);
        let wanted = Placement {
            parent: local_parent,
            position,
        };
        if state.placement != Some(wanted) {
            self.edit(CatalogEdit::SetPlacement {
                work,
                from: state.placement,
                to: Some(wanted),
            })
            .await?;
        }
        Ok(local_parent)
    }

    /// Credits composers on the whole work. Spotify lists classical composers
    /// among a track's "artists"; when such a composer is not one of the
    /// recording's actual performers (per MusicBrainz), the stray performer
    /// credit is removed and the work is headlined by its composer.
    async fn credit(
        &self,
        recording: RecordingId,
        whole_work: WorkId,
        mb_work: &MbWork,
        performers: &[MbArtist],
    ) -> Result<(), InternalError> {
        let db = self.app.db.pool();
        let credited = catalog::recording_credits(db, recording).await?;
        let mut composer_listed_as_artist = false;

        for (composer, role) in mb_work
            .composers
            .iter()
            .map(|a| (a, WorkRole::Composer))
            .chain(mb_work.lyricists.iter().map(|a| (a, WorkRole::Lyricist)))
        {
            let person = self.person(composer, &credited).await?;
            if !catalog::has_work_credit(db, whole_work, person, role).await? {
                self.edit(CatalogEdit::SetWorkCredit {
                    work: whole_work,
                    person,
                    role,
                    present: true,
                })
                .await?;
            }
            let performed = performers.iter().any(|p| p.id == composer.id);
            let listed = credited
                .iter()
                .find(|c| c.id == person && c.role == PerformanceRole::Primary);
            if role == WorkRole::Composer && !performed && listed.is_some() {
                composer_listed_as_artist = true;
                self.edit(CatalogEdit::SetRecordingCredit {
                    recording,
                    person,
                    role: PerformanceRole::Primary,
                    present: false,
                })
                .await?;
            }
        }

        if composer_listed_as_artist
            && let Some(state) = catalog::work_state(db, whole_work).await?
            && state.headline == Headline::Performer
        {
            self.edit(CatalogEdit::SetHeadline {
                work: whole_work,
                from: Headline::Performer,
                to: Headline::Composer,
            })
            .await?;
        }
        Ok(())
    }

    /// The local person for a MusicBrainz artist: linked by MBID, or the
    /// identically named person already credited on the recording (then
    /// linked), or a new person.
    async fn person(
        &self,
        artist: &MbArtist,
        credited: &[CreditedPerson],
    ) -> Result<PersonId, InternalError> {
        let db = self.app.db.pool();
        if let Some(known) = catalog::find_person_by_mbid(db, artist.id).await? {
            return Ok(known);
        }
        if let Some(same) = credited
            .iter()
            .find(|c| c.mbid.is_none() && c.name == artist.name.as_str())
        {
            self.edit(link(EntityRef::Person(same.id), artist.id))
                .await?;
            return Ok(same.id);
        }
        Ok(catalog::insert_person(db, &artist.name, Some(artist.id)).await?)
    }

    async fn create_work(&self, title: &Title, mbid: Mbid) -> Result<WorkId, InternalError> {
        let work =
            catalog::insert_work(self.app.db.pool(), title, None, Headline::Performer).await?;
        self.edit(link(EntityRef::Work(work), mbid)).await?;
        Ok(work)
    }
}

/// Whether two spellings name the same person: the same words ignoring
/// case, or the same first and last names around middle names ("Sergei
/// Rachmaninoff" and "Sergei Vasilievich Rachmaninoff").
fn same_person(a: &str, b: &str) -> bool {
    let words = |s: &str| -> Vec<String> { s.split_whitespace().map(str::to_lowercase).collect() };
    let (a, b) = (words(a), words(b));
    a == b || (a.len() > 1 && b.len() > 1 && a.first() == b.first() && a.last() == b.last())
}

/// Whether a MusicBrainz title carries the local title's numbers (No. 1,
/// Op. 28 tell works of one name apart). MusicBrainz may add a catalogue
/// number the local title lacks ("Mouvement symphonique no. 3, H. 83"), but
/// a title without numbers must match one without numbers, or a bare
/// "Symphony" would match any symphony of its composer.
fn same_numbers(local: &str, found: &str) -> bool {
    let (local, found) = (numbers(local), numbers(found));
    local == found || (!local.is_empty() && local.is_subset(&found))
}

/// The numbers in a title, as a set.
fn numbers(title: &str) -> std::collections::BTreeSet<u32> {
    title
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse().ok())
        .collect()
}

#[cfg(test)]
mod matching_tests {
    use super::{numbers, same_numbers, same_person};

    #[test]
    fn people_match_on_first_and_last_name() {
        assert!(same_person(
            "Sergei Rachmaninoff",
            "Sergei Vasilievich Rachmaninoff"
        ));
        assert!(same_person("akio yashiro", "Akio Yashiro"));
        assert!(!same_person("Mao Fujita", "Masayoshi Fujita"));
        assert!(!same_person("Mao", "Mao Fujita"));
    }

    #[test]
    fn titles_are_told_apart_by_their_numbers() {
        assert!(same_numbers(
            "Symphonic Movement No. 3",
            "Mouvement symphonique no. 3, H. 83"
        ));
        assert!(!same_numbers("Symphony", "Symphony no. 5"));
        assert!(same_numbers("Orasion", "Oraison"));
        assert!(!same_numbers(
            "Piano Concerto No. 3, Op. 48",
            "Piano Concerto no. 1, op. 147"
        ));
        assert_eq!(
            numbers("Piano Sonata No.1 in D Minor, Op.28"),
            numbers("Piano Sonata no. 1 in D minor, op. 28")
        );
        assert_ne!(
            numbers("Piano Concerto No. 1, Op. 147"),
            numbers("Piano Concerto No. 3, Op. 48")
        );
        assert_eq!(numbers("Rugby, H.67"), numbers("Rugby, H. 67"));
    }
}

fn link(entity: EntityRef, mbid: Mbid) -> CatalogEdit {
    CatalogEdit::LinkMusicBrainz {
        entity,
        from: None,
        to: Some(mbid),
    }
}

/// MusicBrainz titles movements in full (`Goldberg-Variationen, BWV 988:
/// Aria`); locally, a movement's title is just its own part (`Aria`).
fn movement_title(title: &Title, parent: Option<&Title>) -> Title {
    parent
        .and_then(|parent| title.as_str().strip_prefix(parent.as_str()))
        .map(|rest| rest.trim_start_matches([':', ' ', ',']))
        .and_then(|rest| Title::parse(rest).ok())
        .unwrap_or_else(|| title.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movement_titles_drop_the_parent_prefix() {
        let t = |s: &str| Title::parse(s).unwrap();
        let parent = t("Goldberg-Variationen, BWV 988");
        assert_eq!(
            movement_title(&t("Goldberg-Variationen, BWV 988: Aria"), Some(&parent)),
            t("Aria")
        );
        assert_eq!(movement_title(&t("Aria"), Some(&parent)), t("Aria"));
        assert_eq!(movement_title(&t("Song"), None), t("Song"));
    }
}
