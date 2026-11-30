//! Importing history from ListenBrainz exports and Last.fm.

use semitone_app::{App, LastFmSettings, PlayImportError, Registration, Settings};
use semitone_db::Database;
use semitone_domain::{
    account::{User, Username},
    credentials::NewPassword,
    listening::{ImportSource, ImportStatus, ListeningTime},
    registration::RegistrationPolicy,
    stats::{Metric, Period},
};
use serde_json::json;
use sqlx::PgPool;
use time::OffsetDateTime;
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{query_param, query_param_is_missing},
};

async fn listener(app: &App) -> User {
    app.accounts()
        .register(Registration {
            username: Username::parse("clara").unwrap(),
            email: None,
            credential: semitone_domain::credentials::Credential::Password(
                NewPassword::new("correct horse battery".into()).unwrap(),
            ),
            invite: None,
        })
        .await
        .unwrap()
}

fn app(pool: PgPool, lastfm: Option<&MockServer>) -> App {
    App::new(
        Database::from_pool(pool),
        Settings {
            registration: RegistrationPolicy::Open,
            sealing_key: None,
            spotify: None,
            musicbrainz: None,
            lastfm: lastfm.map(|server| LastFmSettings {
                api_key: "key".into(),
                base: Some(Url::parse(&format!("{}/2.0/", server.uri())).unwrap()),
            }),
        },
    )
    .unwrap()
}

async fn run_jobs(app: &App) {
    while app
        .jobs()
        .run_next(OffsetDateTime::now_utc())
        .await
        .unwrap()
    {}
}

fn listen(at: i64, artist: &str, title: &str, duration_ms: Option<u64>) -> String {
    let info = duration_ms.map_or_else(|| json!({}), |ms| json!({ "duration_ms": ms }));
    json!({ "listened_at": at, "track_metadata": { "artist_name": artist, "track_name": title, "additional_info": info } })
        .to_string()
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn listenbrainz_exports_import_what_has_a_duration(pool: PgPool) {
    let app = app(pool, None);
    let user = listener(&app).await;
    let export = [
        listen(1_700_000_000, "Glenn Gould", "Aria", Some(184_000)),
        // The same track again, without a duration: the catalog knows it.
        listen(1_700_000_600, "Glenn Gould", "Aria", None),
        // Unknown everywhere: skipped.
        listen(1_700_001_200, "Nobody", "Silence", None),
    ]
    .join("\n");
    let imports = app.imports();
    let import = imports
        .listenbrainz(&user, &[export.into_bytes()])
        .await
        .unwrap();
    run_jobs(&app).await;

    let summary = imports
        .all(&user)
        .await
        .unwrap()
        .into_iter()
        .find(|i| i.id == import)
        .unwrap();
    assert_eq!(summary.source, ImportSource::ListenBrainz);
    assert_eq!(summary.status, ImportStatus::Done);
    assert_eq!(
        (summary.entries, summary.imported, summary.skipped),
        (3, 2, 1)
    );
    let profile = app
        .stats()
        .profile(&user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    assert_eq!(profile.lifetime.time, ListeningTime::from_secs(2 * 184));

    assert!(matches!(
        imports.listenbrainz(&user, &[b"hello".to_vec()]).await,
        Err(PlayImportError::Invalid(_))
    ));
    assert!(matches!(
        imports.listenbrainz(&user, &[Vec::new()]).await,
        Err(PlayImportError::Empty)
    ));
    assert!(matches!(
        imports.lastfm(&user, "clara").await,
        Err(PlayImportError::LastFmNotConfigured)
    ));
}

fn scrobble(uts: u64, artist: &str, title: &str) -> serde_json::Value {
    json!({ "name": title, "artist": { "#text": artist, "mbid": "" }, "album": { "#text": "", "mbid": "" },
            "mbid": "", "date": { "uts": uts.to_string(), "#text": "" } })
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn lastfm_history_is_fetched_page_by_page_with_durations_looked_up(pool: PgPool) {
    let lastfm = MockServer::start().await;
    let page = |n: &str, tracks: serde_json::Value| {
        ResponseTemplate::new(200)
            .set_body_json(json!({ "recenttracks": { "track": tracks, "@attr": { "page": n, "totalPages": "2" } } }))
    };
    Mock::given(query_param("method", "user.getrecenttracks"))
        .and(query_param("user", "clara_fm"))
        .and(query_param("page", "1"))
        .respond_with(page("1", json!([
            { "name": "Chaconne", "artist": { "#text": "Hilary Hahn" }, "@attr": { "nowplaying": "true" } },
            scrobble(1_700_001_000, "Hilary Hahn", "Chaconne")
        ])))
        .mount(&lastfm)
        .await;
    Mock::given(query_param("method", "user.getrecenttracks"))
        .and(query_param("page", "2"))
        .respond_with(page(
            "2",
            json!([scrobble(1_700_000_000, "Hilary Hahn", "Chaconne")]),
        ))
        .mount(&lastfm)
        .await;
    Mock::given(query_param("method", "user.getrecenttracks"))
        .and(query_param("user", "ghost"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({ "error": 6, "message": "User not found" })),
        )
        .mount(&lastfm)
        .await;
    // Looked up once, however often it was scrobbled.
    Mock::given(query_param("method", "track.getinfo"))
        .and(query_param("track", "Chaconne"))
        .and(query_param_is_missing("user"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "track": { "duration": "900000" } })),
        )
        .expect(1)
        .mount(&lastfm)
        .await;

    let app = app(pool, Some(&lastfm));
    let user = listener(&app).await;
    let imports = app.imports();
    assert!(matches!(
        imports.lastfm(&user, "ghost").await,
        Err(PlayImportError::UnknownUser)
    ));
    assert!(matches!(
        imports.lastfm(&user, "no spaces").await,
        Err(PlayImportError::InvalidUser)
    ));
    let import = imports.lastfm(&user, "clara_fm").await.unwrap();
    run_jobs(&app).await;

    let summary = imports
        .all(&user)
        .await
        .unwrap()
        .into_iter()
        .find(|i| i.id == import)
        .unwrap();
    assert_eq!(
        (summary.source, summary.status),
        (ImportSource::LastFm, ImportStatus::Done)
    );
    assert_eq!(
        (summary.entries, summary.imported, summary.skipped),
        (2, 2, 0),
        "the playing track is not a scrobble"
    );
    let profile = app
        .stats()
        .profile(&user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    assert_eq!(profile.lifetime.time, ListeningTime::from_secs(2 * 900));
}
