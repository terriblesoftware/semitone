//! The Spotify pipeline end to end: OAuth connect → polling → catalog
//! ingestion → playback engine → listens → statistics, against a fake
//! Spotify (wiremock) and a real database. Time is injected, so playback is
//! simulated deterministically.

use semitone_app::{App, Registration, SealingKey, Settings, SpotifySettings};
use semitone_db::{Database, catalog};
use semitone_domain::{
    account::{User, Username},
    catalog::{ExternalId, Headline, PersonName, Provider, Title, WorkRole},
    connection::ConnectionStatus,
    credentials::NewPassword,
    listening::ListeningTime,
    registration::RegistrationPolicy,
    stats::{Metric, Period},
};
use semitone_spotify::{ClientId, ClientSecret, Endpoints};
use serde_json::{Value, json};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, header, method, path},
};

struct Harness {
    app: App,
    spotify: MockServer,
    user: User,
}

impl Harness {
    async fn new(pool: PgPool) -> Self {
        let spotify = MockServer::start().await;
        let base = Url::parse(&format!("{}/", spotify.uri())).unwrap();
        let settings = Settings {
            registration: RegistrationPolicy::Open,
            sealing_key: Some(SealingKey::from_bytes([3; 32])),
            spotify: Some(SpotifySettings {
                client_id: ClientId::parse("client").unwrap(),
                client_secret: ClientSecret::parse("secret").unwrap(),
                redirect_uri: Url::parse("http://127.0.0.1:8080/connections/spotify/callback")
                    .unwrap(),
                endpoints: Endpoints::new(base.clone(), base.join("v1/").unwrap()).unwrap(),
            }),
            musicbrainz: None,
            lastfm: None,
        };
        let app = App::new(Database::from_pool(pool), settings).unwrap();
        let user = app
            .accounts()
            .register(Registration {
                username: Username::parse("clara").unwrap(),
                email: None,
                credential: semitone_domain::credentials::Credential::Password(
                    NewPassword::new("correct horse battery".into()).unwrap(),
                ),
                invite: None,
            })
            .await
            .unwrap();
        Self { app, spotify, user }
    }

    /// Runs the real OAuth flow against the fake: tokens expire in
    /// `expires_in` seconds.
    async fn connect(&self, expires_in: i64) {
        Mock::given(method("POST"))
            .and(path("/api/token"))
            .and(body_string_contains("grant_type=authorization_code"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "access-1", "refresh_token": "refresh-1", "expires_in": expires_in
            })))
            .mount(&self.spotify)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/me"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "id": "clara1819", "display_name": "Clara" })),
            )
            .mount(&self.spotify)
            .await;

        let redirect = self.app.spotify().begin_connection().unwrap();
        let state = redirect
            .url
            .query_pairs()
            .find(|(key, _)| key == "state")
            .map(|(_, value)| value.into_owned())
            .unwrap();
        let connection = self
            .app
            .spotify()
            .complete_connection(&self.user, redirect.pending, &state, "the-code")
            .await
            .unwrap();
        assert_eq!(connection.display_name.as_deref(), Some("Clara"));
        assert_eq!(connection.status, ConnectionStatus::Active);
    }

    /// Makes the fake report `body` for the next poll(s) to `token`.
    async fn now_playing(&self, token: &str, body: Option<Value>) {
        self.spotify.reset().await;
        let response = match body {
            Some(body) => ResponseTemplate::new(200).set_body_json(body),
            None => ResponseTemplate::new(204),
        };
        Mock::given(method("GET"))
            .and(path("/v1/me/player/currently-playing"))
            .and(header("authorization", format!("Bearer {token}")))
            .respond_with(response)
            .mount(&self.spotify)
            .await;
    }

    async fn poll(&self, at: OffsetDateTime) {
        let polled = self
            .app
            .spotify()
            .poller()
            .unwrap()
            .poll_due(at)
            .await
            .unwrap();
        assert_eq!(polled, 1, "the account is due at {at}");
    }
}

