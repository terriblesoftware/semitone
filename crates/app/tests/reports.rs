//! Reports follow the owner's wall clock; charts cover everyone active;
//! works compare their recordings with the viewer's own listening.

use semitone_app::{App, Registration, Settings, StatusChange, Submission};
use semitone_db::Database;
use semitone_domain::{
    account::{ProfileVisibility, User, Username},
    catalog::{PersonName, Title},
    credentials::NewPassword,
    listening::ListeningTime,
    registration::RegistrationPolicy,
    report::{ReportKind, ReportPeriod, Streak},
    stats::{Metric, Period},
    time_zone::TimeZoneName,
};
use sqlx::PgPool;
use time::{
    OffsetDateTime,
    macros::{date, datetime},
};

async fn listener(app: &App, zone: &str) -> User {
    named(app, "clara", zone).await
}

async fn named(app: &App, name: &str, zone: &str) -> User {
    let user = app
        .accounts()
        .register(Registration {
            username: Username::parse(name).unwrap(),
            email: None,
            credential: semitone_domain::credentials::Credential::Password(
                NewPassword::new("correct horse battery".into()).unwrap(),
            ),
            invite: None,
        })
        .await
        .unwrap();
    let zone = TimeZoneName::parse(zone).unwrap();
    app.accounts().update_time_zone(&user, &zone).await.unwrap();
    User {
        time_zone: zone,
        ..user
    }
}

