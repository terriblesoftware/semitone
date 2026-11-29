-- The shared catalog, provider connections, and listening history.
--
-- As in 0001, domains mirror `semitone-domain` types and constraint names
-- are part of the contract with `semitone-db`.

-- `listens_no_overlap` needs equality operators in a GiST index.
-- (btree_gist is a trusted extension: the database owner may create it.)
CREATE EXTENSION IF NOT EXISTS btree_gist;

-- ---------------------------------------------------------------------------
-- Types
-- ---------------------------------------------------------------------------

-- catalog::Provider
CREATE TYPE provider AS ENUM ('spotify');
-- catalog::Headline
CREATE TYPE headline AS ENUM ('composer', 'performer');
-- catalog::WorkRole
CREATE TYPE work_role AS ENUM ('composer', 'lyricist', 'librettist', 'arranger');
-- catalog::PerformanceRole
CREATE TYPE performance_role AS ENUM ('primary', 'featured', 'soloist', 'conductor', 'ensemble', 'choir');
-- connection::ConnectionStatus
CREATE TYPE connection_status AS ENUM ('active', 'revoked');

-- catalog::Title
CREATE DOMAIN title AS text
    CONSTRAINT title_format CHECK (
        char_length(VALUE) BETWEEN 1 AND 500 AND VALUE = btrim(VALUE) AND VALUE !~ '[[:cntrl:]]'
    );

-- catalog::PersonName
CREATE DOMAIN person_name AS text
    CONSTRAINT person_name_format CHECK (
        char_length(VALUE) BETWEEN 1 AND 300 AND VALUE = btrim(VALUE) AND VALUE !~ '[[:cntrl:]]'
    );

-- catalog::ExternalId
CREATE DOMAIN external_id AS text
    CONSTRAINT external_id_format CHECK (VALUE ~ '^[!-~]{1,255}$');

-- catalog::Isrc
CREATE DOMAIN isrc AS text
    CONSTRAINT isrc_format CHECK (VALUE ~ '^[A-Z]{2}[A-Z0-9]{3}[0-9]{7}$');

-- listening::ListeningTime, in milliseconds
CREATE DOMAIN millis AS bigint
    CONSTRAINT millis_nonnegative CHECK (VALUE >= 0);

-- connection::SealedSecret: nonce (24 bytes) + ciphertext + tag (16 bytes)
CREATE DOMAIN sealed_secret AS bytea
    CONSTRAINT sealed_secret_length CHECK (octet_length(VALUE) > 40);

-- ---------------------------------------------------------------------------
-- Catalog
-- ---------------------------------------------------------------------------

CREATE TABLE persons (
    id          bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name        person_name NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now()
);

-- A person's identity at a provider (e.g. a Spotify artist id).
CREATE TABLE person_links (
    provider     provider    NOT NULL,
    external_id  external_id NOT NULL,
    person_id    bigint      NOT NULL REFERENCES persons (id) ON DELETE CASCADE,
    PRIMARY KEY (provider, external_id)
);
CREATE INDEX person_links_person_idx ON person_links (person_id);

-- A work node: a whole work (parent_id NULL) or a movement of its parent.
CREATE TABLE works (
    id          bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    title       title       NOT NULL,
    parent_id   bigint      REFERENCES works (id) ON DELETE RESTRICT,
    position    integer     CHECK (position > 0),
    headline    headline    NOT NULL DEFAULT 'performer',
    created_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT works_not_own_parent CHECK (parent_id <> id)
);
CREATE INDEX works_parent_idx ON works (parent_id) WHERE parent_id IS NOT NULL;

CREATE TABLE work_credits (
    work_id    bigint    NOT NULL REFERENCES works (id) ON DELETE CASCADE,
    person_id  bigint    NOT NULL REFERENCES persons (id) ON DELETE CASCADE,
    role       work_role NOT NULL,
    ordinal    smallint  NOT NULL DEFAULT 0 CHECK (ordinal >= 0),
    PRIMARY KEY (work_id, person_id, role)
);
CREATE INDEX work_credits_person_idx ON work_credits (person_id);

