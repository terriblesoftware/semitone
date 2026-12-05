//! The client against a mocked MusicBrainz, using responses shaped like the
//! real service's (trimmed from live responses).

use std::time::Instant;

use semitone_domain::catalog::{Isrc, Mbid};
use semitone_musicbrainz::{Contact, MusicBrainz};
use serde_json::json;
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header_regex, method, path, query_param},
};

const ARIA: &str = "6934e59b-e82c-3050-b0cf-70907db1f1a3";
const GOLDBERG: &str = "1d51e560-2a59-4e97-8943-13052b6adc03";
const BACH: &str = "24f1766e-9635-4d58-a4d4-9413f9f98a4c";
const RECORDING: &str = "93036a0a-0513-4d27-b384-4a5d9b674a37";

async fn setup() -> (MockServer, MusicBrainz) {
    let server = MockServer::start().await;
    let base = Url::parse(&format!("{}/ws/2/", server.uri())).unwrap();
    let client =
        MusicBrainz::with_base(&Contact::parse("https://music.example.org").unwrap(), base)
            .unwrap();
    (server, client)
}

fn mbid(s: &str) -> Mbid {
    Mbid::parse(s).unwrap()
}

#[tokio::test]
async fn follows_isrc_to_recording_to_work() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/ws/2/isrc/USSM18100116"))
        .and(query_param("fmt", "json"))
        .and(header_regex("user-agent", r"^Semitone/\S+ \( https://music\.example\.org \)$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "isrc": "USSM18100116",
            "recordings": [{ "id": RECORDING, "title": "Aria", "length": 184_733, "disambiguation": "", "video": false }]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/ws/2/recording/{RECORDING}")))
        .and(query_param("inc", "artist-credits+artist-rels+work-rels"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": RECORDING, "title": "Goldberg-Variationen, BWV 988: Aria",
            "artist-credit": [{ "joinphrase": "", "name": "Glenn Gould",
                                "artist": { "id": "13p5aiq0-0000-0000-0000-000000000000", "name": "Glenn Gould" } },
                              { "joinphrase": "", "name": "Glenn Gould",
                                "artist": { "id": "e6b7a5b1-3d2a-4c3e-9f1a-2b3c4d5e6f70", "name": "Glenn Gould" } }],
            "relations": [{ "type": "performance", "target-type": "work", "direction": "forward",
                            "work": { "id": ARIA, "title": "Goldberg-Variationen, BWV 988: Aria" } }]
        })))
        .mount(&server)
        .await;

    let isrc = Isrc::parse("USSM18100116").unwrap();
    assert_eq!(
        client.recordings_by_isrc(&isrc).await.unwrap(),
        [mbid(RECORDING)]
    );
    let recording = client.recording(mbid(RECORDING)).await.unwrap().unwrap();
    // The malformed artist id is skipped; the valid one is kept.
    assert_eq!(recording.performers.len(), 1);
    assert_eq!(recording.works.len(), 1);
    assert_eq!(recording.works[0].id, mbid(ARIA));
}

#[tokio::test]
async fn reads_composers_and_the_parent_work_of_a_movement() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path(format!("/ws/2/work/{ARIA}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": ARIA, "title": "Goldberg-Variationen, BWV 988: Aria", "type": null,
            "relations": [
                { "type": "composer", "direction": "backward", "target-type": "artist",
                  "artist": { "id": BACH, "name": "Johann Sebastian Bach" } },
                { "type": "parts", "direction": "backward", "target-type": "work", "ordering-key": 1,
                  "work": { "id": GOLDBERG, "title": "Goldberg-Variationen, BWV 988" } },
                { "type": "parts", "direction": "forward", "target-type": "work",
                  "work": { "id": "00000000-0000-0000-0000-000000000001", "title": "Not my parent" } }
            ]
        })))
        .mount(&server)
        .await;

    let work = client.work(mbid(ARIA)).await.unwrap().unwrap();
    assert_eq!(
        work.composers
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>(),
        ["Johann Sebastian Bach"]
    );
    let (parent, position) = work.part_of.unwrap();
    assert_eq!(parent.id, mbid(GOLDBERG));
    assert_eq!(
        position.map(semitone_domain::catalog::Position::get),
        Some(1)
    );
}

#[tokio::test]
async fn songs_credit_writers_as_composers_and_unknowns_are_none() {
    let (server, client) = setup().await;
    let song = "7b2c1ff4-50cc-3456-b3b5-8e17c1bf3475";
    Mock::given(method("GET"))
        .and(path(format!("/ws/2/work/{song}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": song, "title": "Don’t Stop Believin’",
            "relations": [{ "type": "writer", "direction": "backward", "target-type": "artist",
                            "artist": { "id": "88b0ef74-9da8-4998-8e3b-70687575588c", "name": "Steve Perry" } }]
        })))
        .mount(&server)
        .await;
    let work = client.work(mbid(song)).await.unwrap().unwrap();
    assert_eq!(work.composers.len(), 1);
    assert_eq!(work.part_of, None);
    // 404 means "no such entity", not an error.
    assert_eq!(client.work(mbid(GOLDBERG)).await.unwrap(), None);
}

#[tokio::test]
async fn a_busy_musicbrainz_is_retried_after_a_pause() {
    let (server, client) = setup().await;
    // Busy once, then fine.
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/ws/2/work/{ARIA}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": ARIA, "title": "Aria", "relations": []
        })))
        .expect(1)
        .mount(&server)
        .await;
    let started = Instant::now();
    assert!(client.work(mbid(ARIA)).await.unwrap().is_some());
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(2),
        "paused before retrying"
    );
}

#[tokio::test]
async fn a_persistent_503_gives_up_as_transient_after_three_tries() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .expect(3)
        .mount(&server)
        .await;
    let started = Instant::now();
    let err = client.work(mbid(ARIA)).await.unwrap_err();
    assert!(err.is_transient());
    // Pauses of 2 s and 4 s between the three tries.
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(6),
        "{:?}",
        started.elapsed()
    );
}
