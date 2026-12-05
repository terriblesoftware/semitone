//! Performances group a work's movement recordings, are wiki-edited, and
//! never contain a recording of another work.

use semitone_app::{App, EditError, Registration, Settings, Submission};
use semitone_db::Database;
use semitone_domain::{
    PerformanceId,
    account::{User, Username},
    browse::{Lookup, WorkDetails},
    catalog::{Headline, PersonName, Placement, Position, Title},
    credentials::NewPassword,
    edit::{CatalogEdit, EntityRef, MergeTarget},
    listening::ListeningTime,
    registration::RegistrationPolicy,
    stats::{Metric, Period},
};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};

async fn person(app: &App, name: &str) -> User {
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

fn play(slot: i64, artist: &str, title: &str, release: &str) -> Submission {
    Submission {
        started_at: OffsetDateTime::now_utc() - Duration::hours(slot),
        artist: PersonName::parse(artist).unwrap(),
        title: Title::parse(title).unwrap(),
        release: Some(Title::parse(release).unwrap()),
        duration: ListeningTime::from_secs(5 * 60),
        recording_mbid: None,
        isrc: None,
    }
}

async fn work(app: &App, id: semitone_domain::WorkId) -> WorkDetails {
    match app.catalog().work(id).await.unwrap() {
        Lookup::Found(work) => work,
        other => panic!("{other:?}"),
    }
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn albums_become_performances_that_editors_curate(pool: PgPool) {
    let app = App::new(
        Database::from_pool(pool),
        Settings {
            registration: RegistrationPolicy::Open,
            sealing_key: None,
            spotify: None,
            musicbrainz: None,
            lastfm: None,
        },
    )
    .unwrap();
    let editor = person(&app, "founder").await;
    let user = person(&app, "clara").await;
    let sonata = "Piano Sonata No. 14";
    app.submissions()
        .submit(
            &user,
            &[
                play(
                    1,
                    "Wilhelm Kempff",
                    &format!("{sonata}: I. Adagio sostenuto"),
                    "Kempff plays Beethoven",
                ),
                play(
                    2,
                    "Wilhelm Kempff",
                    &format!("{sonata}: II. Allegretto"),
                    "Kempff plays Beethoven",
                ),
                play(
                    3,
                    "Daniel Barenboim",
                    &format!("{sonata}: I. Adagio sostenuto"),
                    "Barenboim: Sonatas",
                ),
                play(4, "Glenn Gould", "Aria", "Goldberg Variations"),
            ],
        )
        .await
        .unwrap();

    // Each album's movements became one performance of the whole work.
    let charts = app
        .stats()
        .charts(
            Period::Week,
            Metric::Time,
            &semitone_domain::time_zone::TimeZoneName::utc(),
        )
        .await
        .unwrap();
    // Without a known composer, each performer's track became its own
    // whole work; an editor merges them, and performances come along.
    let mut copies = Vec::new();
    for entry in charts.top_works.iter().filter(|w| w.item.title == sonata) {
        copies.push((
            work(&app, entry.item.id).await.performances[0].movements,
            entry.item.id,
        ));
    }
    copies.sort();
    let [(1, barenboim_work), (2, whole)] = copies[..] else {
        panic!("{copies:?}")
    };
    app.catalog()
        .edit(
            &editor,
            CatalogEdit::Merge(MergeTarget::Works {
                from: barenboim_work,
                into: whole,
            }),
            None,
        )
        .await
        .unwrap();
    // The merge brought Barenboim's copy of the first movement along; the
    // editor merges the duplicate movements too.
    let movements = work(&app, whole).await.movements;
    let adagios: Vec<_> = movements
        .iter()
        .filter(|m| m.title == "Adagio sostenuto")
        .map(|m| m.id)
        .collect();
    let [kept, copy] = adagios[..] else {
        panic!("{movements:?}")
    };
    app.catalog()
        .edit(
            &editor,
            CatalogEdit::Merge(MergeTarget::Works {
                from: copy,
                into: kept,
            }),
            None,
        )
        .await
        .unwrap();
    let details = work(&app, whole).await;
    let mut performances: Vec<_> = details
        .performances
        .iter()
        .map(|p| (p.title.clone(), p.movements))
        .collect();
    performances.sort();
    assert_eq!(
        performances,
        [
            ("Daniel Barenboim · Barenboim: Sonatas".to_owned(), 1),
            ("Wilhelm Kempff · Kempff plays Beethoven".to_owned(), 2)
        ]
    );
    let kempff = details
        .performances
        .iter()
        .find(|p| p.movements == 2)
        .unwrap();
    assert_eq!(kempff.totals.time, ListeningTime::from_secs(10 * 60));
    let Lookup::Found(perf) = app.catalog().performance(kempff.id).await.unwrap() else {
        panic!()
    };
    assert_eq!(perf.movement_count, 2);
    let titles: Vec<_> = perf.recordings.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            format!("{sonata}: I. Adagio sostenuto"),
            format!("{sonata}: II. Allegretto")
        ],
        "movement order"
    );
    // A single-movement track is not grouped.
    let aria = charts
        .top_recordings
        .iter()
        .find(|r| r.item.title == "Aria")
        .unwrap()
        .item
        .id;
    let Lookup::Found(aria) = app.catalog().recording(aria).await.unwrap() else {
        panic!()
    };
    assert_eq!(aria.performance, None);

    // Regrouping is an ordinary, revertible edit.
    let barenboim = details
        .performances
        .iter()
        .find(|p| p.movements == 1)
        .unwrap()
        .id;
    let allegretto = perf.recordings[1].id;
    let regroup = CatalogEdit::SetPerformance {
        recording: allegretto,
        from: Some(kempff.id),
        to: Some(barenboim),
    };
    let edit = app.catalog().edit(&user, regroup, None).await.unwrap();
    let after: Vec<_> = work(&app, whole)
        .await
        .performances
        .iter()
        .map(|p| (p.id, p.movements))
        .collect();
    assert!(
        after.contains(&(barenboim, 2)) && after.contains(&(kempff.id, 1)),
        "{after:?}"
    );
    app.catalog().revert(&user, edit, None).await.unwrap();

    // A recording of another work can never join.
    let aria_into = CatalogEdit::SetPerformance {
        recording: aria.id,
        from: None,
        to: Some(kempff.id),
    };
    assert!(matches!(
        app.catalog().edit(&user, aria_into, None).await,
        Err(EditError::OutsidePerformance)
    ));
    // Nor can a grouped movement be moved under another work.
    let goldberg = charts
        .top_works
        .iter()
        .find(|w| w.item.title == "Aria")
        .unwrap()
        .item
        .id;
    let adagio = perf.recordings[0].work;
    let from = work(&app, adagio)
        .await
        .ancestors
        .last()
        .map(|parent| Placement {
            parent: parent.id,
            position: Position::FIRST,
        });
    let away = CatalogEdit::SetPlacement {
        work: adagio,
        from,
        to: Some(Placement {
            parent: goldberg,
            position: Position::FIRST,
        }),
    };
    let moved = app.catalog().edit(&editor, away, None).await;
    assert!(
        matches!(moved, Err(EditError::OutsidePerformance)),
        "{moved:?}"
    );

    // Locking a performance protects it like any entry.
    app.catalog()
        .edit(
            &editor,
            CatalogEdit::SetLocked {
                entity: EntityRef::Performance(kempff.id),
                locked: true,
            },
            None,
        )
        .await
        .unwrap();
    let rename = CatalogEdit::RenamePerformance {
        performance: kempff.id,
        from: Title::parse("Wilhelm Kempff · Kempff plays Beethoven").unwrap(),
        to: Title::parse("Kempff, 1951").unwrap(),
    };
    assert!(matches!(
        app.catalog().edit(&user, rename.clone(), None).await,
        Err(EditError::Forbidden(_))
    ));
    app.catalog().edit(&editor, rename, None).await.unwrap();

    // Merging works carries their performances to the survivor.
    let duplicate = app
        .catalog()
        .create_work(
            &user,
            Title::parse("Moonlight Sonata").unwrap(),
            Headline::Composer,
            None,
            None,
        )
        .await
        .unwrap();
    let created: PerformanceId = app
        .catalog()
        .create_performance(
            &user,
            duplicate,
            Title::parse("Schiff, 2005").unwrap(),
            None,
        )
        .await
        .unwrap();
    app.catalog()
        .edit(
            &editor,
            CatalogEdit::Merge(MergeTarget::Works {
                from: duplicate,
                into: whole,
            }),
            None,
        )
        .await
        .unwrap();
    let Lookup::Found(schiff) = app.catalog().performance(created).await.unwrap() else {
        panic!()
    };
    assert_eq!(schiff.work, whole);
    assert!(
        matches!(
            app.catalog()
                .create_performance(&user, adagio, Title::parse("Movement only").unwrap(), None)
                .await,
            Err(EditError::NotFound(_))
        ),
        "performances are of whole works"
    );
}