fn play(artist: &str, title: &str, at: OffsetDateTime, minutes: u64) -> Submission {
    Submission {
        started_at: at,
        artist: PersonName::parse(artist).unwrap(),
        title: Title::parse(title).unwrap(),
        release: None,
        duration: ListeningTime::from_secs(minutes * 60),
        recording_mbid: None,
        isrc: None,
    }
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn a_week_in_stockholm(pool: PgPool) {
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
    let user = listener(&app, "Europe/Stockholm").await;
    app.submissions()
        .submit(
            &user,
            &[
                // The week before: Gould is already known.
                play("Glenn Gould", "Aria", datetime!(2026-11-20 10:00 UTC), 4),
                // Sunday 22:30 UTC is already Monday 23 Nov in Stockholm.
                play(
                    "Glenn Gould",
                    "Variation 1",
                    datetime!(2026-11-22 23:30 UTC),
                    2,
                ),
                play(
                    "Glenn Gould",
                    "Variation 2",
                    datetime!(2026-11-24 07:00 UTC),
                    2,
                ),
                play(
                    "Hilary Hahn",
                    "Chaconne",
                    datetime!(2026-11-24 19:00 UTC),
                    15,
                ),
                play(
                    "Hilary Hahn",
                    "Partita",
                    datetime!(2026-11-25 19:00 UTC),
                    10,
                ),
                // Sunday 23:30 UTC is next Monday: outside the week.
                play(
                    "Hilary Hahn",
                    "Sarabande",
                    datetime!(2026-11-29 23:30 UTC),
                    5,
                ),
            ],
        )
        .await
        .unwrap();

    let week = ReportPeriod::parse(ReportKind::Week, "2026-11-23").unwrap();
    let report = app.stats().report(&user, week).await.unwrap();

    assert_eq!(report.totals.time, ListeningTime::from_secs(29 * 60));
    assert_eq!(report.previous.time, ListeningTime::from_secs(4 * 60));
    assert_eq!(report.top_artists[0].item.name, "Hilary Hahn");
    // Gould was heard the week before, so only Hahn is new.
    let discoveries: Vec<_> = report
        .discoveries
        .iter()
        .map(|d| d.item.name.as_str())
        .collect();
    assert_eq!(discoveries, ["Hilary Hahn"]);
    assert_eq!(
        report.discoveries[0].totals.time,
        ListeningTime::from_secs(25 * 60)
    );

    let days: Vec<_> = report.days.iter().map(|d| d.day).collect();
    assert_eq!(
        days,
        [
            date!(2026 - 11 - 23),
            date!(2026 - 11 - 24),
            date!(2026 - 11 - 25)
        ]
    );
    assert_eq!(
        report.longest_streak(),
        Some(Streak {
            first: date!(2026 - 11 - 23),
            days: 3
        })
    );
    assert_eq!(report.busiest_day().unwrap().day, date!(2026 - 11 - 24));
    assert_eq!(report.active_days(), 3);

    // Monday 00:30 local, and Tuesday/Wednesday evenings at 20:00 local.
    assert_eq!(report.clock.cells[0][0], ListeningTime::from_secs(2 * 60));
    assert_eq!(report.clock.cells[1][20], ListeningTime::from_secs(15 * 60));
    assert_eq!(report.clock.cells[2][20], ListeningTime::from_secs(10 * 60));
    assert_eq!(report.clock.peak(), ListeningTime::from_secs(15 * 60));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn charts_cover_everyone_active_and_works_compare_performances(pool: PgPool) {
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
    let admin = named(&app, "founder", "UTC").await;
    let clara = named(&app, "clara", "UTC").await;
    let spammer = named(&app, "spammer", "UTC").await;
    let now = OffsetDateTime::now_utc() - time::Duration::hours(1);
    app.submissions()
        .submit(&admin, &[play("Hilary Hahn", "Chaconne", now, 15)])
        .await
        .unwrap();
    app.submissions()
        .submit(&clara, &[play("Hilary Hahn", "Chaconne", now, 15)])
        .await
        .unwrap();
    app.submissions()
        .submit(&spammer, &[play("Spam", "Spam", now, 60)])
        .await
        .unwrap();
    app.admin()
        .change_status(&admin, spammer.id, StatusChange::Disable)
        .await
        .unwrap();
    let hermit = named(&app, "hermit", "UTC").await;
    app.accounts()
        .update_visibility(&hermit, ProfileVisibility::Private)
        .await
        .unwrap();
    app.submissions()
        .submit(&hermit, &[play("Hilary Hahn", "Chaconne", now, 45)])
        .await
        .unwrap();

    let charts = app
        .stats()
        .charts(
            Period::Week,
            Metric::Time,
            &semitone_domain::time_zone::TimeZoneName::utc(),
        )
        .await
        .unwrap();
    assert_eq!(
        charts.listeners, 2,
        "disabled and private accounts are left out"
    );
    assert_eq!(charts.totals.time, ListeningTime::from_secs(30 * 60));
    let artists: Vec<_> = charts
        .top_artists
        .iter()
        .map(|a| a.item.name.as_str())
        .collect();
    assert_eq!(artists, ["Hilary Hahn"]);

    let work = charts.top_works[0].item.id;
    let recording = charts.top_recordings[0].item.id;
    let own = app.stats().own_recordings(&clara, work).await.unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(
        own[&recording].time,
        ListeningTime::from_secs(15 * 60),
        "only her own listening"
    );
    assert!(
        app.stats()
            .own_recordings(&spammer, work)
            .await
            .unwrap()
            .is_empty()
    );

    // Catalog totals leave private listening out too; its owner still sees it.
    let semitone_domain::browse::Lookup::Found(details) = app.catalog().work(work).await.unwrap()
    else {
        panic!("the work exists");
    };
    assert_eq!(
        details.recordings[0].totals.time,
        ListeningTime::from_secs(30 * 60)
    );
    let hermits = app.stats().own_recordings(&hermit, work).await.unwrap();
    assert_eq!(hermits[&recording].time, ListeningTime::from_secs(45 * 60));
}

/// The maintained totals must always equal a recomputation from scratch.
async fn assert_rollup_consistent(pool: &PgPool, step: &str) {
    let drift: i64 = sqlx::query_scalar(
        r"SELECT count(*) FROM (
              SELECT source_track_id, played, scrobbles FROM source_track_totals WHERE played > 0 OR scrobbles > 0
              EXCEPT
              SELECT source_track_id, sum(played), count(*) FILTER (WHERE scrobbled)
              FROM listens WHERE user_id IN (SELECT id FROM sharing_users) GROUP BY source_track_id
          ) d",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let missing: i64 = sqlx::query_scalar(
        r"SELECT count(*) FROM (
              SELECT source_track_id FROM listens WHERE user_id IN (SELECT id FROM sharing_users)
              EXCEPT SELECT source_track_id FROM source_track_totals
          ) m",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((drift, missing), (0, 0), "rollup drifted after: {step}");
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn the_listening_rollup_stays_consistent(pool: PgPool) {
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
    let admin = named(&app, "founder", "UTC").await;
    let clara = named(&app, "clara", "UTC").await;
    let robert = named(&app, "robert", "UTC").await;
    let now = OffsetDateTime::now_utc() - time::Duration::days(1);
    let hour = |h: i64| now + time::Duration::hours(h);
    for (user, h) in [(&clara, 0), (&clara, 1), (&robert, 2), (&admin, 3)] {
        app.submissions()
            .submit(user, &[play("Hilary Hahn", "Chaconne", hour(h), 15)])
            .await
            .unwrap();
    }
    app.submissions()
        .submit(&clara, &[play("Glenn Gould", "Aria", hour(4), 3)])
        .await
        .unwrap();
    assert_rollup_consistent(&pool, "listening").await;

    app.accounts()
        .update_visibility(&clara, ProfileVisibility::Private)
        .await
        .unwrap();
    assert_rollup_consistent(&pool, "going private").await;
    app.submissions()
        .submit(&clara, &[play("Hilary Hahn", "Chaconne", hour(5), 15)])
        .await
        .unwrap();
    assert_rollup_consistent(&pool, "listening while private").await;
    app.accounts()
        .update_visibility(&clara, ProfileVisibility::Members)
        .await
        .unwrap();
    assert_rollup_consistent(&pool, "sharing again").await;

    app.admin()
        .change_status(&admin, robert.id, StatusChange::Disable)
        .await
        .unwrap();
    assert_rollup_consistent(&pool, "disabling").await;
    app.admin()
        .change_status(&admin, robert.id, StatusChange::Enable)
        .await
        .unwrap();
    assert_rollup_consistent(&pool, "enabling").await;

    // Measured listens replace overlapping estimates (deletes, then inserts).
    sqlx::query("DELETE FROM listens WHERE user_id = $1 AND started_at = $2")
        .bind(clara.id.get())
        .bind(hour(0))
        .execute(&pool)
        .await
        .unwrap();
    assert_rollup_consistent(&pool, "removing a listen").await;

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(robert.id.get())
        .execute(&pool)
        .await
        .unwrap();
    assert_rollup_consistent(&pool, "deleting an account").await;
}
