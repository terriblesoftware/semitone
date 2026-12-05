//! MusicBrainz enrichment end to end: a queued job, a fake MusicBrainz, and
//! a real database holding what Spotify ingestion produces for
//! "Goldberg Variations, BWV 988: Aria" by "Johann Sebastian Bach, Glenn Gould".

use semitone_app::{App, MusicBrainzContact, MusicBrainzSettings, Registration, Settings};
use semitone_db::{
    Database,
    catalog::{self, NewSourceTrack},
    jobs,
};
use semitone_domain::{
    PersonId, RecordingId, SourceTrackId, WorkId,
    account::{User, Username},
    browse::Lookup,
    catalog::{
        ExternalId, Headline, Isrc, Mbid, PerformanceRole, PersonName, Position, Provider, Title,
        WorkRole,
    },
    credentials::NewPassword,
    edit::{CatalogEdit, EditAuthor, EntityRef},
    listening::ListeningTime,
    registration::RegistrationPolicy,
};
use serde_json::json;
use sqlx::PgPool;
use time::OffsetDateTime;
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

const RECORDING: &str = "93036a0a-0513-4d27-b384-4a5d9b674a37";
const ARIA: &str = "6934e59b-e82c-3050-b0cf-70907db1f1a3";
const GOLDBERG: &str = "1d51e560-2a59-4e97-8943-13052b6adc03";
const BACH: &str = "24f1766e-9635-4d58-a4d4-9413f9f98a4c";
const GOULD: &str = "e6b7a5b1-3d2a-4c3e-9f1a-2b3c4d5e6f70";
const ISRC: &str = "USSM18100116";

/// What ingestion left behind for the Aria track.
struct Ingested {
    whole_work: WorkId,
    movement: WorkId,
    recording: RecordingId,
    track: SourceTrackId,
    bach: PersonId,
}

struct Harness {
    app: App,
    pool: PgPool,
    /// Kept alive for the duration of the test.
    musicbrainz_server: MockServer,
    admin: User,
}

impl Harness {
    async fn new(pool: PgPool) -> Self {
        let musicbrainz = MockServer::start().await;
        let app = App::new(
            Database::from_pool(pool.clone()),
            Settings {
                registration: RegistrationPolicy::Open,
                sealing_key: None,
                spotify: None,
                musicbrainz: Some(MusicBrainzSettings {
                    contact: MusicBrainzContact::parse("https://music.example.org").unwrap(),
                    base: Some(Url::parse(&format!("{}/ws/2/", musicbrainz.uri())).unwrap()),
                }),
                lastfm: None,
            },
        )
        .unwrap();
        let admin = app
            .accounts()
            .register(Registration {
                username: Username::parse("founder").unwrap(),
                email: None,
                credential: semitone_domain::credentials::Credential::Password(
                    NewPassword::new("correct horse battery".into()).unwrap(),
                ),
                invite: None,
            })
            .await
            .unwrap();
        mountmusicbrainz_server(&musicbrainz).await;
        Self {
            app,
            pool,
            musicbrainz_server: musicbrainz,
            admin,
        }
    }

    async fn ingest(&self, spotify_id: &str) -> Ingested {
        self.ingest_as(spotify_id, false).await
    }

    /// Ingests the Aria, identified by ISRC or (with `by_mbid`) by the
    /// MusicBrainz recording the provider named.
    async fn ingest_as(&self, spotify_id: &str, by_mbid: bool) -> Ingested {
        let pool = &self.pool;
        let t = |s: &str| Title::parse(s).unwrap();
        let person = |id: &str, name: &str| {
            let (id, name) = (
                ExternalId::parse(id).unwrap(),
                PersonName::parse(name).unwrap(),
            );
            async move {
                catalog::find_or_create_person(pool, Provider::Spotify, &id, &name)
                    .await
                    .unwrap()
            }
        };
        let bach = person("bach", "Johann Sebastian Bach").await;
        let gould = person("gould", "Glenn Gould").await;
        let whole_work = catalog::insert_work(
            pool,
            &t("Goldberg Variations, BWV 988"),
            None,
            Headline::Performer,
        )
        .await
        .unwrap();
        let movement =
            catalog::insert_movement(pool, whole_work, &t("Aria"), Some(Position::FIRST))
                .await
                .unwrap();
        let recording = catalog::insert_recording(
            pool,
            movement,
            &t("Goldberg Variations, BWV 988: Aria"),
            None,
        )
        .await
        .unwrap();
        for (ordinal, p) in [(0, bach), (1, gould)] {
            catalog::insert_recording_credit(pool, recording, p, PerformanceRole::Primary, ordinal)
                .await
                .unwrap();
        }
        let track = catalog::insert_source_track(
            pool,
            &NewSourceTrack {
                provider: Provider::Spotify,
                external_id: &ExternalId::parse(spotify_id).unwrap(),
                title: &t("Goldberg Variations, BWV 988: Aria"),
                duration: ListeningTime::from_secs(184),
                isrc: (!by_mbid).then(|| Isrc::parse(ISRC).unwrap()).as_ref(),
                recording_mbid: by_mbid.then(|| Mbid::parse(RECORDING).unwrap()),
                release: None,
                recording: Some(recording),
            },
        )
        .await
        .unwrap();
        Ingested {
            whole_work,
            movement,
            recording,
            track,
            bach,
        }
    }

