//! Browsing the catalog on the viewer's terms, and who listens.

use semitone_app::{App, ListenedTo, Registration, Settings, Submission};
use semitone_db::Database;
use semitone_domain::{
    WorkId,
    account::{ProfileVisibility, User, Username},
    catalog::{PersonName, Title, WorkRole},
    credentials::NewPassword,
    edit::CatalogEdit,
    explore::{BrowseKind, BrowseQuery, BrowseSort, Heard},
    listening::ListeningTime,
    registration::RegistrationPolicy,
    stats::{Metric, Period},
    tag::{TagKind, TagName, Tagged, Vote},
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

/// Each listen gets its own hour (`slot` hours ago), so none overlap.
async fn listen(app: &App, user: &User, slot: i64, artist: &str, title: &str, minutes: u64) {
    let play = Submission {
        started_at: OffsetDateTime::now_utc() - Duration::hours(slot * 2),
        artist: PersonName::parse(artist).unwrap(),
        title: Title::parse(title).unwrap(),
        release: None,
        duration: ListeningTime::from_secs(minutes * 60),
        recording_mbid: None,
        isrc: None,
    };
    app.submissions().submit(user, &[play]).await.unwrap();
}

fn query(tags: &[&str], heard: Heard, sort: BrowseSort) -> BrowseQuery {
    let tags = tags.iter().map(|t| TagName::parse(t).unwrap());
    BrowseQuery::new(BrowseKind::Works, tags, None, heard, sort, 0, true)
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn browsing_and_listeners(pool: PgPool) {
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
    let admin = person(&app, "founder").await;
    let clara = person(&app, "clara").await;
    let robert = person(&app, "robert").await;
    let hermit = person(&app, "hermit").await;
    listen(&app, &admin, 1, "Beethoven", "Moonlight Sonata", 15).await;
    listen(&app, &admin, 2, "Schubert", "Winterreise", 70).await;
    listen(&app, &robert, 3, "Beethoven", "Moonlight Sonata", 10).await;
    listen(&app, &hermit, 4, "Beethoven", "Moonlight Sonata", 100).await;
    listen(&app, &clara, 5, "Beethoven", "Pathétique Sonata", 20).await;
    app.accounts()
        .update_visibility(&hermit, ProfileVisibility::Private)
        .await
        .unwrap();
    app.accounts()
        .update_visibility(&robert, ProfileVisibility::Members)
        .await
        .unwrap();

    let works = app
        .stats()
        .charts(
            Period::Week,
            Metric::Time,
            &semitone_domain::time_zone::TimeZoneName::utc(),
        )
        .await
        .unwrap()
        .top_works;
    let id = |title: &str| {
        works
            .iter()
            .find(|w| w.item.title == title)
            .unwrap()
            .item
            .id
    };
    let (moonlight, pathetique, winterreise) = (
        id("Moonlight Sonata"),
        id("Pathétique Sonata"),
        id("Winterreise"),
    );
    let tag = |work: WorkId, name: &'static str, kind: TagKind| {
        let app = app.clone();
        let clara = clara.clone();
        async move {
            app.tags()
                .vote(&clara, Tagged::Work(work), name, kind, Vote::Up)
                .await
                .unwrap();
        }
    };
    tag(moonlight, "sonata", TagKind::Form).await;
    tag(moonlight, "piano", TagKind::Instrument).await;
    tag(pathetique, "sonata", TagKind::Form).await;
    tag(winterreise, "lied", TagKind::Form).await;

    let explore = app.explore();
    let titles = |page: semitone_domain::explore::BrowsePage| {
        page.entries
            .into_iter()
            .map(|e| e.title)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        titles(
            explore
                .browse(
                    Some(&clara),
                    &query(&["sonata"], Heard::Any, BrowseSort::Title)
                )
                .await
                .unwrap()
        ),
        ["Moonlight Sonata", "Pathétique Sonata"]
    );
    assert_eq!(
        titles(
            explore
                .browse(
                    Some(&clara),
                    &query(&["sonata", "piano"], Heard::Any, BrowseSort::Title)
                )
                .await
                .unwrap()
        ),
        ["Moonlight Sonata"],
        "tags combine with AND"
    );
    assert_eq!(
        titles(
            explore
                .browse(
                    Some(&clara),
                    &query(&["sonata"], Heard::NotYet, BrowseSort::Title)
                )
                .await
                .unwrap()
        ),
        ["Moonlight Sonata"],
        "Clara has only heard the Pathétique"
    );
    // Everyone's listening leaves the private hermit's 100 minutes out.
    let by_everyone = explore
        .browse(Some(&clara), &query(&[], Heard::Any, BrowseSort::Everyone))
        .await
        .unwrap();
    assert_eq!(by_everyone.entries[0].title, "Winterreise");
    assert_eq!(
        by_everyone.entries[1].everyone,
        ListeningTime::from_secs(25 * 60)
    );
    let facets: Vec<_> = by_everyone
        .facets
        .iter()
        .map(|f| (f.name.as_str(), f.count))
        .collect();
    assert_eq!(facets[0], ("sonata", 2));

    // Composer filter: only works credited to that composer.
    let beethoven = app
        .stats()
        .charts(
            Period::Week,
            Metric::Time,
            &semitone_domain::time_zone::TimeZoneName::utc(),
        )
        .await
        .unwrap()
        .top_artists;
    let beethoven = beethoven
        .iter()
        .find(|a| a.item.name == "Beethoven")
        .unwrap()
        .item
        .id;
    app.catalog()
        .edit(
            &admin,
            CatalogEdit::SetWorkCredit {
                work: pathetique,
                person: beethoven,
                role: WorkRole::Composer,
                present: true,
            },
            None,
        )
        .await
        .unwrap();
    let composed = BrowseQuery::new(
        BrowseKind::Works,
        [],
        Some(beethoven),
        Heard::Any,
        BrowseSort::Title,
        0,
        true,
    );
    let page = explore.browse(Some(&clara), &composed).await.unwrap();
    assert_eq!(page.composer.as_deref(), Some("Beethoven"));
    assert_eq!(titles(page), ["Pathétique Sonata"]);

    // Who listens: private profiles never; members-only ones to members.
    let names = |listeners: Vec<semitone_domain::explore::Listener>| {
        listeners
            .into_iter()
            .map(|l| l.user.username.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(
            explore
                .listeners(Some(&clara), ListenedTo::Work(moonlight))
                .await
                .unwrap()
        ),
        ["founder", "robert"]
    );
    assert_eq!(
        names(
            explore
                .listeners(None, ListenedTo::Work(moonlight))
                .await
                .unwrap()
        ),
        ["founder"]
    );
    assert_eq!(
        names(
            explore
                .listeners(None, ListenedTo::Person(beethoven))
                .await
                .unwrap()
        ),
        ["clara", "founder"]
    );
}
