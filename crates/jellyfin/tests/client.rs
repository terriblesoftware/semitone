//! The client against a mocked Jellyfin server.

use semitone_domain::listening::ListeningTime;
use semitone_jellyfin::{Jellyfin, JellyfinError, ServerUrl};
use serde_json::json;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header_regex, method, path, query_param},
};

async fn setup() -> (MockServer, Jellyfin) {
    let server = MockServer::start().await;
    // A server mounted under a sub-path, without the trailing slash.
    let jellyfin =
        Jellyfin::new(ServerUrl::parse(&format!("{}/jellyfin", server.uri())).unwrap()).unwrap();
    (server, jellyfin)
}

#[tokio::test]
async fn signs_in_with_the_documented_header() {
    let (server, jellyfin) = setup().await;
    Mock::given(method("POST"))
        .and(path("/jellyfin/Users/AuthenticateByName"))
        .and(header_regex("authorization", r#"^MediaBrowser Client="Semitone", Device="Semitone", DeviceId="semitone-[0-9a-f]{16}", Version="[^"]+"$"#))
        .and(body_json(json!({ "Username": "clara", "Pw": "hunter2" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "User": { "Id": "4f2a9d", "Name": "clara" }, "AccessToken": "not-kept", "ServerId": "s"
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/jellyfin/Users/AuthenticateByName"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;

    let user = jellyfin.sign_in("clara", "hunter2").await.unwrap();
    assert_eq!((user.id.as_str(), user.name.as_str()), ("4f2a9d", "clara"));
    assert!(matches!(
        jellyfin.sign_in("clara", "wrong").await,
        Err(JellyfinError::InvalidCredentials)
    ));
}

#[tokio::test]
async fn reads_music_sessions_and_ignores_the_rest() {
    let (server, jellyfin) = setup().await;
    Mock::given(method("GET"))
        .and(path("/jellyfin/Sessions"))
        .and(query_param("activeWithinSeconds", "600"))
        .and(header_regex("authorization", r#"Token="the-api-key"$"#))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "UserId": "4f2a9d", "UserName": "clara", "Client": "Finamp",
              "NowPlayingItem": { "Id": "item1", "Name": "Aria", "Type": "Audio", "RunTimeTicks": 1_847_330_000_u64,
                                  "Album": "Goldberg Variations", "AlbumId": "album1",
                                  "ArtistItems": [{ "Name": "Glenn Gould", "Id": "artist1" }],
                                  "ProviderIds": { "MusicBrainzRecording": "93036a0a-0513-4d27-b384-4a5d9b674a37", "MusicBrainzTrack": "not-a-recording" } },
              "PlayState": { "PositionTicks": 612_300_000, "IsPaused": false } },
            { "UserId": "other", "NowPlayingItem": { "Id": "film", "Name": "A Film", "Type": "Movie", "RunTimeTicks": 1 } },
            { "UserId": "idle" },
            { "DeviceName": "a session without a user" }
        ])))
        .mount(&server)
        .await;

    let sessions = jellyfin.sessions("the-api-key").await.unwrap();
    assert_eq!(sessions.len(), 3, "sessions without a user are dropped");
    let clara = &sessions[0];
    let playing = clara.playing.as_ref().unwrap();
    assert_eq!(playing.duration, ListeningTime::from_millis(184_733));
    assert_eq!(clara.position, ListeningTime::from_millis(61_230));
    assert_eq!(playing.artists[0].1.as_str(), "Glenn Gould");
    assert_eq!(
        playing.recording.map(|m| m.to_string()).as_deref(),
        Some("93036a0a-0513-4d27-b384-4a5d9b674a37"),
        "the recording MBID, not the release track's"
    );
    assert!(sessions[1].playing.is_none(), "films are not music");
    assert!(sessions[2].playing.is_none());
}

#[tokio::test]
async fn rejected_api_keys_are_reported() {
    let (server, jellyfin) = setup().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    assert!(matches!(
        jellyfin.sessions("bad").await,
        Err(JellyfinError::Unauthorized)
    ));
}
