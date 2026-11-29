//! The client against a mocked Spotify.

use semitone_domain::listening::ListeningTime;
use semitone_spotify::{
    AccessToken, AuthorizationCode, ClientId, ClientSecret, Endpoints, OAuthState, PkceVerifier,
    Playback, RefreshToken, Spotify, SpotifyError, UntrackedReason,
};
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, header, header_exists, method, path},
};

const REDIRECT: &str = "https://music.example.org/connections/spotify/callback";

async fn setup() -> (MockServer, Spotify) {
    let server = MockServer::start().await;
    let base = Url::parse(&format!("{}/", server.uri())).unwrap();
    let endpoints = Endpoints::new(base.clone(), base.join("v1/").unwrap()).unwrap();
    let spotify = Spotify::new(
        ClientId::parse("abc123").unwrap(),
        ClientSecret::parse("s3cret").unwrap(),
        Url::parse(REDIRECT).unwrap(),
        endpoints,
    )
    .unwrap();
    (server, spotify)
}

fn token() -> AccessToken {
    AccessToken::new("access-token".into())
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

async fn playing_with(server: &MockServer, template: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path("/v1/me/player/currently-playing"))
        .and(header("authorization", "Bearer access-token"))
        .respond_with(template)
        .mount(server)
        .await;
}

#[tokio::test]
async fn authorization_url_carries_pkce_and_state() {
    let (_server, spotify) = setup().await;
    let state = OAuthState::from_entropy([1; OAuthState::ENTROPY_BYTES]);
    let verifier = PkceVerifier::from_entropy([2; PkceVerifier::ENTROPY_BYTES]);
    let url = spotify.authorization_url(&state, &verifier);
    let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(url.path(), "/authorize");
    assert_eq!(query["client_id"], "abc123");
    assert_eq!(query["redirect_uri"], REDIRECT);
    assert_eq!(query["state"], state.as_str());
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["code_challenge"], verifier.challenge());
    assert!(query["scope"].contains("user-read-currently-playing"));
}

#[tokio::test]
async fn exchanges_codes_with_basic_auth_and_verifier() {
    let (server, spotify) = setup().await;
    let verifier = PkceVerifier::from_entropy([2; PkceVerifier::ENTROPY_BYTES]);
    Mock::given(method("POST"))
        .and(path("/api/token"))
        .and(header("authorization", "Basic YWJjMTIzOnMzY3JldA=="))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains(format!("code_verifier={}", verifier.as_str())))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "new-access", "token_type": "Bearer", "scope": "user-read-currently-playing",
            "expires_in": 3600, "refresh_token": "new-refresh"
        })))
        .mount(&server)
        .await;

    let grant = spotify
        .exchange_code(&AuthorizationCode::parse("the-code").unwrap(), &verifier)
        .await
        .unwrap();
    assert_eq!(grant.access.expose(), "new-access");
    assert_eq!(grant.refresh.unwrap().expose(), "new-refresh");
    assert_eq!(grant.expires_in, time::Duration::hours(1));
}

#[tokio::test]
async fn revoked_refresh_tokens_are_invalid_grants() {
    let (server, spotify) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": "invalid_grant", "error_description": "Refresh token revoked"
        })))
        .mount(&server)
        .await;
    let err = spotify
        .refresh(&RefreshToken::new("old".into()))
        .await
        .unwrap_err();
    assert!(
        matches!(err, SpotifyError::InvalidGrant(ref m) if m == "Refresh token revoked"),
        "{err:?}"
    );
}

#[tokio::test]
async fn parses_a_playing_track_into_domain_types() {
    let (server, spotify) = setup().await;
    playing_with(
        &server,
        ResponseTemplate::new(200)
            .set_body_raw(fixture("currently_playing_track.json"), "application/json"),
    )
    .await;

    let Playback::Track(current) = spotify.currently_playing(&token()).await.unwrap() else {
        panic!("expected a track");
    };
    assert!(current.is_playing);
    assert_eq!(current.progress, ListeningTime::from_millis(61_230));
    let track = current.track;
    assert_eq!(track.id.as_str(), "5uIX4NtMHX5WnwPkXZ6Z5s");
    assert_eq!(track.title.as_str(), "Goldberg Variations, BWV 988: Aria");
    assert_eq!(track.duration, ListeningTime::from_millis(184_733));
    assert_eq!(
        track.isrc.unwrap().as_str(),
        "USSM18100116",
        "ISRCs are normalised"
    );
    // The artist without an id is dropped; order is preserved.
    let names: Vec<_> = track.artists.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["Johann Sebastian Bach", "Glenn Gould"]);
    let album = track.album.unwrap();
    assert_eq!(
        album.image.unwrap().as_str(),
        "https://i.scdn.co/image/large"
    );
}

#[tokio::test]
async fn nothing_episodes_and_local_files_are_distinguished() {
    for (template, expected) in [
        (ResponseTemplate::new(204), Playback::Nothing),
        (
            ResponseTemplate::new(200).set_body_raw(
                fixture("currently_playing_episode.json"),
                "application/json",
            ),
            Playback::Untracked(UntrackedReason::NotAMusicTrack),
        ),
        (
            ResponseTemplate::new(200)
                .set_body_raw(fixture("currently_playing_local.json"), "application/json"),
            Playback::Untracked(UntrackedReason::LocalFile),
        ),
    ] {
        let (server, spotify) = setup().await;
        playing_with(&server, template).await;
        assert_eq!(spotify.currently_playing(&token()).await.unwrap(), expected);
    }
}

/// Recognises the expected classification of a failure.
type Classifier = fn(&SpotifyError) -> bool;

#[tokio::test]
async fn api_failures_are_classified() {
    let cases: [(ResponseTemplate, Classifier); 4] = [
        (ResponseTemplate::new(401), |e| matches!(e, SpotifyError::Unauthorized)),
        (
            ResponseTemplate::new(403).set_body_json(serde_json::json!({
                "error": { "status": 403, "message": "User not registered in the Developer Dashboard" }
            })),
            |e| matches!(e, SpotifyError::Forbidden(m) if m.contains("Developer Dashboard")),
        ),
        (
            ResponseTemplate::new(429).insert_header("retry-after", "7"),
            |e| matches!(e, SpotifyError::RateLimited { retry_after: Some(d) } if *d == time::Duration::seconds(7)),
        ),
        (ResponseTemplate::new(503), |e| matches!(e, SpotifyError::Unavailable(_))),
    ];
    for (template, expected) in cases {
        let (server, spotify) = setup().await;
        playing_with(&server, template).await;
        let err = spotify.currently_playing(&token()).await.unwrap_err();
        assert!(expected(&err), "unexpected classification: {err:?}");
    }
}

#[tokio::test]
async fn fetches_the_current_user() {
    let (server, spotify) = setup().await;
    Mock::given(method("GET"))
        .and(path("/v1/me"))
        .and(header_exists("authorization"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "clara1819", "display_name": "Clara", "account_id": "a1b2c3", "type": "user"
        })))
        .mount(&server)
        .await;
    let user = spotify.current_user(&token()).await.unwrap();
    assert_eq!(user.id.as_str(), "clara1819");
    assert_eq!(user.display_name.as_deref(), Some("Clara"));
}