    /// Queues enrichment exactly as ingestion stores it, then runs the worker.
    async fn enrich(&self, track: SourceTrackId) {
        jobs::enqueue(
            &self.pool,
            "enrich.source_track",
            &json!({ "job": "enrich_source_track", "track": track.get() }),
            Some(&format!("enrich.source_track:{track}")),
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap();
        assert!(
            self.app
                .jobs()
                .run_next(OffsetDateTime::now_utc())
                .await
                .unwrap(),
            "a job ran"
        );
    }

    async fn work(&self, id: WorkId) -> semitone_domain::browse::WorkDetails {
        match self.app.catalog().work(id).await.unwrap() {
            Lookup::Found(work) => work,
            other => panic!("{other:?}"),
        }
    }

    async fn performers(&self, recording: RecordingId) -> Vec<String> {
        let Lookup::Found(details) = self.app.catalog().recording(recording).await.unwrap() else {
            panic!("recording exists");
        };
        details.credits.into_iter().map(|c| c.name).collect()
    }
}

async fn mountmusicbrainz_server(server: &MockServer) {
    let respond = |p: String, body: serde_json::Value| {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
    };
    respond(
        format!("/ws/2/isrc/{ISRC}"),
        json!({ "isrc": ISRC, "recordings": [{ "id": RECORDING, "title": "Aria" }] }),
    )
    .mount(server)
    .await;
    respond(
        format!("/ws/2/recording/{RECORDING}"),
        json!({
            "id": RECORDING, "title": "Goldberg-Variationen, BWV 988: Aria",
            // As MusicBrainz's classical guidelines credit it: the composer
            // first, then the performers; who performs is in the relations.
            "artist-credit": [
                { "name": "Johann Sebastian Bach", "artist": { "id": BACH, "name": "Johann Sebastian Bach" } },
                { "name": "Glenn Gould", "artist": { "id": GOULD, "name": "Glenn Gould" } }
            ],
            "relations": [
                { "type": "performance", "target-type": "work", "direction": "forward",
                  "work": { "id": ARIA, "title": "Goldberg-Variationen, BWV 988: Aria" } },
                { "type": "instrument", "target-type": "artist", "direction": "backward",
                  "artist": { "id": GOULD, "name": "Glenn Gould" } }
            ]
        }),
    )
    .mount(server)
    .await;
    respond(
        format!("/ws/2/work/{ARIA}"),
        json!({
            "id": ARIA, "title": "Goldberg-Variationen, BWV 988: Aria",
            "relations": [
                { "type": "composer", "direction": "backward", "target-type": "artist",
                  "artist": { "id": BACH, "name": "Johann Sebastian Bach" } },
                { "type": "parts", "direction": "backward", "target-type": "work", "ordering-key": 1,
                  "work": { "id": GOLDBERG, "title": "Goldberg-Variationen, BWV 988" } }
            ]
        }),
    )
    .mount(server)
    .await;
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn composers_listed_as_artists_become_composers(pool: PgPool) {
    let h = Harness::new(pool).await;
    let ingested = h.ingest("aria").await;
    assert_eq!(
        h.performers(ingested.recording).await,
        ["Johann Sebastian Bach", "Glenn Gould"]
    );

    h.enrich(ingested.track).await;

    // Bach is now the composer of the whole work, which he headlines;
    // Gould remains the only performer.
    let whole = h.work(ingested.whole_work).await;
    assert_eq!(whole.headline, Headline::Composer);
    let composers: Vec<_> = whole
        .credits
        .iter()
        .filter(|c| c.role == WorkRole::Composer)
        .map(|c| c.person)
        .collect();
    assert_eq!(composers, [ingested.bach]);
    assert_eq!(h.performers(ingested.recording).await, ["Glenn Gould"]);
    assert_eq!(whole.recordings[0].artists, ["Johann Sebastian Bach"]);
    // The movement keeps its place, and everything is linked to MusicBrainz.
    let movement = h.work(ingested.movement).await;
    assert_eq!(
        movement.ancestors.first().map(|(id, _)| *id),
        Some(ingested.whole_work)
    );

    // Every change is a MusicBrainz-attributed, revertible edit.
    let history = h.app.catalog().recent_edits().await.unwrap();
    assert!(
        history.iter().all(|e| e.author == EditAuthor::MusicBrainz),
        "{history:#?}"
    );
    let links = history
        .iter()
        .filter(|e| matches!(e.edit, CatalogEdit::LinkMusicBrainz { .. }))
        .count();
    assert_eq!(
        links, 4,
        "recording, movement, whole work and composer linked"
    );
    assert!(history.iter().all(|e| e.revertible));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn enrichment_is_idempotent(pool: PgPool) {
    let h = Harness::new(pool).await;
    let ingested = h.ingest("aria").await;
    h.enrich(ingested.track).await;
    let edits = h.app.catalog().recent_edits().await.unwrap().len();
    h.enrich(ingested.track).await;
    assert_eq!(
        h.app.catalog().recent_edits().await.unwrap().len(),
        edits,
        "nothing more to do"
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn locked_entries_are_left_alone(pool: PgPool) {
    let h = Harness::new(pool).await;
    let ingested = h.ingest("aria").await;
    h.app
        .catalog()
        .edit(
            &h.admin,
            CatalogEdit::SetLocked {
                entity: EntityRef::Work(ingested.whole_work),
                locked: true,
            },
            None,
        )
        .await
        .unwrap();

    h.enrich(ingested.track).await;
    let whole = h.work(ingested.whole_work).await;
    assert_eq!(
        whole.headline,
        Headline::Performer,
        "an editor's lock beats automation"
    );
    assert_eq!(whole.credits, []);
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn duplicate_recordings_are_proposed_for_merging(pool: PgPool) {
    let h = Harness::new(pool).await;
    let first = h.ingest("aria").await;
    h.enrich(first.track).await;

    // The same recording arrives again under another Spotify id and ISRC match.
    let second = h.ingest("aria-reissue").await;
    h.enrich(second.track).await;

    let proposals = h.app.catalog().open_proposals().await.unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(
        proposals[0].author, None,
        "proposed by MusicBrainz, decided by editors"
    );
    assert!(proposals[0].reason.as_deref().unwrap().contains(RECORDING));
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn a_recording_the_provider_names_is_looked_up_directly(pool: PgPool) {
    let h = Harness::new(pool).await;
    let ingested = h.ingest_as("aria", true).await;
    h.enrich(ingested.track).await;
    let whole = h.work(ingested.whole_work).await;
    assert_eq!(
        whole.headline,
        Headline::Composer,
        "enriched as through the ISRC"
    );
    let requests = h.musicbrainz_server.received_requests().await.unwrap();
    assert!(
        requests.iter().all(|r| !r.url.path().contains("/isrc/")),
        "no ISRC lookup was needed"
    );
}

#[sqlx::test(migrator = "semitone_db::MIGRATOR")]
async fn tracks_seen_before_enrichment_are_looked_up_on_request(pool: PgPool) {
    let h = Harness::new(pool).await;
    // Ingested without a lookup queued, as before enrichment was enabled.
    let ingested = h.ingest("aria").await;

    // Only editors may queue lookups for the whole catalog.
    let listener = h
        .app
        .accounts()
        .register(Registration {
            username: Username::parse("listener").unwrap(),
            email: None,
            credential: semitone_domain::credentials::Credential::Password(
                NewPassword::new("correct horse battery".into()).unwrap(),
            ),
            invite: None,
        })
        .await
        .unwrap();
    assert!(h.app.admin().enrich_existing(&listener).await.is_err());

    assert_eq!(
        h.app.admin().enrich_existing(&h.admin).await.unwrap(),
        Some(1)
    );
    // Asking again before the lookup runs queues nothing new.
    h.app.admin().enrich_existing(&h.admin).await.unwrap();
    let now = OffsetDateTime::now_utc();
    assert!(h.app.jobs().run_next(now).await.unwrap(), "the lookup ran");
    assert!(!h.app.jobs().run_next(now).await.unwrap(), "only once");
    assert_eq!(
        h.work(ingested.whole_work).await.headline,
        Headline::Composer
    );

    // Linked now, so there is nothing left to look up.
    assert_eq!(
        h.app.admin().enrich_existing(&h.admin).await.unwrap(),
        Some(0)
    );
}