fn track(id: &str, title: &str, duration_ms: u64, isrc: &str, artists: &[(&str, &str)]) -> Value {
    json!({
        "type": "track", "id": id, "name": title, "duration_ms": duration_ms, "is_local": false,
        "external_ids": { "isrc": isrc },
        "artists": artists.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
        "album": { "id": format!("album-{id}"), "name": format!("{title} (Album)"),
                   "images": [{ "url": "https://i.scdn.co/image/cover", "width": 640 }] }
    })
}

fn playing(item: &Value, progress_secs: u64) -> Value {
    json!({
        "progress_ms": progress_secs * 1000, "is_playing": true,
        "currently_playing_type": "track", "item": item
    })
}

/// A time safely after the account was linked (and so due for polling).
fn start() -> OffsetDateTime {
    OffsetDateTime::now_utc() + Duration::minutes(1)
}

fn secs(at: OffsetDateTime, s: i64) -> OffsetDateTime {
    at + Duration::seconds(s)
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn listening_is_tracked_end_to_end(pool: PgPool) {
    let h = Harness::new(pool).await;
    h.connect(3600).await;

    let aria = track(
        "aria",
        "Goldberg Variations, BWV 988: Aria",
        40_000,
        "USSM18100116",
        &[("bach", "Johann Sebastian Bach"), ("gould", "Glenn Gould")],
    );
    let var1 = track(
        "var1",
        "Goldberg Variations, BWV 988: Variation 1",
        60_000,
        "USSM18100117",
        &[("bach", "Johann Sebastian Bach"), ("gould", "Glenn Gould")],
    );

    let t0 = start();
    for (step, at) in (0..4).zip([0, 10, 20, 30]) {
        h.now_playing("access-1", Some(playing(&aria, step * 10)))
            .await;
        h.poll(secs(t0, at)).await;
    }
    // While playing, the profile shows it as now playing.
    let now = h.app.stats().now_playing(&h.user).await.unwrap().unwrap();
    assert_eq!(now.title, "Goldberg Variations, BWV 988: Aria");
    assert_eq!(now.artists, ["Johann Sebastian Bach", "Glenn Gould"]);
    assert_eq!(now.image.unwrap().as_str(), "https://i.scdn.co/image/cover");

    // The aria ends; variation 1 is 3 s in at the next poll.
    h.now_playing("access-1", Some(playing(&var1, 3))).await;
    h.poll(secs(t0, 40)).await;
    // Then playback stops: variation 1's 3 s is a skip and is discarded.
    h.now_playing("access-1", None).await;
    h.poll(secs(t0, 50)).await;

    assert!(h.app.stats().now_playing(&h.user).await.unwrap().is_none());
    let profile = h
        .app
        .stats()
        .profile(&h.user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    // 30 s observed + the aria's final 7 s before variation 1 began.
    assert_eq!(profile.lifetime.time, ListeningTime::from_secs(37));
    assert_eq!(profile.lifetime.scrobbles.get(), 1);
    assert_eq!(profile.recent.len(), 1);
    assert_eq!(
        profile.recent[0].release.as_deref(),
        Some("Goldberg Variations, BWV 988: Aria (Album)")
    );

    // Spotify's flat artist list became performer credits headlining the work.
    let artists: Vec<_> = profile
        .top_artists
        .iter()
        .map(|r| r.item.name.as_str())
        .collect();
    assert_eq!(artists, ["Johann Sebastian Bach", "Glenn Gould"]);
    assert_eq!(
        profile.top_recordings[0].item.title,
        "Goldberg Variations, BWV 988: Aria"
    );
    assert_eq!(
        profile.top_recordings[0].totals.time,
        ListeningTime::from_secs(37)
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn expiring_tokens_are_refreshed_and_rotation_is_optional(pool: PgPool) {
    let h = Harness::new(pool).await;
    // Expires within the refresh margin: the first poll must refresh.
    h.connect(30).await;
    h.spotify.reset().await;
    Mock::given(method("POST"))
        .and(path("/api/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=refresh-1"))
        // No new refresh token: the old one stays valid.
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "access_token": "access-2", "expires_in": 3600 })),
        )
        .expect(1)
        .mount(&h.spotify)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/me/player/currently-playing"))
        .and(header("authorization", "Bearer access-2"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&h.spotify)
        .await;

    h.poll(start()).await;
    h.spotify.verify().await;
    let connection = h.app.spotify().connection(&h.user).await.unwrap().unwrap();
    assert_eq!(connection.status, ConnectionStatus::Active);
    assert_eq!(connection.last_error, None);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn revoked_access_stops_polling(pool: PgPool) {
    let h = Harness::new(pool).await;
    h.connect(30).await;
    h.spotify.reset().await;
    Mock::given(method("POST"))
        .and(path("/api/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": "invalid_grant", "error_description": "Refresh token revoked"
        })))
        .mount(&h.spotify)
        .await;

    h.poll(start()).await;
    let connection = h.app.spotify().connection(&h.user).await.unwrap().unwrap();
    assert_eq!(connection.status, ConnectionStatus::Revoked);
    assert!(
        connection
            .last_error
            .unwrap()
            .contains("Refresh token revoked")
    );
    // Revoked accounts are never claimed again.
    let polled = h
        .app
        .spotify()
        .poller()
        .unwrap()
        .poll_due(start() + Duration::hours(1))
        .await
        .unwrap();
    assert_eq!(polled, 0);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn known_composers_headline_new_works(pool: PgPool) {
    let h = Harness::new(pool.clone()).await;
    h.connect(3600).await;

    // An editor has already credited Bach as a composer somewhere.
    let bach = catalog::find_or_create_person(
        &pool,
        Provider::Spotify,
        &ExternalId::parse("bach").unwrap(),
        &PersonName::parse("Johann Sebastian Bach").unwrap(),
    )
    .await
    .unwrap();
    let mass = catalog::insert_work(
        &pool,
        &Title::parse("Mass in B minor").unwrap(),
        None,
        Headline::Composer,
    )
    .await
    .unwrap();
    catalog::insert_work_credit(&pool, mass, bach, WorkRole::Composer, 0)
        .await
        .unwrap();

    let aria = track(
        "aria",
        "Aria",
        60_000,
        "USSM18100116",
        &[("bach", "Johann Sebastian Bach"), ("gould", "Glenn Gould")],
    );
    let t0 = start();
    for (step, at) in (0..4).zip([0, 10, 20, 30]) {
        h.now_playing("access-1", Some(playing(&aria, step * 10)))
            .await;
        h.poll(secs(t0, at)).await;
    }
    h.now_playing("access-1", None).await;
    h.poll(secs(t0, 40)).await;

    // Bach now headlines as composer; Gould is the performer.
    let profile = h
        .app
        .stats()
        .profile(&h.user, Period::Week, Metric::Scrobbles)
        .await
        .unwrap();
    let artists: Vec<_> = profile
        .top_artists
        .iter()
        .map(|r| r.item.name.as_str())
        .collect();
    assert_eq!(artists, ["Johann Sebastian Bach"]);
    assert_eq!(
        profile.recent[0]
            .artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>(),
        ["Johann Sebastian Bach"]
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn the_same_isrc_is_the_same_recording(pool: PgPool) {
    let h = Harness::new(pool).await;
    h.connect(3600).await;
    let single = track(
        "single",
        "Song",
        60_000,
        "GBUM71029604",
        &[("artist", "Artist")],
    );
    let album = track(
        "album-cut",
        "Song",
        60_000,
        "GBUM71029604",
        &[("artist", "Artist")],
    );

    let t0 = start();
    for (item, base) in [(&single, 0), (&album, 100)] {
        for (step, at) in (0..3).zip([0, 10, 20]) {
            h.now_playing("access-1", Some(playing(item, step * 10)))
                .await;
            h.poll(secs(t0, base + at)).await;
        }
        h.now_playing("access-1", None).await;
        h.poll(secs(t0, base + 30)).await;
    }

    let profile = h
        .app
        .stats()
        .profile(&h.user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    assert_eq!(profile.recent.len(), 2, "two listens");
    assert_eq!(profile.top_recordings.len(), 1, "…of one recording");
    assert_eq!(
        profile.top_recordings[0].totals.time,
        ListeningTime::from_secs(40)
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn movements_from_separate_tracks_gather_under_one_work(pool: PgPool) {
    let h = Harness::new(pool).await;
    h.connect(3600).await;
    let karajan = [
        ("karajan", "Herbert von Karajan"),
        ("bpo", "Berliner Philharmoniker"),
    ];
    let first = track(
        "m1",
        "Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio",
        60_000,
        "DEF000000001",
        &karajan,
    );
    let second = track(
        "m2",
        "Symphony No. 5 in C Minor, Op. 67: II. Andante con moto",
        60_000,
        "DEF000000002",
        &karajan,
    );

    let t0 = start();
    for (item, base) in [(&first, 0), (&second, 100)] {
        for (step, at) in (0..3).zip([0, 10, 20]) {
            h.now_playing("access-1", Some(playing(item, step * 10)))
                .await;
            h.poll(secs(t0, base + at)).await;
        }
        h.now_playing("access-1", None).await;
        h.poll(secs(t0, base + 30)).await;
    }

    let profile = h
        .app
        .stats()
        .profile(&h.user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    // Two recordings, but one work: the symphony, with both movements' time.
    assert_eq!(profile.top_recordings.len(), 2);
    let [symphony] = &profile.top_works[..] else {
        panic!("one work: {:?}", profile.top_works)
    };
    assert_eq!(symphony.item.title, "Symphony No. 5 in C Minor, Op. 67");
    assert_eq!(symphony.totals.time, ListeningTime::from_secs(40));

    let semitone_domain::browse::Lookup::Found(work) =
        h.app.catalog().work(symphony.item.id).await.unwrap()
    else {
        panic!("the symphony exists");
    };
    assert_eq!(work.catalog_number.as_deref(), Some("Op. 67"));
    let movements: Vec<_> = work
        .movements
        .iter()
        .map(|m| {
            (
                m.title.as_str(),
                m.position.map(semitone_domain::catalog::Position::get),
            )
        })
        .collect();
    assert_eq!(
        movements,
        [("Allegro con brio", Some(1)), ("Andante con moto", Some(2))]
    );
}

/// Runs background jobs until none are due.
async fn drain_jobs(app: &App) {
    for _ in 0..100 {
        if !app
            .jobs()
            .run_next(OffsetDateTime::now_utc())
            .await
            .unwrap()
        {
            return;
        }
    }
    panic!("jobs did not settle");
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn streaming_history_imports_exactly_and_reimports_are_skipped(pool: PgPool) {
    let h = Harness::new(pool).await;
    h.connect(3600).await;
    h.spotify.reset().await;
    for (id, title) in [
        ("aria", "Goldberg Variations, BWV 988: Aria"),
        ("var1", "Goldberg Variations, BWV 988: Variatio 1"),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/v1/tracks/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(track(
                id,
                title,
                120_000,
                if id == "aria" {
                    "USSM18100116"
                } else {
                    "USSM18100117"
                },
                &[("gould", "Glenn Gould")],
            )))
            .expect(1) // each track is looked up once, however often it was played
            .mount(&h.spotify)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/v1/tracks/gone"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&h.spotify)
        .await;

    let export = json!([
        { "ts": "2024-01-01T10:02:00Z", "ms_played": 120_000, "spotify_track_uri": "spotify:track:aria" },
        { "ts": "2024-01-01T10:03:30Z", "ms_played": 5_000, "spotify_track_uri": "spotify:track:var1" },
        { "ts": "2024-01-02T09:01:30Z", "ms_played": 90_500, "spotify_track_uri": "spotify:track:var1" },
        { "ts": "2024-01-03T09:00:00Z", "ms_played": 60_000, "spotify_track_uri": "spotify:track:gone" },
        { "ts": "2024-01-03T12:00:00Z", "ms_played": 60_000, "spotify_track_uri": null, "episode_name": "A podcast" }
    ]);
    let file = serde_json::to_vec(&export).unwrap();
    h.app
        .spotify()
        .import_history(&h.user, std::slice::from_ref(&file))
        .await
        .unwrap();
    drain_jobs(&h.app).await;

    let profile = h
        .app
        .stats()
        .profile(&h.user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    // 2:00 + 1:30.5 exactly; the 5 s skip and the vanished track are left out.
    assert_eq!(profile.lifetime.time, ListeningTime::from_millis(210_500));
    assert_eq!(profile.lifetime.scrobbles.get(), 2);
    let [import] = &h.app.imports().all(&h.user).await.unwrap()[..] else {
        panic!("one import")
    };
    assert_eq!((import.entries, import.imported, import.skipped), (4, 2, 2));
    assert_eq!(
        import.status,
        semitone_domain::listening::ImportStatus::Done
    );
    // The imported tracks went through normal ingestion: one symphony-style work.
    assert_eq!(profile.top_works.len(), 1);

    // Uploading the same export again adds nothing.
    h.app
        .spotify()
        .import_history(&h.user, &[file])
        .await
        .unwrap();
    drain_jobs(&h.app).await;
    let again = h
        .app
        .stats()
        .profile(&h.user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    assert_eq!(again.lifetime.time, profile.lifetime.time);
    let latest = &h.app.imports().all(&h.user).await.unwrap()[0];
    assert_eq!((latest.imported, latest.skipped), (0, 4));
    h.spotify.verify().await;
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn imports_need_a_connection_and_a_real_export(pool: PgPool) {
    let h = Harness::new(pool).await;
    let file = br#"[{"ts":"2024-01-01T10:00:00Z","ms_played":1000,"spotify_track_uri":"spotify:track:a"}]"#.to_vec();
    assert!(matches!(
        h.app.spotify().import_history(&h.user, &[file]).await,
        Err(semitone_app::ImportError::NotConnected)
    ));
    h.connect(3600).await;
    assert!(matches!(
        h.app
            .spotify()
            .import_history(&h.user, &[b"{\"not\": \"history\"}".to_vec()])
            .await,
        Err(semitone_app::ImportError::Invalid(_))
    ));
    assert!(matches!(
        h.app
            .spotify()
            .import_history(&h.user, &[b"[]".to_vec()])
            .await,
        Err(semitone_app::ImportError::Empty)
    ));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn missed_plays_are_estimated_until_measured(pool: PgPool) {
    let h = Harness::new(pool).await;
    h.connect(3600).await;
    let played_at = OffsetDateTime::now_utc() - Duration::days(1);
    let played_at_text = played_at
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let old = track(
        "old",
        "An Old Favourite",
        120_000,
        "GBUM71029604",
        &[("artist", "Artist")],
    );

    // Nothing is playing now, but Spotify remembers a play from yesterday.
    h.now_playing("access-1", None).await;
    Mock::given(method("GET"))
        .and(path("/v1/me/player/recently-played"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [{ "track": old, "played_at": played_at_text }]
        })))
        .expect(1) // read once per interval, not every poll
        .mount(&h.spotify)
        .await;
    h.poll(start()).await;
    h.poll(start() + Duration::seconds(30)).await;
    h.spotify.verify().await;

    // Recorded as an estimate: the whole track is assumed played.
    let profile = h
        .app
        .stats()
        .profile(&h.user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    assert_eq!(profile.lifetime.time, ListeningTime::from_secs(120));

    // The streaming history then measures it at 1:40: the measurement wins.
    let export = json!([{ "ts": played_at_text, "ms_played": 100_000, "spotify_track_uri": "spotify:track:old" }]);
    h.app
        .spotify()
        .import_history(&h.user, &[serde_json::to_vec(&export).unwrap()])
        .await
        .unwrap();
    drain_jobs(&h.app).await;
    let profile = h
        .app
        .stats()
        .profile(&h.user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    assert_eq!(profile.lifetime.time, ListeningTime::from_secs(100));
    assert_eq!(profile.recent.len(), 1, "replaced, not added");
}
