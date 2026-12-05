//! End-to-end HTTP tests: the full router, middleware and a real database.

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, Response, StatusCode, header},
};
use semitone_app::{
    App, SealingKey, Settings, SpotifyClientId, SpotifyClientSecret, SpotifyEndpoints,
    SpotifySettings,
};
use semitone_db::Database;
use semitone_domain::registration::RegistrationPolicy;
use semitone_web::{PublicUrl, Web, WebConfig};
use serde_json::json;
use sqlx::PgPool;
use tower::ServiceExt as _;

const ORIGIN: &str = "http://semitone.test";

/// A minimal browser: remembers its session cookie and sends same-origin
/// Fetch Metadata like a real browser submitting the site's own forms.
struct Browser {
    router: Router,
    cookie: Option<String>,
}

impl Browser {
    async fn new(pool: PgPool, registration: RegistrationPolicy) -> Self {
        Self::with_spotify(pool, registration, None).await
    }

    async fn with_spotify(
        pool: PgPool,
        registration: RegistrationPolicy,
        spotify: Option<SpotifySettings>,
    ) -> Self {
        Self::build(pool, registration, spotify, None).await
    }

    async fn build(
        pool: PgPool,
        registration: RegistrationPolicy,
        spotify: Option<SpotifySettings>,
        oidc: Option<std::sync::Arc<semitone_web::SingleSignOn>>,
    ) -> Self {
        let app = App::new(
            Database::from_pool(pool),
            Settings {
                registration,
                sealing_key: Some(SealingKey::from_bytes([1; 32])),
                spotify,
                musicbrainz: None,
                lastfm: None,
            },
        )
        .unwrap();
        let config = WebConfig {
            public_url: PublicUrl::parse(ORIGIN).unwrap(),
            oidc,
        };
        Self {
            router: Web::new(app, config).await.unwrap().router,
            cookie: None,
        }
    }

    async fn send(&mut self, request: Request<Body>) -> Response<Body> {
        let response = self.router.clone().oneshot(request).await.unwrap();
        if let Some(set_cookie) = response.headers().get(header::SET_COOKIE) {
            let pair = set_cookie
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned();
            self.cookie = Some(pair);
        }
        response
    }

    fn request(&self, method: &str, path: &str) -> axum::http::request::Builder {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "semitone.test");
        if let Some(cookie) = &self.cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        builder
    }

    async fn get(&mut self, path: &str) -> Response<Body> {
        let request = self.request("GET", path).body(Body::empty()).unwrap();
        self.send(request).await
    }

    async fn post_form(&mut self, path: &str, fields: &[(&str, &str)]) -> Response<Body> {
        let request = self
            .request("POST", path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("sec-fetch-site", "same-origin")
            .header(header::ORIGIN, ORIGIN)
            .body(Body::from(serde_urlencoded::to_string(fields).unwrap()))
            .unwrap();
        self.send(request).await
    }
}

