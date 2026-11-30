//! Jellyfin end to end: an admin registers a server, a user links their
//! account, and the poller turns their Finamp sessions into listens.

use semitone_app::{
    AddJellyfinServerError, App, LinkJellyfinError, Registration, SealingKey, Settings,
};
use semitone_db::Database;
use semitone_domain::{
    account::{User, Username},
    credentials::NewPassword,
    listening::ListeningTime,
    registration::RegistrationPolicy,
    stats::{Metric, Period},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_partial_json, header_regex, method, path},
};

struct Harness {
    app: App,
    jellyfin: MockServer,
    admin: User,
    user: User,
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

impl Harness {
    async fn new(pool: PgPool) -> Self {
        let app = App::new(
            Database::from_pool(pool),
            Settings {
                registration: RegistrationPolicy::Open,
                sealing_key: Some(SealingKey::from_bytes([5; 32])),
                spotify: None,
                musicbrainz: None,
                lastfm: None,
            },
        )
        .unwrap();
        let admin = register(&app, "founder").await;
        let user = register(&app, "clara").await;
        let jellyfin = MockServer::start().await;
        Self {
            app,
            jellyfin,
            admin,
            user,
        }
    }

    /// Makes the server report `sessions`, for the admin API key only.
    async fn sessions(&self, sessions: Value) {
        self.jellyfin.reset().await;
        Mock::given(method("GET"))
            .and(path("/Sessions"))
            .and(header_regex("authorization", r#"Token="admin-key"$"#))
            .respond_with(ResponseTemplate::new(200).set_body_json(sessions))
            .mount(&self.jellyfin)
            .await;
        Mock::given(method("GET"))
            .and(path("/Sessions"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&self.jellyfin)
            .await;
    }
}

fn finamp(user_id: &str, position_secs: u64, paused: bool) -> Value {
    json!({
        "UserId": user_id, "UserName": "clara", "Client": "Finamp",
        "NowPlayingItem": { "Id": "aria", "Name": "Aria", "Type": "Audio", "RunTimeTicks": 1_200_000_000_u64,
                            "Album": "Goldberg Variations", "AlbumId": "goldberg",
                            "ArtistItems": [{ "Name": "Antonín Dvořák", "Id": "a1" }] },
        "PlayState": { "PositionTicks": position_secs * 10_000_000, "IsPaused": paused }
    })
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn finamp_listening_is_tracked_exactly(pool: PgPool) {
    let h = Harness::new(pool).await;
    h.sessions(json!([])).await;
    let jellyfin = h.app.jellyfin();

    // Only admins register servers, and only with a working key.
    let url = h.jellyfin.uri();
    assert!(matches!(
        jellyfin
            .add_server(&h.user, "Home", &url, "admin-key")
            .await,
        Err(AddJellyfinServerError::Forbidden(_))
    ));
    assert!(matches!(
        jellyfin
            .add_server(&h.admin, "Home", &url, "wrong-key")
            .await,
        Err(AddJellyfinServerError::KeyRejected)
    ));
    let server = jellyfin
        .add_server(&h.admin, "Home", &url, "admin-key")
        .await
        .unwrap();

    // Clara links her account by signing in once.
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .and(body_partial_json(
            json!({ "Username": "clara", "Pw": "her-jellyfin-password" }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({ "User": { "Id": "jf-clara", "Name": "clara" }, "AccessToken": "t" }),
        ))
        .mount(&h.jellyfin)
        .await;
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&h.jellyfin)
        .await;
    assert!(matches!(
        jellyfin.link(&h.user, server, "clara", "guess").await,
        Err(LinkJellyfinError::InvalidCredentials)
    ));
    jellyfin
        .link(&h.user, server, "clara", "her-jellyfin-password")
        .await
        .unwrap();
    assert_eq!(
        jellyfin
            .link_of(&h.user)
            .await
            .unwrap()
            .unwrap()
            .jellyfin_username,
        "clara"
    );

    // She plays the Aria in Finamp, pauses for a minute, then finishes it;
    // someone else's session on the same server is not hers.
    let poller = jellyfin.poller().unwrap();
    let t0 = OffsetDateTime::now_utc();
    let steps = [
        (0, 0, false),
        (5, 5, false),
        (10, 10, true),
        (70, 10, true),
        (75, 15, false),
    ];
    for (at, position, paused) in steps {
        h.sessions(json!([
            finamp("jf-clara", position, paused),
            finamp("someone-else", position, false)
        ]))
        .await;
        poller.poll(t0 + Duration::seconds(at)).await.unwrap();
    }
    h.sessions(json!([])).await;
    poller.poll(t0 + Duration::seconds(80)).await.unwrap();

    let profile = h
        .app
        .stats()
        .profile(&h.user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    // 15 s of position progress; the paused minute adds nothing.
    assert_eq!(profile.lifetime.time, ListeningTime::from_secs(15));
    assert_eq!(profile.top_artists[0].item.name, "Antonín Dvořák");
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn servers_need_a_sealing_key(pool: PgPool) {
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
    let admin = register(&app, "founder").await;
    assert!(!app.jellyfin().is_enabled());
    assert!(app.jellyfin().poller().is_none());
    assert!(matches!(
        app.jellyfin()
            .add_server(&admin, "Home", "https://jellyfin.example.org", "k")
            .await,
        Err(AddJellyfinServerError::NoSealingKey)
    ));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn finamp_offline_listens_match_the_jellyfin_items_they_name(pool: PgPool) {
    let h = Harness::new(pool).await;
    h.sessions(json!([])).await;
    let jellyfin = h.app.jellyfin();
    let server = jellyfin
        .add_server(&h.admin, "Home", &h.jellyfin.uri(), "admin-key")
        .await
        .unwrap();
    Mock::given(method("POST"))
        .and(path("/Users/AuthenticateByName"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "User": { "Id": "jf-clara", "Name": "clara" } })),
        )
        .mount(&h.jellyfin)
        .await;
    jellyfin.link(&h.user, server, "clara", "pw").await.unwrap();
    // Live tracking has seen the Aria (120 s) once.
    let poller = jellyfin.poller().unwrap();
    let t0 = OffsetDateTime::now_utc() - Duration::days(1);
    for (at, position) in [(0, 0), (30, 30)] {
        h.sessions(json!([finamp("jf-clara", position, false)]))
            .await;
        poller.poll(t0 + Duration::seconds(at)).await.unwrap();
    }
    h.sessions(json!([])).await;
    poller.poll(t0 + Duration::seconds(35)).await.unwrap();

    // Later, offline: Finamp logged two plays, one of a track Semitone
    // has never seen and cannot time.
    let stopped = (t0 + Duration::hours(2)).unix_timestamp();
    let log = format!(
        "{}\n{}\n",
        json!({ "timestamp": stopped, "item_id": "aria", "title": "Aria", "artist": "Glenn Gould",
                "album": "Goldberg Variations", "track_mbid": null, "user_id": "jf-clara", "device": {} }),
        json!({ "timestamp": stopped + 600, "item_id": "unknown", "title": "Unheard", "artist": "Nobody",
                "album": null, "track_mbid": null, "user_id": "jf-clara", "device": {} })
    );
    let import = h
        .app
        .imports()
        .finamp(&h.user, &[log.into_bytes()])
        .await
        .unwrap();
    while h
        .app
        .jobs()
        .run_next(OffsetDateTime::now_utc())
        .await
        .unwrap()
    {}

    let summary = h
        .app
        .imports()
        .all(&h.user)
        .await
        .unwrap()
        .into_iter()
        .find(|i| i.id == import)
        .unwrap();
    assert_eq!((summary.imported, summary.skipped), (1, 1));
    let profile = h
        .app
        .stats()
        .profile(&h.user, Period::AllTime, Metric::Time)
        .await
        .unwrap();
    // 30 s live, plus the full 120 s offline play, ending when Finamp said.
    assert_eq!(profile.lifetime.time, ListeningTime::from_secs(150));
    let offline = &profile.recent[0];
    assert_eq!(offline.started_at.unix_timestamp(), stopped - 120);
}
