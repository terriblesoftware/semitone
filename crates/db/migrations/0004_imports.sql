-- Listening history from more than live observation: provenance on every
-- listen, and staged imports of providers' own history exports.

-- listening::ListenOrigin
CREATE TYPE listen_origin AS ENUM ('live', 'history_import', 'submitted', 'gap_fill');

ALTER TABLE listens
    ADD COLUMN origin listen_origin NOT NULL DEFAULT 'live',
    -- Whether `played` is an estimate rather than a measurement.
    ADD COLUMN estimated boolean NOT NULL DEFAULT false;
ALTER TABLE listens ALTER COLUMN origin DROP DEFAULT;

CREATE TYPE import_status AS ENUM ('running', 'done');

-- One uploaded history export. Counters are maintained by the import job.
CREATE TABLE history_imports (
    id           bigint        GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id      bigint        NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    provider     provider      NOT NULL,
    status       import_status NOT NULL DEFAULT 'running',
    entries      integer       NOT NULL CHECK (entries >= 0),
    imported     integer       NOT NULL DEFAULT 0 CHECK (imported >= 0),
    skipped      integer       NOT NULL DEFAULT 0 CHECK (skipped >= 0),
    created_at   timestamptz   NOT NULL DEFAULT now(),
    finished_at  timestamptz,
    CONSTRAINT history_imports_counts_fit CHECK (imported + skipped <= entries),
    CONSTRAINT history_imports_finished_when_done CHECK ((status = 'done') = (finished_at IS NOT NULL))
);
CREATE INDEX history_imports_user_idx ON history_imports (user_id, created_at DESC);

-- The entries of an import, staged until the job has turned them into
-- listens (or skipped them). Deleted once processed.
CREATE TABLE history_import_entries (
    id           bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    import_id    bigint      NOT NULL REFERENCES history_imports (id) ON DELETE CASCADE,
    external_id  external_id NOT NULL,
    ended_at     timestamptz NOT NULL,
    played       millis      NOT NULL
);
CREATE INDEX history_import_entries_import_idx ON history_import_entries (import_id, id);

-- Gap filling from Spotify's recently-played list: how far it has been read
-- (the newest `played_at` processed) and when it last ran.
ALTER TABLE spotify_accounts
    ADD COLUMN recent_cursor timestamptz,
    ADD COLUMN gap_filled_at timestamptz;

-- Listens submitted through the API by other players (ListenBrainz-style).
ALTER TYPE provider ADD VALUE 'submission';

-- Personal API tokens. Only a SHA-256 hash is stored: tokens are 256-bit
-- random secrets, so a fast hash suffices and lookups stay indexed.
CREATE DOMAIN token_name AS text
    CONSTRAINT token_name_format CHECK (
        char_length(VALUE) BETWEEN 1 AND 64 AND VALUE = btrim(VALUE) AND VALUE !~ '[[:cntrl:]]'
    );

CREATE TABLE api_tokens (
    id            bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id       bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name          token_name  NOT NULL,
    token_hash    bytea       NOT NULL CONSTRAINT api_tokens_hash_key UNIQUE CHECK (octet_length(token_hash) = 32),
    created_at    timestamptz NOT NULL DEFAULT now(),
    last_used_at  timestamptz
);
CREATE INDEX api_tokens_user_idx ON api_tokens (user_id);

-- Jellyfin: servers registered by admins (polled with an API key), and the
-- Semitone users who proved, by logging in once, which Jellyfin user they are.
ALTER TYPE provider ADD VALUE 'jellyfin';

CREATE TABLE jellyfin_servers (
    id          bigint        GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name        title         NOT NULL,
    base_url    text          NOT NULL CONSTRAINT jellyfin_servers_url_format CHECK (base_url ~ '^https?://[^[:space:]]+/$'),
    -- Binds the sealed API key to this server (associated data).
    key_handle  uuid          NOT NULL UNIQUE,
    api_key     sealed_secret NOT NULL,
    created_at  timestamptz   NOT NULL DEFAULT now(),
    CONSTRAINT jellyfin_servers_url_key UNIQUE (base_url)
);

CREATE TABLE jellyfin_links (
    user_id           bigint      PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    server_id         bigint      NOT NULL REFERENCES jellyfin_servers (id) ON DELETE CASCADE,
    jellyfin_user_id  external_id NOT NULL,
    jellyfin_username text        NOT NULL,
    linked_at         timestamptz NOT NULL DEFAULT now(),
    -- A Jellyfin account feeds exactly one Semitone account.
    CONSTRAINT jellyfin_links_account_key UNIQUE (server_id, jellyfin_user_id)
);
CREATE INDEX jellyfin_links_server_idx ON jellyfin_links (server_id);
