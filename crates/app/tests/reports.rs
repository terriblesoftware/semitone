//! Listening reports follow the owner's wall clock.

use semitone_app::{App, Registration, Settings, Submission};
use semitone_db::Database;
use semitone_domain::{
    account::{User, Username},
    catalog::{PersonName, Title},
    credentials::NewPassword,
    listening::ListeningTime,
    registration::RegistrationPolicy,
    report::{ReportKind, ReportPeriod, Streak},
    time_zone::TimeZoneName,
};
use sqlx::PgPool;
use time::{
    OffsetDateTime,
    macros::{date, datetime},
};

async fn listener(app: &App, zone: &str) -> User {
    let user = app
        .accounts()
        .register(Registration {
            username: Username::parse("clara").unwrap(),
            email: None,
            password: NewPassword::new("correct horse battery".into()).unwrap(),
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
