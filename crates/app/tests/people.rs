//! Bookmarks and comparisons respect visibility and are never pushed.

use semitone_app::{App, PeopleError, Registration, Settings, Submission};
use semitone_db::Database;
use semitone_domain::{
    account::{ProfileVisibility, User, Username},
    catalog::{PersonName, Title},
    credentials::NewPassword,
    listening::ListeningTime,
    registration::RegistrationPolicy,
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

async fn listen(app: &App, user: &User, plays: &[(&str, &str, u64)]) {
    let start = OffsetDateTime::now_utc() - Duration::days(2);
    let submissions: Vec<_> = (0..)
        .zip(plays)
        .map(|(i, &(artist, title, minutes))| Submission {
            started_at: start + Duration::hours(i),
            artist: PersonName::parse(artist).unwrap(),
            title: Title::parse(title).unwrap(),
            release: None,
            duration: ListeningTime::from_secs(minutes * 60),
            recording_mbid: None,
            isrc: None,
        })
        .collect();
    app.submissions().submit(user, &submissions).await.unwrap();
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn comparisons_and_bookmarks(pool: PgPool) {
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
    // The first account administers the instance (and sees everything).
    person(&app, "founder").await;
    let clara = person(&app, "clara").await;
    let robert = person(&app, "robert").await;
    listen(
        &app,
        &clara,
        &[
            ("Hilary Hahn", "Chaconne", 15),
            ("Glenn Gould", "Aria", 4),
            ("Nils Frahm", "Says", 8),
        ],
    )
    .await;
    listen(
        &app,
        &robert,
        &[("Hilary Hahn", "Chaconne", 15), ("Glenn Gould", "Aria", 4)],
    )
    .await;
    let people = app.people();

    let comparison = people.compare(&clara, &robert).await.unwrap();
    let similarity = comparison.similarity.unwrap().percent();
    assert!((80..100).contains(&similarity), "{similarity}");
    let shared: Vec<_> = comparison
        .artists
        .iter()
        .map(|s| s.item.name.as_str())
        .collect();
    assert_eq!(shared, ["Hilary Hahn", "Glenn Gould"]);
    assert_eq!(comparison.works.len(), 2);
    assert!(matches!(
        people.compare(&clara, &clara).await,
        Err(PeopleError::OwnProfile)
    ));

    people.bookmark(&clara, &robert).await.unwrap();
    people.bookmark(&clara, &robert).await.unwrap();
    assert!(people.is_bookmarked(&clara, &robert).await.unwrap());
    assert!(
        !people.is_bookmarked(&robert, &clara).await.unwrap(),
        "bookmarks are one-way and private"
    );
    assert!(matches!(
        people.bookmark(&clara, &clara).await,
        Err(PeopleError::OwnProfile)
    ));
    assert_eq!(people.bookmarks(&clara).await.unwrap().len(), 1);

    // Going private hides Robert from Clara's bookmarks and comparisons.
    app.accounts()
        .update_visibility(&robert, ProfileVisibility::Private)
        .await
        .unwrap();
    let robert = app
        .accounts()
        .user_by_username(&robert.username)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(people.bookmarks(&clara).await.unwrap(), Vec::new());
    assert!(matches!(
        people.compare(&clara, &robert).await,
        Err(PeopleError::NotVisible)
    ));
    assert!(matches!(
        people.bookmark(&clara, &robert).await,
        Err(PeopleError::NotVisible)
    ));
}
