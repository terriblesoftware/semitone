//! Catalog curation against a real database: wiki-style edits with
//! compare-and-set semantics, revert, locks, quotas, the work tree, merges
//! and proposals.

use semitone_app::{App, EditError, Registration, Settings, StatusChange};
use semitone_db::{Database, catalog};
use semitone_domain::{
    PersonId, RecordingId, WorkId,
    account::{Role, User, Username},
    browse::{Lookup, SearchQuery},
    catalog::{
        ExternalId, Headline, PerformanceRole, PersonName, Placement, Position, Provider, Title,
        WorkRole,
    },
    credentials::NewPassword,
    edit::{CatalogEdit, EditAuthor, EntityRef, MergeTarget},
    registration::RegistrationPolicy,
};
use sqlx::PgPool;

struct Harness {
    app: App,
    pool: PgPool,
    admin: User,
    user: User,
}

impl Harness {
    async fn new(pool: PgPool) -> Self {
        let app = App::new(
            Database::from_pool(pool.clone()),
            Settings {
                registration: RegistrationPolicy::Open,
                sealing_key: None,
                spotify: None,
                musicbrainz: None,
                lastfm: None,
            },
        )
        .unwrap();
        let admin = register(&app, "admin").await;
        let user = register(&app, "listener").await;
        Self {
            app,
            pool,
            admin,
            user,
        }
    }

    async fn work(&self, title: &str) -> WorkId {
        catalog::insert_work(&self.pool, &t(title), None, Headline::Performer)
            .await
            .unwrap()
    }

    async fn person(&self, name: &str) -> PersonId {
        catalog::find_or_create_person(
            &self.pool,
            Provider::Spotify,
            &ExternalId::parse(&name.replace(' ', "-")).unwrap(),
            &PersonName::parse(name).unwrap(),
        )
        .await
        .unwrap()
    }

    async fn recording(&self, work: WorkId, title: &str) -> RecordingId {
        catalog::insert_recording(&self.pool, work, &t(title), None)
            .await
            .unwrap()
    }

    async fn edit(
        &self,
        actor: &User,
        edit: CatalogEdit,
    ) -> Result<semitone_domain::EditId, EditError> {
        self.app.catalog().edit(actor, edit, None).await
    }

    async fn work_details(&self, id: WorkId) -> semitone_domain::browse::WorkDetails {
        match self.app.catalog().work(id).await.unwrap() {
            Lookup::Found(work) => work,
            other => panic!("expected work {id}, got {other:?}"),
        }
    }
}

async fn register(app: &App, name: &str) -> User {
    app.accounts()
        .register(Registration {
            username: Username::parse(name).unwrap(),
            email: None,
            credential: semitone_domain::credentials::Credential::Password(
                NewPassword::new("correct horse battery".into()).unwrap(),
            ),
            invite: None,
        })
        .await
        .unwrap()
}

fn t(s: &str) -> Title {
    Title::parse(s).unwrap()
}