async fn body(response: Response<Body>) -> String {
    String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

fn location(response: &Response<Body>) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

async fn register(browser: &mut Browser, username: &str, invite: &str) -> Response<Body> {
    browser
        .post_form(
            "/register",
            &[
                ("username", username),
                ("email", ""),
                ("password", "correct horse battery"),
                ("password_confirm", "correct horse battery"),
                ("invite", invite),
            ],
        )
        .await
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn founder_registers_and_reaches_admin(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::InviteOnly).await;

    let page = body(browser.get("/register").await).await;
    assert!(page.contains("becomes its <strong>administrator</strong>"));

    let response = register(&mut browser, "Founder", "").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/user/Founder");

    let admin = browser.get("/admin").await;
    assert_eq!(admin.status(), StatusCode::OK);
    let admin = body(admin).await;
    assert!(admin.contains("@Founder"));
    assert!(admin.contains("Create invite"));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn invite_flow_end_to_end(pool: PgPool) {
    let mut admin = Browser::new(pool.clone(), RegistrationPolicy::InviteOnly).await;
    register(&mut admin, "founder", "").await;

    let response = admin
        .post_form("/admin/invites", &[("lifetime", "7d")])
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let page = body(admin.get("/admin").await).await;
    let link_start = page
        .find("http://semitone.test/register?invite=")
        .expect("invite link");
    let code = &page[link_start..][37..69];

    let mut guest = Browser::new(pool, RegistrationPolicy::InviteOnly).await;
    let rejected = register(&mut guest, "guest", "").await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body(rejected).await.contains("An invite is required"));

    let accepted = register(&mut guest, "guest", code).await;
    assert_eq!(accepted.status(), StatusCode::SEE_OTHER, "code {code:?}");
    assert_eq!(guest.get("/admin").await.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn form_errors_are_reported_per_field(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    let response = browser
        .post_form(
            "/register",
            &[
                ("username", "x"),
                ("email", "not-an-email"),
                ("password", "short"),
                ("password_confirm", "different"),
                ("invite", ""),
            ],
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let page = body(response).await;
    for message in [
        "Must be between 2 and 32 characters",
        "Is not a valid email address",
        "Must be at least 8 characters",
        "Passwords do not match",
    ] {
        assert!(page.contains(message), "missing {message:?}");
    }
    // The submitted username is preserved; the password never is.
    assert!(page.contains(r#"value="x""#));
    assert!(!page.contains("short"));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn sign_in_redirects_back_and_sign_out_ends_the_session(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    register(&mut browser, "listener", "").await;
    browser.post_form("/logout", &[]).await;

    let protected = browser.get("/settings").await;
    assert_eq!(protected.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&protected), "/login?next=%2Fsettings");

    let wrong = browser
        .post_form(
            "/login",
            &[
                ("login", "listener"),
                ("password", "nope"),
                ("next", "/settings"),
            ],
        )
        .await;
    assert_eq!(wrong.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let right = browser
        .post_form(
            "/login",
            &[
                ("login", "listener"),
                ("password", "correct horse battery"),
                ("next", "/settings"),
            ],
        )
        .await;
    assert_eq!(location(&right), "/settings");
    assert_eq!(browser.get("/settings").await.status(), StatusCode::OK);

    // Open redirects are refused.
    browser.post_form("/logout", &[]).await;
    let evil = browser
        .post_form(
            "/login",
            &[
                ("login", "listener"),
                ("password", "correct horse battery"),
                ("next", "//evil.example"),
            ],
        )
        .await;
    assert_eq!(location(&evil), "/");
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn cross_site_posts_are_rejected(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    let request = browser
        .request("POST", "/register")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("sec-fetch-site", "cross-site")
        .header(header::ORIGIN, "https://evil.example")
        .body(Body::from(
            "username=mallory&password=xxxxxxxx&password_confirm=xxxxxxxx",
        ))
        .unwrap();
    assert_eq!(browser.send(request).await.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn pages_carry_security_headers_and_anonymous_visits_store_no_session(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    let response = browser.get("/").await;
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert!(
        headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("default-src 'self'")
    );
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
    assert!(headers.get(header::SET_COOKIE).is_none());
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn unreadable_addresses_get_the_site_error_page(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    // An unknown kind and a non-numeric id name no page.
    for path in ["/song/1/history", "/work/abc", "/pick/planet?field=x"] {
        let response = browser.get(path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        let page = body(response).await;
        assert!(
            page.contains("There is nothing here.") && page.contains(r#"class="site-header""#),
            "{path}"
        );
    }
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn profiles_have_one_canonical_url(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    register(&mut browser, "ClaraSchumann", "").await;

    let page = body(browser.get("/user/ClaraSchumann").await).await;
    assert!(page.contains("0:00"), "listening time is shown");

    let other_casing = browser.get("/user/claraschumann").await;
    assert_eq!(other_casing.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(location(&other_casing), "/user/ClaraSchumann");

    assert_eq!(
        browser.get("/user/nobody").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        browser.get("/user/not%20valid").await.status(),
        StatusCode::NOT_FOUND
    );
}

/// Spotify settings pointing at an address nothing listens on: the tests
/// below never get as far as talking to Spotify.
fn offline_spotify() -> SpotifySettings {
    let base = url::Url::parse("http://127.0.0.1:9/").unwrap();
    SpotifySettings {
        client_id: SpotifyClientId::parse("client").unwrap(),
        client_secret: SpotifyClientSecret::parse("secret").unwrap(),
        redirect_uri: url::Url::parse("http://127.0.0.1:8080/connections/spotify/callback")
            .unwrap(),
        endpoints: SpotifyEndpoints::new(base.clone(), base).unwrap(),
    }
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn settings_explain_when_spotify_is_unavailable(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    register(&mut browser, "listener", "").await;
    let page = body(browser.get("/settings").await).await;
    assert!(page.contains("Spotify is not configured on this instance"));
    assert_eq!(
        browser.get("/connections/spotify/authorize").await.status(),
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn time_zones_are_validated_and_saved(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    register(&mut browser, "listener", "").await;
    let page = body(browser.get("/settings").await).await;
    assert!(page.contains(r#"name="time_zone" value="UTC""#));
    assert!(page.contains(r#"<option value="Europe/Stockholm">"#));

    let rejected = browser
        .post_form(
            "/settings/profile",
            &[
                ("display_name", ""),
                ("time_zone", "Mars/Olympus_Mons"),
                ("visibility", "public"),
            ],
        )
        .await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body(rejected).await.contains("Not a known time zone"));

    let saved = browser
        .post_form(
            "/settings/profile",
            &[
                ("display_name", ""),
                ("time_zone", "Europe/Stockholm"),
                ("visibility", "public"),
            ],
        )
        .await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let page = body(browser.get("/settings").await).await;
    assert!(page.contains(r#"name="time_zone" value="Europe/Stockholm""#));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn spotify_authorization_is_bound_to_the_session_and_single_use(pool: PgPool) {
    let mut browser =
        Browser::with_spotify(pool, RegistrationPolicy::Open, Some(offline_spotify())).await;
    register(&mut browser, "listener", "").await;
    assert!(
        body(browser.get("/settings").await)
            .await
            .contains("Connect Spotify")
    );

    let redirect = browser.get("/connections/spotify/authorize").await;
    assert_eq!(redirect.status(), StatusCode::SEE_OTHER);
    let target = url::Url::parse(location(&redirect)).unwrap();
    assert_eq!(target.path(), "/authorize");
    let state: String = target
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .into_owned();

    // A forged state is refused, and consumes the pending authorization…
    let forged = browser
        .get("/connections/spotify/callback?code=abc&state=forged")
        .await;
    assert_eq!(location(&forged), "/settings");
    assert!(
        body(browser.get("/settings").await)
            .await
            .contains("could not be verified")
    );

    // …so even the genuine state no longer works afterwards.
    browser
        .get(&format!(
            "/connections/spotify/callback?code=abc&state={state}"
        ))
        .await;
    assert!(
        body(browser.get("/settings").await)
            .await
            .contains("could not be verified")
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn denied_spotify_access_is_reported(pool: PgPool) {
    let mut browser =
        Browser::with_spotify(pool, RegistrationPolicy::Open, Some(offline_spotify())).await;
    register(&mut browser, "listener", "").await;
    browser.get("/connections/spotify/authorize").await;
    browser
        .get("/connections/spotify/callback?error=access_denied&state=x")
        .await;
    let page = body(browser.get("/settings").await).await;
    assert!(page.contains("Spotify access was not granted"));
    // Flash messages are shown once.
    assert!(
        !body(browser.get("/settings").await)
            .await
            .contains("not granted")
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn profiles_render_rankings_and_period_controls(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    register(&mut browser, "listener", "").await;
    let page = body(
        browser
            .get("/user/listener?period=7d&metric=scrobbles")
            .await,
    )
    .await;
    assert!(page.contains("Top listening"));
    // Help marks explain what scrobbles are, readable by screen readers too.
    assert!(
        page.contains(
            r#"class="help end" tabindex="0" role="note" aria-label="Listened is the time"#
        )
    );
    assert!(
        page.contains(
            r#"href="/user/listener?period=7d&#38;metric=scrobbles" aria-current="page""#
        )
    );
    // Unknown selections fall back to defaults instead of failing.
    assert_eq!(
        browser
            .get("/user/listener?period=forever&metric=vibes")
            .await
            .status(),
        StatusCode::OK
    );
    let fragment = browser.get("/user/listener/now-playing").await;
    assert_eq!(fragment.status(), StatusCode::OK);
    assert!(body(fragment).await.contains(r#"hx-trigger="every 15s""#));
}

// ---------------------------------------------------------------------------
// Catalog
// ---------------------------------------------------------------------------

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn profile_visibility_is_the_owners_choice(pool: PgPool) {
    let app_pool = pool.clone();
    let mut owner = Browser::new(pool, RegistrationPolicy::Open).await;
    register(&mut owner, "listener", "").await;
    let mut member = Browser::new(app_pool.clone(), RegistrationPolicy::Open).await;
    register(&mut member, "neighbour", "").await;
    let mut stranger = Browser::new(app_pool, RegistrationPolicy::Open).await;

    let set = |visibility: &'static str| {
        [
            ("display_name", ""),
            ("time_zone", "UTC"),
            ("visibility", visibility),
        ]
    };
    for (visibility, for_stranger, for_member) in [
        ("members", StatusCode::NOT_FOUND, StatusCode::OK),
        ("private", StatusCode::NOT_FOUND, StatusCode::NOT_FOUND),
        ("public", StatusCode::OK, StatusCode::OK),
    ] {
        let saved = owner.post_form("/settings/profile", &set(visibility)).await;
        assert_eq!(saved.status(), StatusCode::SEE_OTHER, "{visibility}");
        assert_eq!(
            stranger.get("/user/listener").await.status(),
            for_stranger,
            "{visibility}"
        );
        assert_eq!(
            member.get("/user/listener").await.status(),
            for_member,
            "{visibility}"
        );
        assert_eq!(
            owner.get("/user/listener").await.status(),
            StatusCode::OK,
            "{visibility}"
        );
        let report = stranger.get("/user/listener/reports/week").await.status();
        assert_eq!(
            report == StatusCode::NOT_FOUND,
            for_stranger == StatusCode::NOT_FOUND,
            "{visibility}"
        );
    }
    let rejected = owner.post_form("/settings/profile", &set("everyone")).await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn bookmarks_and_comparisons_are_on_request(pool: PgPool) {
    let other_pool = pool.clone();
    let mut robert = Browser::new(pool, RegistrationPolicy::Open).await;
    register(&mut robert, "robert", "").await;
    let mut clara = Browser::new(other_pool.clone(), RegistrationPolicy::Open).await;
    register(&mut clara, "clara", "").await;

    let own = body(clara.get("/user/clara").await).await;
    assert!(
        !own.contains("Compare with you") && !own.contains(">Bookmark<"),
        "not on one's own profile"
    );
    let profile = body(clara.get("/user/robert").await).await;
    assert!(profile.contains("Compare with you") && profile.contains("Bookmark"));

    let saved = clara
        .post_form("/user/robert/bookmark", &[("bookmarked", "true")])
        .await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let list = body(clara.get("/bookmarks").await).await;
    assert!(list.contains(r#"href="/user/robert""#));
    assert!(
        !body(robert.get("/bookmarks").await)
            .await
            .contains(r#"href="/user/clara""#)
    );
    assert!(
        body(clara.get("/user/robert").await)
            .await
            .contains("Bookmarked ✓")
    );

    let compare = clara.get("/user/robert/compare").await;
    assert_eq!(compare.status(), StatusCode::OK);
    assert!(
        body(compare)
            .await
            .contains("Not enough listening to compare yet")
    );
    assert_eq!(
        clara.get("/user/clara/compare").await.status(),
        StatusCode::NOT_FOUND
    );
    let mut stranger = Browser::new(other_pool, RegistrationPolicy::Open).await;
    assert_eq!(
        stranger.get("/user/robert/compare").await.status(),
        StatusCode::SEE_OTHER,
        "sign in first"
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn reports_open_on_the_current_period_and_navigate(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    register(&mut browser, "listener", "").await;
    assert!(
        body(browser.get("/user/listener").await)
            .await
            .contains(r#"href="/user/listener/reports""#)
    );

    let today = time::OffsetDateTime::now_utc().date();
    let week = semitone_domain::report::ReportPeriod::containing(
        semitone_domain::report::ReportKind::Week,
        today,
    );
    let current = browser.get("/user/listener/reports").await;
    assert_eq!(current.status(), StatusCode::SEE_OTHER);
    let location = current.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        location,
        format!("/user/listener/reports/week/{}", week.key())
    );

    let page = body(browser.get(&location).await).await;
    assert!(page.contains("Listening clock") && page.contains("Day by day"));
    assert!(page.contains(&format!(
        "/user/listener/reports/week/{}",
        week.previous().key()
    )));
    assert!(
        !page.contains(r#"rel="next""#),
        "the current week has no later report"
    );

    let year = browser.get("/user/listener/reports/year").await;
    let location = year.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        body(browser.get(&location).await)
            .await
            .contains("Month by month")
    );

    for missing in [
        "/user/listener/reports/week/2026-11-24".to_owned(), // not a Monday
        "/user/listener/reports/fortnight/2026-11-23".to_owned(),
        format!("/user/listener/reports/week/{}", week.next().key()), // the future
        "/user/nobody/reports".to_owned(),
    ] {
        assert_eq!(
            browser.get(&missing).await.status(),
            StatusCode::NOT_FOUND,
            "{missing}"
        );
    }
    let cased = browser
        .get(&format!("/user/LISTENER/reports/week/{}", week.key()))
        .await;
    assert_eq!(cased.status(), StatusCode::PERMANENT_REDIRECT);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn charts_are_public_with_period_and_metric_controls(pool: PgPool) {
    let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
    let page = body(browser.get("/charts?period=7d&metric=scrobbles").await).await;
    assert!(page.contains(r#"href="/charts""#), "linked from the header");
    assert!(
        page.contains(r#"<span class="stat-value">0</span>"#) && page.contains("listeners</span>")
    );
    assert!(page.contains(
        r#"<a href="/charts?period=7d&#38;metric=scrobbles" aria-current="page">Scrobbles</a>"#
    ));
    // Unknown selections fall back to the defaults.
    assert_eq!(
        browser.get("/charts?period=forever").await.status(),
        StatusCode::OK
    );
}

mod catalog_pages {
    use semitone_db::catalog;
    use semitone_domain::{
        WorkId,
        catalog::{Headline, Title},
    };

    use super::*;

    async fn work(pool: &PgPool, title: &str) -> WorkId {
        catalog::insert_work(
            pool,
            &Title::parse(title).unwrap(),
            None,
            Headline::Composer,
        )
        .await
        .unwrap()
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn editing_a_work_through_its_page(pool: PgPool) {
        let id = work(&pool, "Goldberg Variations").await;
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;

        // Anonymous visitors read; they get no edit controls.
        let page = body(browser.get(&format!("/work/{id}")).await).await;
        assert!(page.contains("<h1>Goldberg Variations</h1>"));
        assert!(!page.contains("rename_work"));

        register(&mut browser, "editor", "").await;
        let page = body(browser.get(&format!("/work/{id}/edit")).await).await;
        assert!(
            page.contains(r#"value="rename_work""#),
            "signed-in users can edit"
        );

        let path = format!("/work/{id}");
        let saved = browser
            .post_form(
                "/catalog/edit",
                &[
                    ("op", "rename_work"),
                    ("work", &id.to_string()),
                    ("from", "Goldberg Variations"),
                    ("to", "Goldberg Variations, BWV 988"),
                    ("return_to", &path),
                ],
            )
            .await;
        assert_eq!(location(&saved), path);
        let page = body(browser.get(&path).await).await;
        assert!(page.contains("Saved."));
        assert!(page.contains("<h1>Goldberg Variations, BWV 988</h1>"));

        // Submitting the same (now stale) form again conflicts, and says so.
        browser
            .post_form(
                "/catalog/edit",
                &[
                    ("op", "rename_work"),
                    ("work", &id.to_string()),
                    ("from", "Goldberg Variations"),
                    ("to", "Something else"),
                    ("return_to", &path),
                ],
            )
            .await;
        let page = body(browser.get(&path).await).await;
        assert!(page.contains("Someone else changed this in the meantime"));
        assert!(page.contains("<h1>Goldberg Variations, BWV 988</h1>"));

        // The change is in the work's history and in recent changes.
        let history = body(browser.get(&format!("{path}/history")).await).await;
        assert!(
            history
                .contains("Renamed work “Goldberg Variations” to “Goldberg Variations, BWV 988”")
        );
        assert!(history.contains("Revert"));
        assert!(
            body(browser.get("/edit/recent").await)
                .await
                .contains("Goldberg Variations, BWV 988")
        );
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn fixing_track_info_with_pickers(pool: PgPool) {
        use semitone_domain::catalog::PersonName;
        let piece = work(&pool, "Goldberg Variations").await;
        let recording =
            catalog::insert_recording(&pool, piece, &Title::parse("Aria").unwrap(), None)
                .await
                .unwrap();
        let bach = catalog::insert_person(
            &pool,
            &PersonName::parse("Johann Sebastian Bach").unwrap(),
            None,
        )
        .await
        .unwrap();
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        let path = format!("/recording/{recording}/edit");

        // Signed out: the questions and answers, but no controls.
        let page = body(browser.get(&path).await).await;
        assert!(page.contains("Who composed the piece?") && page.contains("Sign in"));
        assert!(!page.contains(r#"hx-get="/pick/"#));

        register(&mut browser, "editor", "").await;
        let page = body(browser.get(&path).await).await;
        assert!(page.contains(r#"hx-get="/pick/artist?field=person""#));

        // Typing a name offers matching artists as choices for the form.
        let found = body(
            browser
                .get("/pick/artist?field=person&person_query=bach")
                .await,
        )
        .await;
        assert!(found.contains(&format!(r#"name="person" value="{bach}""#)));
        assert!(found.contains("Johann Sebastian Bach"));
        let none = body(
            browser
                .get("/pick/artist?field=person&person_query=zzz")
                .await,
        )
        .await;
        assert!(none.contains("No matches"));
        assert_eq!(
            browser.get("/pick/artist?field=bad%20field").await.status(),
            StatusCode::BAD_REQUEST
        );

        // Choosing one and submitting credits the composer.
        let saved = browser
            .post_form(
                "/catalog/edit",
                &[
                    ("op", "add_work_credit"),
                    ("work", &piece.to_string()),
                    ("role", "composer"),
                    ("person_query", "bach"),
                    ("person", &bach.to_string()),
                    ("return_to", &path),
                ],
            )
            .await;
        assert_eq!(location(&saved), path);
        let page = body(browser.get(&path).await).await;
        assert!(page.contains("Saved.") && page.contains(">Johann Sebastian Bach</a>"));

        // Without a choice, unmatched typed text is refused with a hint.
        browser
            .post_form(
                "/catalog/edit",
                &[
                    ("op", "add_work_credit"),
                    ("work", &piece.to_string()),
                    ("role", "composer"),
                    ("person_query", "bach"),
                    ("return_to", &path),
                ],
            )
            .await;
        assert!(
            body(browser.get(&path).await)
                .await
                .contains("Choose one of the suggestions")
        );
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn merged_entries_redirect_and_users_can_only_propose(pool: PgPool) {
        let keep = work(&pool, "Für Elise").await;
        let duplicate = work(&pool, "Fur Elise").await;
        let mut admin = Browser::new(pool.clone(), RegistrationPolicy::Open).await;
        register(&mut admin, "founder", "").await;
        let mut user = Browser::new(pool, RegistrationPolicy::Open).await;
        register(&mut user, "listener", "").await;

        // A regular user's merge form proposes rather than merges.
        let page = body(user.get(&format!("/work/{duplicate}")).await).await;
        assert!(page.contains("Propose merge"));
        user.post_form(
            "/catalog/proposals",
            &[
                ("kind", "work"),
                ("from", &duplicate.to_string()),
                ("into", &format!("/work/{keep}")),
                ("return_to", "/"),
            ],
        )
        .await;
        let merges = body(admin.get("/edit/merges").await).await;
        assert!(merges.contains(&format!("/work/{duplicate}")));

        // The admin accepts it; the duplicate now redirects to the survivor.
        let accept = merges.find("/accept").expect("an accept button");
        let action_start = merges[..accept].rfind("action=\"").unwrap() + "action=\"".len();
        let action = &merges[action_start..accept + "/accept".len()];
        admin.post_form(action, &[]).await;
        let redirect = admin.get(&format!("/work/{duplicate}")).await;
        assert_eq!(redirect.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(location(&redirect), format!("/work/{keep}"));
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn loving_a_work_with_and_without_htmx(pool: PgPool) {
        let id = work(&pool, "Goldberg Variations").await;
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        assert!(
            !body(browser.get(&format!("/work/{id}")).await)
                .await
                .contains("♡ Love"),
            "signed out"
        );
        register(&mut browser, "listener", "").await;
        assert!(
            body(browser.get(&format!("/work/{id}")).await)
                .await
                .contains("♡ Love")
        );

        // htmx swaps the toggle in place.
        let request = browser
            .request("POST", &format!("/love/work/{id}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("sec-fetch-site", "same-origin")
            .header(header::ORIGIN, ORIGIN)
            .header("hx-request", "true")
            .body(Body::from("loved=true"))
            .unwrap();
        let fragment = body(browser.send(request).await).await;
        assert!(
            fragment.contains("♥ Loved") && fragment.contains(r#"value="false""#),
            "{fragment}"
        );
        let profile = body(browser.get("/user/listener").await).await;
        assert!(profile.contains("Loved") && profile.contains("Goldberg Variations"));

        // Without JavaScript the form redirects back to the work.
        let plain = browser
            .post_form(&format!("/love/work/{id}"), &[("loved", "false")])
            .await;
        assert_eq!(plain.status(), StatusCode::SEE_OTHER);
        assert_eq!(plain.headers()[header::LOCATION], format!("/work/{id}"));
        assert!(
            body(browser.get(&format!("/work/{id}")).await)
                .await
                .contains("♡ Love")
        );
        let unknown = browser
            .post_form("/love/work/999999", &[("loved", "true")])
            .await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn tagging_a_work(pool: PgPool) {
        let id = work(&pool, "Moonlight Sonata").await;
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        let anonymous = body(browser.get(&format!("/work/{id}")).await).await;
        assert!(anonymous.contains("No tags yet.") && !anonymous.contains(r#"name="kind""#));
        register(&mut browser, "listener", "").await;

        let htmx = |browser: &Browser, form: &'static str| {
            browser
                .request("POST", &format!("/tags/work/{id}"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("sec-fetch-site", "same-origin")
                .header(header::ORIGIN, ORIGIN)
                .header("hx-request", "true")
                .body(Body::from(form))
                .unwrap()
        };
        let request = htmx(&browser, "name=Sonata&kind=form&vote=up");
        let section = body(browser.send(request).await).await;
        assert!(
            section.starts_with(r#"<section class="card" id="tags">"#),
            "{section}"
        );
        assert!(
            section.contains(r#"<span class="tag-name">sonata</span>"#)
                && section.contains(r#"aria-pressed="true""#)
        );
        let request = htmx(&browser, "name=%3Cb%3E&kind=form&vote=up");
        assert!(
            body(browser.send(request).await)
                .await
                .contains("A tag is 1–40 letters")
        );

        // Plain forms work too.
        let plain = browser
            .post_form(
                &format!("/tags/work/{id}"),
                &[("name", "sonata"), ("vote", "withdraw")],
            )
            .await;
        assert_eq!(plain.status(), StatusCode::SEE_OTHER);
        assert!(
            body(browser.get(&format!("/work/{id}")).await)
                .await
                .contains("No tags yet.")
        );
        let bad = browser
            .post_form(
                &format!("/tags/work/{id}"),
                &[("name", "x"), ("vote", "maybe")],
            )
            .await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        assert!(
            body(bad).await.contains("That form could not be read"),
            "our error page, not the framework's text"
        );
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn browsing_by_tag(pool: PgPool) {
        let sonata = work(&pool, "Moonlight Sonata").await;
        work(&pool, "Winterreise").await;
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        let page = body(browser.get("/browse").await).await;
        assert!(page.contains("Moonlight Sonata") && page.contains("Winterreise"));
        assert!(
            !page.contains(r#"name="heard""#),
            "viewer filters need a viewer"
        );
        register(&mut browser, "listener", "").await;
        browser
            .post_form(
                &format!("/tags/work/{sonata}"),
                &[("name", "sonata"), ("kind", "form"), ("vote", "up")],
            )
            .await;

        let page = body(browser.get("/browse?kind=works&tag=sonata").await).await;
        assert!(
            page.contains(">Moonlight Sonata</a>") && !page.contains(">Winterreise</a>"),
            "{page}"
        );
        assert!(page.contains(r#"value="sonata" checked"#) && page.contains(r#"name="heard""#));
        let artists = body(browser.get("/browse?kind=artists&tag=sonata").await).await;
        assert!(artists.contains("Nothing matches these choices."));
        assert_eq!(
            browser
                .get("/browse?kind=bogus&page=-3&tag=%3C")
                .await
                .status(),
            StatusCode::OK
        );
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn creating_a_work_and_its_movements(pool: PgPool) {
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        assert!(
            !body(browser.get("/browse").await)
                .await
                .contains("Create work"),
            "signed out"
        );
        register(&mut browser, "listener", "").await;
        assert!(
            body(browser.get("/browse").await)
                .await
                .contains("Create work")
        );

        let created = browser
            .post_form(
                "/catalog/works",
                &[
                    ("title", "Winterreise, D. 911"),
                    ("headline", "composer"),
                    ("return_to", "/browse"),
                ],
            )
            .await;
        assert_eq!(created.status(), StatusCode::SEE_OTHER);
        let work = created.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .to_owned();
        let page = body(browser.get(&work).await).await;
        assert!(
            page.contains("Winterreise, D. 911")
                && page.contains("Work created.")
                && page.contains("Who wrote it?")
        );
        // A new work opens on its edit page.
        let work = work.strip_suffix("/edit").unwrap().to_owned();

        let id = work.trim_start_matches("/work/");
        for (position, title) in [("1", "Gute Nacht"), ("2", "Die Wetterfahne")] {
            let added = browser
                .post_form(
                    "/catalog/works",
                    &[
                        ("title", title),
                        ("parent", id),
                        ("position", position),
                        ("return_to", &work),
                    ],
                )
                .await;
            assert_eq!(added.headers()[header::LOCATION], work.as_str());
        }
        let page = body(browser.get(&work).await).await;
        let (first, second) = (
            page.find("Gute Nacht").unwrap(),
            page.find("Die Wetterfahne").unwrap(),
        );
        assert!(first < second, "movements in order");
        assert!(page.contains("Movement added."));
        let edit = body(browser.get(&format!("{work}/edit")).await).await;
        assert!(
            edit.contains(r#"name="position" type="number" min="1" value="3""#),
            "next position suggested"
        );

        let blank = browser
            .post_form(
                "/catalog/works",
                &[("title", " "), ("return_to", "/browse")],
            )
            .await;
        assert_eq!(blank.headers()[header::LOCATION], "/browse");
        assert!(
            body(browser.get("/browse").await)
                .await
                .contains("The “title” field is required.")
        );
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn search_lists_matches(pool: PgPool) {
        let id = work(&pool, "Symphony No. 5 in C Minor").await;
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        let page = body(browser.get("/search?q=symphony").await).await;
        assert!(page.contains(&format!(r#"href="/work/{id}""#)));
        let empty = body(browser.get("/search?q=zzzz").await).await;
        assert!(empty.contains("Nothing matches"));
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn artist_and_recording_pages_render_with_controls(pool: PgPool) {
        use semitone_domain::catalog::{ExternalId, PerformanceRole, PersonName, Provider};
        let w = work(&pool, "Aria").await;
        let recording =
            catalog::insert_recording(&pool, w, &Title::parse("Aria (1981)").unwrap(), None)
                .await
                .unwrap();
        let gould = catalog::find_or_create_person(
            &pool,
            Provider::Spotify,
            &ExternalId::parse("gould").unwrap(),
            &PersonName::parse("Glenn Gould").unwrap(),
        )
        .await
        .unwrap();
        catalog::insert_recording_credit(&pool, recording, gould, PerformanceRole::Primary, 0)
            .await
            .unwrap();

        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        register(&mut browser, "founder", "").await;
        let artist = body(browser.get(&format!("/artist/{gould}")).await).await;
        assert!(artist.contains("<h1>Glenn Gould</h1>"));
        assert!(artist.contains(&format!(r#"href="/recording/{recording}""#)));
        assert!(artist.contains("Merge now"), "admins merge directly");
        assert!(artist.contains(">Lock<"), "admins can lock");

        let page = body(browser.get(&format!("/recording/{recording}")).await).await;
        assert!(page.contains(&format!(r#"Recording of <a href="/work/{w}">Aria</a>"#)));
        let edit = body(browser.get(&format!("/recording/{recording}/edit")).await).await;
        assert!(edit.contains(r#"aria-label="Remove Glenn Gould""#));
        assert_eq!(
            browser.get("/artist/999999").await.status(),
            StatusCode::NOT_FOUND
        );
    }
}

// ---------------------------------------------------------------------------
// ListenBrainz-compatible API
// ---------------------------------------------------------------------------

mod listenbrainz_api {
    use super::*;

    async fn api(
        browser: &mut Browser,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "semitone.test");
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Token {token}"));
        }
        let request = request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = browser.send(request).await;
        let status = response.status();
        (
            status,
            serde_json::from_str(&super::body(response).await).unwrap(),
        )
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn players_submit_listens_with_a_token(pool: PgPool) {
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        register(&mut browser, "listener", "").await;
        browser
            .post_form("/settings/tokens", &[("name", "Navidrome")])
            .await;
        let settings = body(browser.get("/settings").await).await;
        let start = settings.find("smt_").expect("the new token is shown once");
        let token = settings[start..start + 47].to_owned();
        assert!(
            !body(browser.get("/settings").await).await.contains(&token),
            "…and only once"
        );

        let (status, valid) = api(
            &mut browser,
            "GET",
            &format!("/1/validate-token?token={token}"),
            None,
            json!(null),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(valid["valid"], true);
        assert_eq!(valid["user_name"], "listener");

        let listens = json!({
            "listen_type": "import",
            "payload": [
                { "listened_at": 1_700_000_000, "track_metadata": {
                    "artist_name": "Glenn Gould", "track_name": "Aria", "release_name": "Goldberg Variations",
                    "additional_info": { "duration_ms": 184_733 } } },
                { "listened_at": 1_700_000_300, "track_metadata": {
                    "artist_name": "Glenn Gould", "track_name": "Variatio 1",
                    "additional_info": { "duration": 120 } } },
                { "listened_at": 1_700_000_600, "track_metadata": {
                    "artist_name": "Glenn Gould", "track_name": "No length given" } }
            ]
        });
        let (status, ok) = api(
            &mut browser,
            "POST",
            "/1/submit-listens",
            Some(&token),
            listens.clone(),
        )
        .await;
        assert_eq!((status, ok), (StatusCode::OK, json!({ "status": "ok" })));
        // A player retrying the same batch changes nothing.
        api(
            &mut browser,
            "POST",
            "/1/submit-listens",
            Some(&token),
            listens,
        )
        .await;

        let profile = body(browser.get("/user/listener").await).await;
        assert!(profile.contains("5:04"), "3:04.7 + 2:00 listened, once"); // 304.7 s
        assert!(profile.contains("Aria"));
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn listening_history_exports_as_csv_and_json_lines(pool: PgPool) {
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        register(&mut browser, "listener", "").await;
        browser
            .post_form("/settings/tokens", &[("name", "export test")])
            .await;
        let settings = body(browser.get("/settings").await).await;
        let start = settings.find("smt_").unwrap();
        let token = settings[start..start + 47].to_owned();
        let listens = json!({ "listen_type": "import", "payload": [
            { "listened_at": 1_700_000_000, "track_metadata": { "artist_name": "Glenn Gould",
              "track_name": "Goldberg Variations, BWV 988: Aria", "additional_info": { "duration_ms": 184_733 } } },
            { "listened_at": 1_700_000_300, "track_metadata": { "artist_name": "=cmd", "track_name": "Song",
              "additional_info": { "duration_ms": 60_000 } } }
        ]});
        api(
            &mut browser,
            "POST",
            "/1/submit-listens",
            Some(&token),
            listens,
        )
        .await;

        let csv = browser.get("/settings/export/listens.csv").await;
        assert_eq!(
            csv.headers()[header::CONTENT_TYPE],
            "text/csv; charset=utf-8"
        );
        assert!(
            csv.headers()[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .contains("attachment")
        );
        let csv = body(csv).await;
        let lines: Vec<_> = csv.lines().collect();
        assert_eq!(lines.len(), 3, "header + 2 listens");
        assert!(lines[0].starts_with("started_at,ended_at,played_ms"));
        assert!(
            lines[1].contains(",184733,")
                && lines[1].contains("\"Goldberg Variations, BWV 988: Aria\"")
        );
        assert!(
            lines[2].contains(",'=cmd,"),
            "formula-like fields are defused"
        );

        let jsonl = body(browser.get("/settings/export/listens.jsonl").await).await;
        let first: serde_json::Value = serde_json::from_str(jsonl.lines().next().unwrap()).unwrap();
        assert_eq!(first["played_ms"], 184_733);
        assert_eq!(first["origin"], "submitted");
        assert_eq!(first["estimated"], true);
        assert_eq!(
            browser.get("/settings/export/listens.xml").await.status(),
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn performances_are_compared_on_work_pages(pool: PgPool) {
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        register(&mut browser, "listener", "").await;
        browser
            .post_form("/settings/tokens", &[("name", "test")])
            .await;
        let settings = body(browser.get("/settings").await).await;
        let start = settings.find("smt_").unwrap();
        let token = settings[start..start + 47].to_owned();
        let play = |at: i64, title: &str| {
            json!({ "listened_at": at, "track_metadata": {
            "artist_name": "Wilhelm Kempff", "track_name": title, "release_name": "Kempff plays Beethoven",
            "additional_info": { "duration_ms": 300_000 } } })
        };
        let listens = json!({ "listen_type": "import", "payload": [
            play(1_700_000_000, "Piano Sonata No. 14: I. Adagio sostenuto"),
            play(1_700_001_000, "Piano Sonata No. 14: II. Allegretto") ]});
        api(
            &mut browser,
            "POST",
            "/1/submit-listens",
            Some(&token),
            listens,
        )
        .await;

        let search = body(browser.get("/search?q=Piano+Sonata").await).await;
        let at = search.find(r#"href="/work/"#).unwrap() + r#"href="/work/"#.len();
        let id: String = search[at..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let work = body(browser.get(&format!("/work/{id}")).await).await;
        assert!(
            work.contains("<h2>Performances ") && work.contains("2 of 2 movements"),
            "{work}"
        );
        assert!(work.contains("You've heard 2 of 2"));
        let at = work.find(r#"href="/performance/"#).unwrap() + 1;
        let link: String = work[at + 5..].chars().take_while(|c| *c != '"').collect();
        let performance = body(browser.get(&link).await).await;
        assert!(
            performance.contains("Wilhelm Kempff · Kempff plays Beethoven")
                && performance.contains("you've heard 2")
        );
        assert!(performance.contains("Allegretto"));

        let created = browser
            .post_form(
                "/catalog/performances",
                &[("work", &id), ("title", "Schiff, 2005"), ("return_to", "/")],
            )
            .await;
        assert!(
            created.headers()[header::LOCATION]
                .to_str()
                .unwrap()
                .starts_with("/performance/")
        );
        let empty = body(
            browser
                .get(created.headers()[header::LOCATION].to_str().unwrap())
                .await,
        )
        .await;
        assert!(empty.contains("No recordings are grouped here yet."));
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn profiles_and_charts_cover_chosen_days(pool: PgPool) {
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        register(&mut browser, "listener", "").await;
        browser
            .post_form("/settings/tokens", &[("name", "test")])
            .await;
        let settings = body(browser.get("/settings").await).await;
        let start = settings.find("smt_").unwrap();
        let token = settings[start..start + 47].to_owned();
        // 2023-11-14 and 2023-11-20 (UTC).
        let listens = json!({ "listen_type": "import", "payload": [
            { "listened_at": 1_700_000_000, "track_metadata": { "artist_name": "Glenn Gould", "track_name": "Aria",
              "additional_info": { "duration_ms": 180_000 } } },
            { "listened_at": 1_700_500_000, "track_metadata": { "artist_name": "Hilary Hahn", "track_name": "Chaconne",
              "additional_info": { "duration_ms": 900_000 } } } ]});
        api(
            &mut browser,
            "POST",
            "/1/submit-listens",
            Some(&token),
            listens,
        )
        .await;

        let day = body(
            browser
                .get("/user/listener?from=2023-11-14&to=2023-11-14&metric=time")
                .await,
        )
        .await;
        // Recent listens show everything; the rankings only the chosen day.
        let rankings = &day[day.find("Top listening").unwrap()..];
        assert!(
            rankings.contains(">Glenn Gould</a>") && !rankings.contains(">Hilary Hahn</a>"),
            "only the chosen day"
        );
        assert!(day.contains(r#"name="from" value="2023-11-14""#));
        assert!(
            day.contains(
                "href=\"/user/listener?from=2023-11-14&#38;to=2023-11-14&#38;metric=scrobbles\""
            ),
            "metric links keep the days"
        );
        let week = body(browser.get("/charts?from=2023-11-13&to=2023-11-21").await).await;
        assert!(week.contains(">Hilary Hahn<") && week.contains(">Glenn Gould<"));
        // A reversed range is not a range: the rolling default applies.
        let reversed = body(browser.get("/charts?from=2023-11-21&to=2023-11-13").await).await;
        assert!(reversed.contains(r#"aria-current="page">Last 30 days</a>"#));
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn listenbrainz_exports_are_uploaded_from_settings(pool: PgPool) {
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        register(&mut browser, "listener", "").await;
        let settings = body(browser.get("/settings").await).await;
        assert!(
            settings.contains("From ListenBrainz") && !settings.contains("From Last.fm"),
            "Last.fm is not configured"
        );

        let upload = |browser: &Browser, contents: &str| {
            let boundary = "semitone-test-boundary";
            let body = format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"listens.jsonl\"\r\n\
                 Content-Type: application/octet-stream\r\n\r\n{contents}\r\n--{boundary}--\r\n"
            );
            browser
                .request("POST", "/settings/import/listenbrainz")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header("sec-fetch-site", "same-origin")
                .header(header::ORIGIN, ORIGIN)
                .body(Body::from(body))
                .unwrap()
        };
        let listen = r#"{"listened_at": 1700000000, "track_metadata": {"artist_name": "Glenn Gould", "track_name": "Aria", "additional_info": {"duration_ms": 184000}}}"#;
        let request = upload(&browser, listen);
        let started = browser.send(request).await;
        assert_eq!(started.headers()[header::LOCATION], "/settings#import");
        let settings = body(browser.get("/settings").await).await;
        assert!(
            settings.contains("Import started.") && settings.contains("ListenBrainz export"),
            "{settings}"
        );

        let request = upload(&browser, "not an export");
        browser.send(request).await;
        assert!(
            body(browser.get("/settings").await)
                .await
                .contains("That is not a ListenBrainz export")
        );
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn the_api_is_described_by_openapi(pool: PgPool) {
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        let response = browser.get("/1/openapi.json").await;
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let document: serde_json::Value = serde_json::from_str(&body(response).await).unwrap();
        assert!(document["paths"]["/1/submit-listens"]["post"].is_object());
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn tracks_are_unmatched_and_matched_again(pool: PgPool) {
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        register(&mut browser, "listener", "").await;
        browser
            .post_form("/settings/tokens", &[("name", "test")])
            .await;
        let settings = body(browser.get("/settings").await).await;
        let start = settings.find("smt_").unwrap();
        let token = settings[start..start + 47].to_owned();
        let listen = json!({ "listen_type": "single", "payload": [{ "listened_at": 1_700_000_000,
            "track_metadata": { "artist_name": "Glenn Gould", "track_name": "Aria", "additional_info": { "duration_ms": 184_000 } } }] });
        api(
            &mut browser,
            "POST",
            "/1/submit-listens",
            Some(&token),
            listen,
        )
        .await;

        let search = body(browser.get("/search?q=Aria").await).await;
        let at = search.find(r#"href="/recording/"#).unwrap() + r#"href="/recording/"#.len();
        let recording: String = search[at..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let page = body(browser.get(&format!("/recording/{recording}")).await).await;
        assert!(page.contains(r#"value="match_source_track""#));
        let at = page.find(r#"name="track" value=""#).unwrap() + r#"name="track" value=""#.len();
        let track: String = page[at..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();

        let path = format!("/recording/{recording}");
        let fields = |from: &str, to: &str| {
            vec![
                ("op", "match_source_track".to_owned()),
                ("track", track.clone()),
                ("from", from.to_owned()),
                ("to", to.to_owned()),
                ("return_to", path.clone()),
            ]
        };
        let unmatch = fields(&recording, "");
        let pairs: Vec<(&str, &str)> = unmatch.iter().map(|(k, v)| (*k, v.as_str())).collect();
        browser.post_form("/catalog/edit", &pairs).await;
        let unmatched = body(browser.get("/edit/unmatched").await).await;
        assert!(
            unmatched.contains("Aria") && unmatched.contains(">Match</button>"),
            "{unmatched}"
        );

        let rematch = fields("", &recording);
        let pairs: Vec<(&str, &str)> = rematch.iter().map(|(k, v)| (*k, v.as_str())).collect();
        browser.post_form("/catalog/edit", &pairs).await;
        assert!(
            body(browser.get("/edit/unmatched").await)
                .await
                .contains("Every track is matched.")
        );
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn listens_are_linked_and_only_their_owner_deletes_them(pool: PgPool) {
        let other_pool = pool.clone();
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        register(&mut browser, "listener", "").await;
        browser
            .post_form("/settings/tokens", &[("name", "test")])
            .await;
        let settings = body(browser.get("/settings").await).await;
        let start = settings.find("smt_").unwrap();
        let token = settings[start..start + 47].to_owned();
        let listen = json!({ "listen_type": "single", "payload": [{ "listened_at": 1_700_000_000,
            "track_metadata": { "artist_name": "Glenn Gould", "track_name": "Aria", "additional_info": { "duration_ms": 184_000 } } }] });
        api(
            &mut browser,
            "POST",
            "/1/submit-listens",
            Some(&token),
            listen,
        )
        .await;

        let history = body(browser.get("/user/listener/history").await).await;
        assert!(
            history.contains(r#"href="/artist/"#)
                && history.contains(r#"class="row-title" href="/recording/"#)
        );
        assert!(history.contains("Delete this listen") && history.contains("Fix track info"));
        let at = history.find("/listens/").unwrap() + "/listens/".len();
        let id: String = history[at..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();

        // Someone else sees the row, but cannot delete it.
        let mut other = Browser::new(other_pool, RegistrationPolicy::Open).await;
        register(&mut other, "someone", "").await;
        assert!(
            !body(other.get("/user/listener/history").await)
                .await
                .contains("Delete this listen")
        );
        let forbidden = other
            .post_form(&format!("/user/listener/listens/{id}/delete"), &[])
            .await;
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

        let deleted = browser
            .post_form(
                &format!("/user/listener/listens/{id}/delete"),
                &[("return_to", "/user/listener/history")],
            )
            .await;
        assert_eq!(
            deleted.headers()[header::LOCATION],
            "/user/listener/history"
        );
        let history = body(browser.get("/user/listener/history").await).await;
        assert!(history.contains("Listen deleted.") && history.contains("No listens here."));
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn requests_without_a_valid_token_are_refused(pool: PgPool) {
        let mut browser = Browser::new(pool, RegistrationPolicy::Open).await;
        let body = json!({ "listen_type": "playing_now", "payload": [] });
        let (status, error) = api(
            &mut browser,
            "POST",
            "/1/submit-listens",
            None,
            body.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(error["code"], 401);
        let fake = format!("smt_{}", "a".repeat(43));
        let (status, _) = api(&mut browser, "POST", "/1/submit-listens", Some(&fake), body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (_, valid) = api(
            &mut browser,
            "GET",
            &format!("/1/validate-token?token={fake}"),
            None,
            json!(null),
        )
        .await;
        assert_eq!(valid["valid"], false);
    }
}

// ---------------------------------------------------------------------------
// Signing in with an OpenID provider
// ---------------------------------------------------------------------------

mod sso {
    use std::sync::Arc;

    use openidconnect::{
        Audience, EmptyAdditionalClaims, EndUserUsername, IssuerUrl, JsonWebKeyId, Nonce,
        PrivateSigningKey as _, StandardClaims, SubjectIdentifier,
        core::{CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey},
    };
    use semitone_oidc::OidcSettings;
    use semitone_web::SingleSignOn;
    use url::Url;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    use super::*;

    /// A fake OpenID provider that signs in "clara" (subject `sub-1`).
    async fn provider() -> (MockServer, CoreRsaPrivateSigningKey) {
        let server = MockServer::start().await;
        let key = CoreRsaPrivateSigningKey::from_pem(
            include_str!("../../oidc/tests/test-key.pem"),
            Some(JsonWebKeyId::new("k1".into())),
        )
        .unwrap();
        let issuer = server.uri();
        Mock::given(method("GET"))
            .and(path("/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issuer": issuer, "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": format!("{issuer}/token"), "jwks_uri": format!("{issuer}/jwks"),
                "response_types_supported": ["code"], "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["RS256"] })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/jwks"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "keys": [key.as_verification_key()] })),
            )
            .mount(&server)
            .await;
        (server, key)
    }

    async fn browser(pool: PgPool, server: &MockServer) -> Browser {
        let sso = SingleSignOn::new(
            "TestID".into(),
            OidcSettings {
                issuer: Url::parse(&server.uri()).unwrap(),
                client_id: "semitone".into(),
                client_secret: "secret".into(),
                redirect: Url::parse(&format!("{ORIGIN}/login/oidc/callback")).unwrap(),
            },
        );
        Browser::build(pool, RegistrationPolicy::Open, None, Some(Arc::new(sso))).await
    }

    /// Goes to the provider via `start`, and comes back signed in as `sub-1`.
    async fn round_trip(
        browser: &mut Browser,
        server: &MockServer,
        key: &CoreRsaPrivateSigningKey,
        start: Response<Body>,
    ) -> Response<Body> {
        assert_eq!(start.status(), StatusCode::SEE_OTHER);
        let to_provider = Url::parse(start.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        let param = |name: &str| {
            to_provider
                .query_pairs()
                .find(|(k, _)| k == name)
                .unwrap()
                .1
                .into_owned()
        };
        let now = chrono::Utc::now();
        let claims = CoreIdTokenClaims::new(
            IssuerUrl::new(server.uri()).unwrap(),
            vec![Audience::new("semitone".into())],
            now + chrono::Duration::hours(1),
            now,
            StandardClaims::new(SubjectIdentifier::new("sub-1".into()))
                .set_preferred_username(Some(EndUserUsername::new("clara".into()))),
            EmptyAdditionalClaims {},
        )
        .set_nonce(Some(Nonce::new(param("nonce"))));
        let id_token = CoreIdToken::new(
            claims,
            key,
            CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
            None,
            None,
        )
        .unwrap();
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "a", "token_type": "Bearer", "id_token": id_token.to_string() })))
            // Each authorization code is redeemed once.
            .up_to_n_times(1)
            .mount(server)
            .await;
        let callback = format!("/login/oidc/callback?code=c&state={}", param("state"));
        browser.get(&callback).await
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn signing_in_with_a_provider_creates_and_then_reuses_an_account(pool: PgPool) {
        let (server, key) = provider().await;
        let mut browser = browser(pool.clone(), &server).await;
        let login = body(browser.get("/login").await).await;
        assert!(login.contains("Sign in with TestID"));

        let start = browser.get("/login/oidc?next=%2Fcharts").await;
        let back = round_trip(&mut browser, &server, &key, start).await;
        assert_eq!(back.headers()[header::LOCATION], "/charts");
        let settings = body(browser.get("/settings").await).await;
        assert!(
            settings.contains("You can sign in with TestID.")
                && settings.contains("Set a password"),
            "{settings}"
        );
        assert!(
            body(browser.get("/user/clara").await)
                .await
                .contains("clara")
        );

        // Signing in again reaches the same account, not a new one.
        browser.post_form("/logout", &[]).await;
        let start = browser.get("/login/oidc").await;
        let again = round_trip(&mut browser, &server, &key, start).await;
        assert_eq!(again.headers()[header::LOCATION], "/");
        assert_eq!(
            browser.get("/user/clara-2").await.status(),
            StatusCode::NOT_FOUND
        );
        assert!(
            body(browser.get("/settings").await)
                .await
                .contains("You can sign in with TestID.")
        );

        // The only way to sign in cannot be removed…
        browser
            .post_form("/settings/sign-in/unlink", &[("issuer", &server.uri())])
            .await;
        assert!(
            body(browser.get("/settings").await)
                .await
                .contains("Set a password first")
        );
        // …until there is a password.
        browser
            .post_form(
                "/settings/sign-in/password",
                &[
                    ("new_password", "correct horse battery"),
                    ("confirm_password", "correct horse battery"),
                ],
            )
            .await;
        browser
            .post_form("/settings/sign-in/unlink", &[("issuer", &server.uri())])
            .await;
        let settings = body(browser.get("/settings").await).await;
        assert!(
            settings.contains("Unlinked.") && settings.contains("Change password"),
            "{settings}"
        );

        // Without a provider configured, no button is offered.
        let mut plain = Browser::build(pool, RegistrationPolicy::Open, None, None).await;
        assert!(
            !body(plain.get("/login").await)
                .await
                .contains("Sign in with")
        );
    }

    #[sqlx::test(migrator = "semitone_db::MIGRATOR")]
    async fn forged_or_expired_callbacks_are_refused(pool: PgPool) {
        let (server, _key) = provider().await;
        let mut browser = browser(pool, &server).await;
        // No sign-in was started in this session.
        let response = browser
            .get("/login/oidc/callback?code=c&state=forged")
            .await;
        assert_eq!(response.headers()[header::LOCATION], "/login");
        assert!(
            body(browser.get("/login").await)
                .await
                .contains("That sign-in has expired")
        );
        assert_eq!(
            browser.get("/settings").await.status(),
            StatusCode::SEE_OTHER,
            "not signed in"
        );
    }
}