-- One performance of one work node. Every recording performs a work:
-- "unmatched" lives on source_tracks, never here.
CREATE TABLE recordings (
    id          bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    work_id     bigint      NOT NULL REFERENCES works (id) ON DELETE RESTRICT,
    title       title       NOT NULL,
    duration    millis,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX recordings_work_idx ON recordings (work_id);

CREATE TABLE recording_credits (
    recording_id  bigint           NOT NULL REFERENCES recordings (id) ON DELETE CASCADE,
    person_id     bigint           NOT NULL REFERENCES persons (id) ON DELETE CASCADE,
    role          performance_role NOT NULL,
    ordinal       smallint         NOT NULL DEFAULT 0 CHECK (ordinal >= 0),
    PRIMARY KEY (recording_id, person_id, role)
);
CREATE INDEX recording_credits_person_idx ON recording_credits (person_id);

CREATE TABLE releases (
    id          bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    title       title       NOT NULL,
    image_url   text        CONSTRAINT releases_image_url_https CHECK (image_url ~ '^https://[^[:space:]]+$'),
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE release_links (
    provider     provider    NOT NULL,
    external_id  external_id NOT NULL,
    release_id   bigint      NOT NULL REFERENCES releases (id) ON DELETE CASCADE,
    PRIMARY KEY (provider, external_id)
);

-- A provider's item as Semitone first saw it. `recording_id` is NULL while
-- the item is unmatched; listens point here, so catalog edits and merges
-- never rewrite anyone's history.
CREATE TABLE source_tracks (
    id             bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    provider       provider    NOT NULL,
    external_id    external_id NOT NULL,
    title          title       NOT NULL,
    duration       millis      NOT NULL,
    isrc           isrc,
    release_id     bigint      REFERENCES releases (id) ON DELETE SET NULL,
    recording_id   bigint      REFERENCES recordings (id) ON DELETE SET NULL,
    first_seen_at  timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT source_tracks_provider_key UNIQUE (provider, external_id)
);
CREATE INDEX source_tracks_isrc_idx ON source_tracks (isrc) WHERE isrc IS NOT NULL;
CREATE INDEX source_tracks_recording_idx ON source_tracks (recording_id);

-- The people shown as a recording's "artist": its work's headline role.
-- This view is the single definition of "artist" for every query.
CREATE VIEW recording_headliners AS
SELECT recording_id, person_id, min(ordinal) AS ordinal
FROM (
    SELECT r.id AS recording_id, rc.person_id, rc.ordinal
    FROM recordings r
    JOIN works w ON w.id = r.work_id AND w.headline = 'performer'
    JOIN recording_credits rc ON rc.recording_id = r.id AND rc.role IN ('primary', 'featured')
    UNION ALL
    SELECT r.id, wc.person_id, wc.ordinal
    FROM recordings r
    JOIN works w ON w.id = r.work_id AND w.headline = 'composer'
    JOIN work_credits wc ON wc.work_id = w.id AND wc.role = 'composer'
) AS credited
GROUP BY recording_id, person_id;

-- ---------------------------------------------------------------------------
-- Provider connections
-- ---------------------------------------------------------------------------

CREATE TABLE spotify_accounts (
    user_id            bigint            PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    spotify_user_id    external_id       NOT NULL,
    display_name       text,
    access_token       sealed_secret     NOT NULL,
    refresh_token      sealed_secret     NOT NULL,
    access_expires_at  timestamptz       NOT NULL,
    status             connection_status NOT NULL DEFAULT 'active',
    last_error         text,
    -- The poller's schedule (see semitone-app); claimed with a lease.
    next_poll_at       timestamptz       NOT NULL DEFAULT now(),
    connected_at       timestamptz       NOT NULL DEFAULT now(),
    -- A Spotify account feeds exactly one Semitone account.
    CONSTRAINT spotify_accounts_spotify_user_key UNIQUE (spotify_user_id)
);
CREATE INDEX spotify_accounts_due_idx ON spotify_accounts (next_poll_at) WHERE status = 'active';

-- ---------------------------------------------------------------------------
-- Listening
-- ---------------------------------------------------------------------------

CREATE TABLE listens (
    id               bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id          bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    source_track_id  bigint      NOT NULL REFERENCES source_tracks (id) ON DELETE RESTRICT,
    provider         provider    NOT NULL,
    started_at       timestamptz NOT NULL,
    ended_at         timestamptz NOT NULL,
    played           millis      NOT NULL,
    track_duration   millis      NOT NULL,
    scrobbled        boolean     NOT NULL,
    -- The credited time fits inside the listen's own span.
    CONSTRAINT listens_time_fits CHECK (started_at + played * interval '1 millisecond' <= ended_at),
    -- One provider never reports two things playing at once for a user.
    CONSTRAINT listens_no_overlap EXCLUDE USING gist (
        user_id WITH =, provider WITH =, tstzrange(started_at, ended_at) WITH &&
    )
);
CREATE INDEX listens_user_started_idx ON listens (user_id, started_at DESC);
CREATE INDEX listens_source_track_idx ON listens (source_track_id);

-- The playback engine's state per user and provider: the listen in
-- progress. Persisted so tracking survives restarts; doubles as "now playing".
CREATE TABLE playback_sessions (
    user_id          bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    provider         provider    NOT NULL,
    source_track_id  bigint      NOT NULL REFERENCES source_tracks (id) ON DELETE RESTRICT,
    track_duration   millis      NOT NULL,
    started_at       timestamptz NOT NULL,
    played           millis      NOT NULL,
    position         millis      NOT NULL,
    playing          boolean     NOT NULL,
    observed_at      timestamptz NOT NULL,
    PRIMARY KEY (user_id, provider),
    CONSTRAINT playback_sessions_observed_after_start CHECK (started_at <= observed_at)
);