fn placement(parent: WorkId, position: u16) -> Placement {
    Placement {
        parent,
        position: Position::new(position).unwrap(),
    }
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn anyone_can_edit_and_every_edit_is_history(pool: PgPool) {
    let h = Harness::new(pool).await;
    let work = h.work("Goldberg Variations").await;

    let id = h
        .edit(
            &h.user,
            CatalogEdit::RenameWork {
                work,
                from: t("Goldberg Variations"),
                to: t("Goldberg Variations, BWV 988"),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        h.work_details(work).await.title,
        "Goldberg Variations, BWV 988"
    );

    let history = h
        .app
        .catalog()
        .history(EntityRef::Work(work))
        .await
        .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, id);
    assert!(
        matches!(&history[0].author, EditAuthor::User { username, .. } if username.as_str() == "listener")
    );
    assert!(history[0].revertible);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn stale_edits_conflict_instead_of_overwriting(pool: PgPool) {
    let h = Harness::new(pool).await;
    let work = h.work("Aria").await;
    h.edit(
        &h.user,
        CatalogEdit::RenameWork {
            work,
            from: t("Aria"),
            to: t("Aria (da capo)"),
        },
    )
    .await
    .unwrap();

    // A second editor still looking at the old title.
    let stale = h
        .edit(
            &h.admin,
            CatalogEdit::RenameWork {
                work,
                from: t("Aria"),
                to: t("Air"),
            },
        )
        .await;
    assert!(matches!(stale, Err(EditError::Conflict)), "{stale:?}");
    assert_eq!(h.work_details(work).await.title, "Aria (da capo)");
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn reverts_undo_edits_but_never_clobber_later_ones(pool: PgPool) {
    let h = Harness::new(pool).await;
    let work = h.work("Sonata").await;
    let first = h
        .edit(
            &h.user,
            CatalogEdit::RenameWork {
                work,
                from: t("Sonata"),
                to: t("Sonata No. 1"),
            },
        )
        .await
        .unwrap();

    let revert = h.app.catalog().revert(&h.admin, first, None).await.unwrap();
    assert_eq!(h.work_details(work).await.title, "Sonata");
    assert!(matches!(
        h.app.catalog().revert(&h.admin, first, None).await,
        Err(EditError::AlreadyReverted)
    ));

    // Reverting the revert redoes it; then a later edit blocks reverting it.
    h.app
        .catalog()
        .revert(&h.admin, revert, None)
        .await
        .unwrap();
    h.edit(
        &h.user,
        CatalogEdit::RenameWork {
            work,
            from: t("Sonata No. 1"),
            to: t("Sonata No. 2"),
        },
    )
    .await
    .unwrap();
    let history = h
        .app
        .catalog()
        .history(EntityRef::Work(work))
        .await
        .unwrap();
    let redo = history
        .iter()
        .find(|e| e.reverts == Some(revert))
        .unwrap()
        .id;
    assert!(matches!(
        h.app.catalog().revert(&h.admin, redo, None).await,
        Err(EditError::Conflict)
    ));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn movements_form_a_tree_without_cycles(pool: PgPool) {
    let h = Harness::new(pool).await;
    let symphony = h.work("Symphony No. 5").await;
    let first = h.work("I. Allegro con brio").await;
    let second = h.work("II. Andante con moto").await;

    for (movement, position) in [(first, 1), (second, 2)] {
        h.edit(
            &h.user,
            CatalogEdit::SetPlacement {
                work: movement,
                from: None,
                to: Some(placement(symphony, position)),
            },
        )
        .await
        .unwrap();
    }
    let details = h.work_details(symphony).await;
    let movements: Vec<_> = details
        .movements
        .iter()
        .map(|m| (m.title.as_str(), m.position.map(Position::get)))
        .collect();
    assert_eq!(
        movements,
        [
            ("I. Allegro con brio", Some(1)),
            ("II. Andante con moto", Some(2))
        ]
    );
    assert_eq!(
        h.work_details(second).await.ancestors,
        [semitone_domain::browse::WorkRef {
            id: symphony,
            title: "Symphony No. 5".to_owned()
        }]
    );

    // The symphony cannot become a movement of its own movement.
    let cycle = h
        .edit(
            &h.user,
            CatalogEdit::SetPlacement {
                work: symphony,
                from: None,
                to: Some(placement(first, 1)),
            },
        )
        .await;
    assert!(matches!(cycle, Err(EditError::Cycle)), "{cycle:?}");
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn composers_of_a_work_headline_its_movements(pool: PgPool) {
    let h = Harness::new(pool).await;
    let symphony = h.work("Symphony No. 5").await;
    let movement = h.work("I. Allegro con brio").await;
    h.edit(
        &h.user,
        CatalogEdit::SetPlacement {
            work: movement,
            from: None,
            to: Some(placement(symphony, 1)),
        },
    )
    .await
    .unwrap();
    let beethoven = h.person("Ludwig van Beethoven").await;
    let karajan = h.person("Herbert von Karajan").await;
    let recording = h.recording(movement, "I. Allegro con brio").await;

    for edit in [
        CatalogEdit::SetWorkCredit {
            work: symphony,
            person: beethoven,
            role: WorkRole::Composer,
            present: true,
        },
        CatalogEdit::SetRecordingCredit {
            recording,
            person: karajan,
            role: PerformanceRole::Conductor,
            present: true,
        },
        CatalogEdit::SetHeadline {
            work: symphony,
            from: Headline::Performer,
            to: Headline::Composer,
        },
    ] {
        h.edit(&h.user, edit).await.unwrap();
    }

    // The movement inherits its composer from the whole work…
    let details = h.work_details(movement).await;
    assert_eq!(
        details
            .credits
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["Ludwig van Beethoven"]
    );
    // …and the whole work lists the movement's recordings.
    let whole = h.work_details(symphony).await;
    assert_eq!(whole.recordings.len(), 1);
    assert_eq!(whole.recordings[0].artists, ["Ludwig van Beethoven"]);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn locked_entries_need_an_editor(pool: PgPool) {
    let h = Harness::new(pool).await;
    let work = h.work("Requiem").await;
    let lock = CatalogEdit::SetLocked {
        entity: EntityRef::Work(work),
        locked: true,
    };
    assert!(matches!(
        h.edit(&h.user, lock.clone()).await,
        Err(EditError::Forbidden(_))
    ));
    h.edit(&h.admin, lock).await.unwrap();

    let rename = CatalogEdit::RenameWork {
        work,
        from: t("Requiem"),
        to: t("Requiem in D minor"),
    };
    assert!(matches!(
        h.edit(&h.user, rename.clone()).await,
        Err(EditError::Forbidden(_))
    ));
    h.edit(&h.admin, rename).await.unwrap();
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn new_accounts_have_an_edit_quota(pool: PgPool) {
    let h = Harness::new(pool).await;
    let work = h.work("v0").await;
    for i in 0..30 {
        h.edit(
            &h.user,
            CatalogEdit::RenameWork {
                work,
                from: t(&format!("v{i}")),
                to: t(&format!("v{}", i + 1)),
            },
        )
        .await
        .unwrap();
    }
    let over = h
        .edit(
            &h.user,
            CatalogEdit::RenameWork {
                work,
                from: t("v30"),
                to: t("v31"),
            },
        )
        .await;
    assert!(matches!(over, Err(EditError::QuotaExceeded)), "{over:?}");
    // Editors are trusted.
    h.app
        .admin()
        .change_role(&h.admin, h.user.id, Role::Editor)
        .await
        .unwrap();
    let editor = h.app.accounts().user(h.user.id).await.unwrap().unwrap();
    h.edit(
        &editor,
        CatalogEdit::RenameWork {
            work,
            from: t("v30"),
            to: t("v31"),
        },
    )
    .await
    .unwrap();
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn merges_move_everything_and_leave_redirects(pool: PgPool) {
    let h = Harness::new(pool).await;
    let keep = h.work("Für Elise").await;
    let duplicate = h.work("Fur Elise").await;
    let recording = h.recording(duplicate, "Für Elise, WoO 59").await;
    let beethoven = h.person("Ludwig van Beethoven").await;
    h.edit(
        &h.user,
        CatalogEdit::SetWorkCredit {
            work: duplicate,
            person: beethoven,
            role: WorkRole::Composer,
            present: true,
        },
    )
    .await
    .unwrap();

    let merge = CatalogEdit::Merge(MergeTarget::Works {
        from: duplicate,
        into: keep,
    });
    assert!(
        matches!(
            h.edit(&h.user, merge.clone()).await,
            Err(EditError::Forbidden(_))
        ),
        "users cannot merge"
    );
    h.edit(&h.admin, merge).await.unwrap();

    assert_eq!(
        h.app.catalog().work(duplicate).await.unwrap(),
        Lookup::MergedInto(keep)
    );
    let kept = h.work_details(keep).await;
    assert_eq!(
        kept.recordings.iter().map(|r| r.id).collect::<Vec<_>>(),
        [recording]
    );
    assert_eq!(kept.credits.len(), 1, "credits moved");
    // Editing the merged entry is refused with a pointer to the survivor.
    let stale = h
        .edit(
            &h.user,
            CatalogEdit::RenameWork {
                work: duplicate,
                from: t("Fur Elise"),
                to: t("x"),
            },
        )
        .await;
    assert!(
        matches!(stale, Err(EditError::Merged(EntityRef::Work(w))) if w == duplicate),
        "{stale:?}"
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn users_propose_merges_and_editors_decide(pool: PgPool) {
    let h = Harness::new(pool).await;
    let a = h.person("Glenn Gould").await;
    let b = h.person("G. Gould").await;
    let target = MergeTarget::Persons { from: b, into: a };

    let proposal = h
        .app
        .catalog()
        .propose_merge(&h.user, target, None)
        .await
        .unwrap();
    assert!(
        h.app
            .catalog()
            .propose_merge(&h.user, target, None)
            .await
            .is_err(),
        "no duplicates"
    );
    assert_eq!(h.app.catalog().open_proposals().await.unwrap().len(), 1);

    assert!(matches!(
        h.app
            .catalog()
            .resolve_proposal(&h.user, proposal, true)
            .await,
        Err(EditError::Forbidden(_))
    ));
    let merged = h
        .app
        .catalog()
        .resolve_proposal(&h.admin, proposal, true)
        .await
        .unwrap();
    assert!(merged.is_some());
    assert_eq!(
        h.app.catalog().person(b).await.unwrap(),
        Lookup::MergedInto(a)
    );
    assert_eq!(h.app.catalog().open_proposals().await.unwrap(), []);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn search_finds_by_substring_and_fuzzily(pool: PgPool) {
    let h = Harness::new(pool).await;
    h.work("Goldberg Variations").await;
    h.person("Johann Sebastian Bach").await;
    let catalog = h.app.catalog();

    let results = catalog
        .search(&SearchQuery::parse("goldberg").unwrap())
        .await
        .unwrap();
    assert_eq!(results.works.len(), 1);
    let fuzzy = catalog
        .search(&SearchQuery::parse("Sebastien Bach").unwrap())
        .await
        .unwrap();
    assert_eq!(fuzzy.persons.len(), 1, "typo-tolerant");
    assert!(
        catalog
            .search(&SearchQuery::parse("zzzz").unwrap())
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn disabled_editors_cannot_edit(pool: PgPool) {
    let h = Harness::new(pool).await;
    let work = h.work("Mass").await;
    h.app
        .admin()
        .change_status(&h.admin, h.user.id, StatusChange::Disable)
        .await
        .unwrap();
    let disabled = h.app.accounts().user(h.user.id).await.unwrap().unwrap();
    let result = h
        .edit(
            &disabled,
            CatalogEdit::RenameWork {
                work,
                from: t("Mass"),
                to: t("Missa"),
            },
        )
        .await;
    assert!(matches!(result, Err(EditError::Forbidden(_))));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn loves_are_idempotent_and_follow_merges(pool: PgPool) {
    use semitone_app::LoveError;
    use semitone_domain::love::LoveTarget;

    let h = Harness::new(pool).await;
    let keep = h.work("Für Elise").await;
    let duplicate = h.work("Fur Elise").await;
    let kept_recording = h.recording(keep, "Für Elise (Brendel)").await;
    let dup_recording = h.recording(duplicate, "Fur Elise (Brendel)").await;
    let loves = h.app.loves();

    for target in [
        LoveTarget::Work(duplicate),
        LoveTarget::Recording(dup_recording),
    ] {
        loves.love(&h.user, target).await.unwrap();
        loves.love(&h.user, target).await.unwrap();
        assert!(loves.is_loved(&h.user, target).await.unwrap());
        assert!(
            !loves.is_loved(&h.admin, target).await.unwrap(),
            "loves are personal"
        );
    }
    // Loved both copies of the recording: after the merge there is one love.
    loves
        .love(&h.user, LoveTarget::Recording(kept_recording))
        .await
        .unwrap();
    assert!(matches!(
        loves
            .love(&h.user, LoveTarget::Work(WorkId::from_raw(999_999)))
            .await,
        Err(LoveError::Unknown)
    ));

    h.edit(
        &h.admin,
        CatalogEdit::Merge(MergeTarget::Works {
            from: duplicate,
            into: keep,
        }),
    )
    .await
    .unwrap();
    h.edit(
        &h.admin,
        CatalogEdit::Merge(MergeTarget::Recordings {
            from: dup_recording,
            into: kept_recording,
        }),
    )
    .await
    .unwrap();

    let loved: Vec<_> = loves
        .loved_by(&h.user)
        .await
        .unwrap()
        .into_iter()
        .map(|l| l.target)
        .collect();
    assert_eq!(loved.len(), 2, "{loved:?}");
    assert!(loved.contains(&LoveTarget::Work(keep)));
    assert!(loved.contains(&LoveTarget::Recording(kept_recording)));
    // Merged entries can no longer be loved.
    assert!(matches!(
        loves.love(&h.user, LoveTarget::Work(duplicate)).await,
        Err(LoveError::Unknown)
    ));

    loves.unlove(&h.user, LoveTarget::Work(keep)).await.unwrap();
    assert!(
        !loves
            .is_loved(&h.user, LoveTarget::Work(keep))
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn tags_are_decided_by_votes_and_follow_merges(pool: PgPool) {
    use semitone_app::{StatusChange, TagError};
    use semitone_domain::tag::{TagKind, Tagged, Vote};

    let h = Harness::new(pool).await;
    let third = register(&h.app, "third").await;
    let keep = h.work("Piano Sonata No. 14").await;
    let duplicate = h.work("Moonlight Sonata").await;
    let tags = h.app.tags();
    let names = |list: Vec<semitone_domain::tag::AppliedTag>| {
        list.into_iter()
            .map(|t| (t.name.to_string(), t.score))
            .collect::<Vec<_>>()
    };

    tags.vote(
        &h.user,
        Tagged::Work(keep),
        " Sonata ",
        TagKind::Form,
        Vote::Up,
    )
    .await
    .unwrap();
    tags.vote(
        &h.admin,
        Tagged::Work(keep),
        "sonata",
        TagKind::Other,
        Vote::Up,
    )
    .await
    .unwrap();
    tags.vote(
        &h.user,
        Tagged::Work(keep),
        "Romantic",
        TagKind::Era,
        Vote::Up,
    )
    .await
    .unwrap();
    tags.vote(
        &h.admin,
        Tagged::Work(keep),
        "romantic",
        TagKind::Era,
        Vote::Down,
    )
    .await
    .unwrap();
    let applied = tags.on(Tagged::Work(keep), None).await.unwrap();
    assert_eq!(
        names(applied.clone()),
        [("sonata".to_owned(), 2)],
        "a disputed tag does not apply"
    );
    assert_eq!(
        applied[0].kind,
        TagKind::Form,
        "the first vote decided the kind"
    );
    // Voters still see the tags they voted on, with their vote.
    let mine = tags.on(Tagged::Work(keep), Some(&h.admin)).await.unwrap();
    assert_eq!(
        mine.iter()
            .find(|t| t.name.as_str() == "romantic")
            .unwrap()
            .mine,
        Some(Vote::Down)
    );

    // Changing one's vote replaces it; withdrawing removes it.
    tags.vote(
        &h.admin,
        Tagged::Work(keep),
        "romantic",
        TagKind::Era,
        Vote::Up,
    )
    .await
    .unwrap();
    assert_eq!(
        names(tags.on(Tagged::Work(keep), None).await.unwrap()),
        [("romantic".to_owned(), 2), ("sonata".to_owned(), 2)]
    );
    tags.withdraw(&h.admin, Tagged::Work(keep), "Romantic")
        .await
        .unwrap();
    assert_eq!(
        names(tags.on(Tagged::Work(keep), None).await.unwrap()),
        [("sonata".to_owned(), 2), ("romantic".to_owned(), 1)]
    );

    // Disabled accounts' votes stop counting.
    tags.vote(&third, Tagged::Work(keep), "spam", TagKind::Other, Vote::Up)
        .await
        .unwrap();
    h.app
        .admin()
        .change_status(&h.admin, third.id, StatusChange::Disable)
        .await
        .unwrap();
    assert!(
        tags.on(Tagged::Work(keep), None)
            .await
            .unwrap()
            .iter()
            .all(|t| t.name.as_str() != "spam")
    );

    assert!(matches!(
        tags.vote(&h.user, Tagged::Work(keep), "<b>", TagKind::Other, Vote::Up)
            .await,
        Err(TagError::InvalidName(_))
    ));
    assert!(matches!(
        tags.vote(
            &h.user,
            Tagged::Work(WorkId::from_raw(999_999)),
            "sonata",
            TagKind::Form,
            Vote::Up
        )
        .await,
        Err(TagError::Unknown)
    ));

    // Merging moves votes; where someone voted on both, the survivor's stands.
    tags.vote(
        &h.user,
        Tagged::Work(duplicate),
        "sonata",
        TagKind::Form,
        Vote::Down,
    )
    .await
    .unwrap();
    tags.vote(
        &h.user,
        Tagged::Work(duplicate),
        "piano",
        TagKind::Instrument,
        Vote::Up,
    )
    .await
    .unwrap();
    h.edit(
        &h.admin,
        CatalogEdit::Merge(MergeTarget::Works {
            from: duplicate,
            into: keep,
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        names(tags.on(Tagged::Work(keep), None).await.unwrap()),
        [
            ("sonata".to_owned(), 2),
            ("piano".to_owned(), 1),
            ("romantic".to_owned(), 1)
        ]
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn movements_are_created_in_place_respecting_locks(pool: PgPool) {
    let h = Harness::new(pool).await;
    let sonata = h.work("Piano Sonata No. 14").await;
    let catalog = h.app.catalog();
    let first = catalog
        .create_work(
            &h.user,
            t("I. Adagio sostenuto"),
            Headline::Composer,
            Some(placement(sonata, 1)),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        h.work_details(sonata)
            .await
            .movements
            .iter()
            .map(|m| m.id)
            .collect::<Vec<_>>(),
        [first]
    );
    // Creation and placement are both in history.
    assert_eq!(
        catalog
            .history(semitone_domain::edit::EntityRef::Work(first))
            .await
            .unwrap()
            .len(),
        2
    );

    h.edit(
        &h.admin,
        CatalogEdit::SetLocked {
            entity: semitone_domain::edit::EntityRef::Work(sonata),
            locked: true,
        },
    )
    .await
    .unwrap();
    let refused = catalog
        .create_work(
            &h.user,
            t("II. Allegretto"),
            Headline::Composer,
            Some(placement(sonata, 2)),
            None,
        )
        .await;
    assert!(
        matches!(refused, Err(EditError::Forbidden(_))),
        "{refused:?}"
    );
    // Nothing half-created was left behind.
    let found = catalog
        .search(&semitone_domain::browse::SearchQuery::parse("Allegretto").unwrap())
        .await
        .unwrap();
    assert_eq!(found.works, Vec::new());
    catalog
        .create_work(
            &h.admin,
            t("II. Allegretto"),
            Headline::Composer,
            Some(placement(sonata, 2)),
            None,
        )
        .await
        .unwrap();
    assert_eq!(h.work_details(sonata).await.movements.len(), 2);
}
