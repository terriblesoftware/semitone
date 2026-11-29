-- Imports from other scrobblers (ListenBrainz exports, Last.fm history).
-- Their plays name tracks by metadata, not by a provider id, so they are
-- staged in their own table; the import itself records where it came from.
CREATE TYPE import_source AS ENUM ('spotify', 'listenbrainz', 'lastfm');
ALTER TABLE history_imports ADD COLUMN source import_source;
UPDATE history_imports SET source = 'spotify';
ALTER TABLE history_imports ALTER COLUMN source SET NOT NULL;

-- A Last.fm import first fetches the user's history page by page: whose,
-- and the next page to fetch (NULL once every page is staged).
ALTER TABLE history_imports
    ADD COLUMN remote_user text CHECK (char_length(remote_user) BETWEEN 1 AND 64),
    ADD COLUMN next_page integer CHECK (next_page >= 1),
    ADD CONSTRAINT history_imports_pages_need_a_user CHECK (next_page IS NULL OR remote_user IS NOT NULL);

CREATE TABLE history_import_plays (
    id             bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    import_id      bigint      NOT NULL REFERENCES history_imports (id) ON DELETE CASCADE,
    started_at     timestamptz NOT NULL,
    artist         person_name NOT NULL,
    title          title       NOT NULL,
    release        title,
    -- Unknown for most Last.fm scrobbles; resolved when the play is imported.
    duration       millis,
    recording_mbid uuid
);
CREATE INDEX history_import_plays_import_idx ON history_import_plays (import_id, id);
