-- Catalog curation: work trees, external identities, merges, locks, the
-- edit history, merge proposals, background jobs, and search.

CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- ---------------------------------------------------------------------------
-- Types
-- ---------------------------------------------------------------------------

-- catalog::CatalogNumber, e.g. "BWV 988", "Op. 67", "K. 525"
CREATE DOMAIN catalog_number AS text
    CONSTRAINT catalog_number_format CHECK (
        char_length(VALUE) BETWEEN 1 AND 64 AND VALUE = btrim(VALUE) AND VALUE !~ '[[:cntrl:]]'
    );

-- edit::EntityKind
CREATE TYPE entity_kind AS ENUM ('person', 'work', 'recording', 'release', 'source_track');
-- edit::EditSource
CREATE TYPE edit_source AS ENUM ('user', 'musicbrainz');
-- edit::ProposalStatus
CREATE TYPE proposal_status AS ENUM ('open', 'accepted', 'rejected');

-- ---------------------------------------------------------------------------
-- Identity, redirects and locks on catalog entities
-- ---------------------------------------------------------------------------
-- `mbid`: the MusicBrainz identifier, when known.
-- `merged_into`: set when the entity was merged into another; the row stays
--   as a redirect so old links keep working, and holds no live references.
-- `locked`: only editors may change a locked entity.

ALTER TABLE persons
    ADD COLUMN mbid uuid CONSTRAINT persons_mbid_key UNIQUE,
    ADD COLUMN merged_into bigint REFERENCES persons (id) ON DELETE RESTRICT,
    ADD COLUMN locked boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT persons_not_merged_into_self CHECK (merged_into <> id);

ALTER TABLE works
    ADD COLUMN mbid uuid CONSTRAINT works_mbid_key UNIQUE,
    ADD COLUMN catalog_number catalog_number,
    ADD COLUMN merged_into bigint REFERENCES works (id) ON DELETE RESTRICT,
    ADD COLUMN locked boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT works_not_merged_into_self CHECK (merged_into <> id),
    -- Movements are ordered within their parent; whole works have no position.
    ADD CONSTRAINT works_position_only_for_movements CHECK (parent_id IS NOT NULL OR position IS NULL);

ALTER TABLE recordings
    ADD COLUMN mbid uuid CONSTRAINT recordings_mbid_key UNIQUE,
    ADD COLUMN merged_into bigint REFERENCES recordings (id) ON DELETE RESTRICT,
    ADD COLUMN locked boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT recordings_not_merged_into_self CHECK (merged_into <> id);

ALTER TABLE releases
    ADD COLUMN mbid uuid CONSTRAINT releases_mbid_key UNIQUE,
    ADD COLUMN merged_into bigint REFERENCES releases (id) ON DELETE RESTRICT,
    ADD CONSTRAINT releases_not_merged_into_self CHECK (merged_into <> id);

-- ---------------------------------------------------------------------------
-- The work tree
-- ---------------------------------------------------------------------------
-- `work_ancestors` is the closure of `works.parent_id`: one row per
-- (work, ancestor) pair, including each work as its own ancestor at depth 0.
-- Triggers keep it exact, and refuse parent changes that would form a cycle,
-- so "a work and all its movements" is always a single indexed join.

CREATE TABLE work_ancestors (
    work_id      bigint   NOT NULL REFERENCES works (id) ON DELETE CASCADE,
    ancestor_id  bigint   NOT NULL REFERENCES works (id) ON DELETE CASCADE,
    depth        smallint NOT NULL CHECK (depth >= 0),
    PRIMARY KEY (work_id, ancestor_id),
    CONSTRAINT work_ancestors_self_at_depth_zero CHECK ((depth = 0) = (work_id = ancestor_id))
);
CREATE INDEX work_ancestors_ancestor_idx ON work_ancestors (ancestor_id, depth);

CREATE FUNCTION work_tree_insert() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO work_ancestors (work_id, ancestor_id, depth) VALUES (NEW.id, NEW.id, 0);
    IF NEW.parent_id IS NOT NULL THEN
        INSERT INTO work_ancestors (work_id, ancestor_id, depth)
        SELECT NEW.id, ancestor_id, depth + 1 FROM work_ancestors WHERE work_id = NEW.parent_id;
    END IF;
    RETURN NULL;
END $$;

CREATE FUNCTION work_tree_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.parent_id IS NOT NULL AND EXISTS (
        SELECT 1 FROM work_ancestors WHERE work_id = NEW.parent_id AND ancestor_id = NEW.id
    ) THEN
        RAISE EXCEPTION 'work % cannot become part of its own descendant %', NEW.id, NEW.parent_id
            USING ERRCODE = 'check_violation', CONSTRAINT = 'works_no_cycles';
    END IF;
    RETURN NEW;
END $$;

CREATE FUNCTION work_tree_move() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- Detach the moved subtree from its old (strict) ancestors...
    DELETE FROM work_ancestors AS link
    USING work_ancestors AS sub
    WHERE sub.ancestor_id = NEW.id
      AND link.work_id = sub.work_id
      AND link.ancestor_id IN (
          SELECT ancestor_id FROM work_ancestors WHERE work_id = NEW.id AND ancestor_id <> NEW.id
      );
    -- ...and attach it below the new parent's ancestors.
    IF NEW.parent_id IS NOT NULL THEN
        INSERT INTO work_ancestors (work_id, ancestor_id, depth)
        SELECT sub.work_id, above.ancestor_id, sub.depth + above.depth + 1
        FROM work_ancestors AS sub
        CROSS JOIN work_ancestors AS above
        WHERE sub.ancestor_id = NEW.id AND above.work_id = NEW.parent_id;
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER works_tree_insert AFTER INSERT ON works
    FOR EACH ROW EXECUTE FUNCTION work_tree_insert();
CREATE TRIGGER works_tree_guard BEFORE UPDATE OF parent_id ON works
    FOR EACH ROW WHEN (NEW.parent_id IS DISTINCT FROM OLD.parent_id)
    EXECUTE FUNCTION work_tree_guard();
CREATE TRIGGER works_tree_move AFTER UPDATE OF parent_id ON works
    FOR EACH ROW WHEN (NEW.parent_id IS DISTINCT FROM OLD.parent_id)
    EXECUTE FUNCTION work_tree_move();

-- Backfill the closure for works created before this migration.
INSERT INTO work_ancestors (work_id, ancestor_id, depth)
WITH RECURSIVE chain (work_id, ancestor_id, depth) AS (
    SELECT id, id, 0 FROM works
    UNION ALL
    SELECT chain.work_id, w.parent_id, chain.depth + 1
    FROM chain JOIN works w ON w.id = chain.ancestor_id
    WHERE w.parent_id IS NOT NULL
)
SELECT work_id, ancestor_id, depth FROM chain;

-- Each work's root: the whole work it belongs to (itself, for whole works).
CREATE VIEW work_roots AS
SELECT a.work_id, a.ancestor_id AS root_id
FROM work_ancestors a
JOIN works root ON root.id = a.ancestor_id AND root.parent_id IS NULL;

-- "Artist" now follows the *root* work's headline, and composers credited
-- on any ancestor (the whole work) count for each of its movements.
CREATE OR REPLACE VIEW recording_headliners AS
SELECT recording_id, person_id, min(ordinal) AS ordinal
FROM (
    SELECT r.id AS recording_id, rc.person_id, rc.ordinal
    FROM recordings r
    JOIN work_roots wr ON wr.work_id = r.work_id
    JOIN works root ON root.id = wr.root_id AND root.headline = 'performer'
    JOIN recording_credits rc ON rc.recording_id = r.id AND rc.role IN ('primary', 'featured')
    UNION ALL
    SELECT r.id, wc.person_id, wc.ordinal
    FROM recordings r
    JOIN work_roots wr ON wr.work_id = r.work_id
    JOIN works root ON root.id = wr.root_id AND root.headline = 'composer'
    JOIN work_ancestors wa ON wa.work_id = r.work_id
    JOIN work_credits wc ON wc.work_id = wa.ancestor_id AND wc.role = 'composer'
) AS credited
GROUP BY recording_id, person_id;

-- ---------------------------------------------------------------------------
-- Edit history
-- ---------------------------------------------------------------------------
-- Every catalog change is an edit: a typed operation (JSON, see
-- semitone-domain `edit::CatalogEdit`) plus the inverse that undoes it.

CREATE TABLE edits (
    id           bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source       edit_source NOT NULL,
    -- The editing user; NULL for automated sources, or if the user was deleted.
    actor_id     bigint      REFERENCES users (id) ON DELETE SET NULL,
    operation    jsonb       NOT NULL,
    -- NULL when the edit cannot be undone automatically.
    inverse      jsonb,
    summary      text        NOT NULL CHECK (char_length(summary) BETWEEN 1 AND 500),
    reason       text        CHECK (char_length(reason) <= 1000),
    reverts      bigint      CONSTRAINT edits_reverts_key UNIQUE REFERENCES edits (id),
    created_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT edits_automated_have_no_actor CHECK (source = 'user' OR actor_id IS NULL),
    CONSTRAINT edits_do_not_revert_themselves CHECK (reverts <> id)
);
CREATE INDEX edits_created_idx ON edits (created_at DESC);
CREATE INDEX edits_actor_idx ON edits (actor_id, created_at DESC) WHERE actor_id IS NOT NULL;

-- Which entities each edit touched, for per-entity history.
CREATE TABLE edit_entities (
    edit_id      bigint      NOT NULL REFERENCES edits (id) ON DELETE CASCADE,
    entity_kind  entity_kind NOT NULL,
    entity_id    bigint      NOT NULL,
    PRIMARY KEY (edit_id, entity_kind, entity_id)
);
CREATE INDEX edit_entities_entity_idx ON edit_entities (entity_kind, entity_id, edit_id DESC);

-- ---------------------------------------------------------------------------
-- Merge proposals (any user proposes; editors decide)
-- ---------------------------------------------------------------------------

CREATE TABLE merge_proposals (
    id           bigint          GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    entity_kind  entity_kind     NOT NULL CHECK (entity_kind IN ('person', 'work', 'recording')),
    source_id    bigint          NOT NULL,
    target_id    bigint          NOT NULL,
    author_id    bigint          REFERENCES users (id) ON DELETE SET NULL,
    reason       text            CHECK (char_length(reason) <= 1000),
    status       proposal_status NOT NULL DEFAULT 'open',
    reviewer_id  bigint          REFERENCES users (id) ON DELETE SET NULL,
    edit_id      bigint          REFERENCES edits (id),
    created_at   timestamptz     NOT NULL DEFAULT now(),
    resolved_at  timestamptz,
    CONSTRAINT merge_proposals_distinct CHECK (source_id <> target_id),
    CONSTRAINT merge_proposals_resolution_complete CHECK ((status = 'open') = (resolved_at IS NULL)),
    CONSTRAINT merge_proposals_accepted_have_edit CHECK ((status = 'accepted') = (edit_id IS NOT NULL))
);
CREATE UNIQUE INDEX merge_proposals_open_key
    ON merge_proposals (entity_kind, source_id, target_id) WHERE status = 'open';

-- ---------------------------------------------------------------------------
-- Background jobs
-- ---------------------------------------------------------------------------
-- A small durable queue: workers claim due jobs with FOR UPDATE SKIP LOCKED
-- and a lease, so crashes only delay work. `dedupe_key` keeps at most one
-- pending job per subject (e.g. one enrichment per source track).

CREATE TABLE jobs (
    id            bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind          text        NOT NULL CHECK (kind ~ '^[a-z][a-z0-9_.]{0,63}$'),
    payload       jsonb       NOT NULL,
    dedupe_key    text        CONSTRAINT jobs_dedupe_key UNIQUE,
    run_at        timestamptz NOT NULL DEFAULT now(),
    attempts      integer     NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_error    text,
    created_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX jobs_due_idx ON jobs (run_at);

-- ---------------------------------------------------------------------------
-- Search
-- ---------------------------------------------------------------------------

CREATE INDEX persons_name_trgm_idx ON persons USING gin ((name::text) gin_trgm_ops) WHERE merged_into IS NULL;
CREATE INDEX works_title_trgm_idx ON works USING gin ((title::text) gin_trgm_ops) WHERE merged_into IS NULL;
CREATE INDEX recordings_title_trgm_idx ON recordings USING gin ((title::text) gin_trgm_ops) WHERE merged_into IS NULL;

-- ---------------------------------------------------------------------------
-- Global listening totals (all users), defined once for every catalog page
-- ---------------------------------------------------------------------------
-- Lookups by id push down through the GROUP BY, so these stay indexed.

CREATE VIEW recording_totals AS
SELECT st.recording_id,
       sum(l.played)::bigint AS played,
       count(*) FILTER (WHERE l.scrobbled) AS scrobbles
FROM listens l
JOIN source_tracks st ON st.id = l.source_track_id
WHERE st.recording_id IS NOT NULL
GROUP BY st.recording_id;

-- A work's totals include every movement within it.
CREATE VIEW work_totals AS
SELECT wa.ancestor_id AS work_id,
       sum(rt.played)::bigint AS played,
       sum(rt.scrobbles)::bigint AS scrobbles
FROM recording_totals rt
JOIN recordings r ON r.id = rt.recording_id
JOIN work_ancestors wa ON wa.work_id = r.work_id
GROUP BY wa.ancestor_id;

-- A person's totals: everything they headline.
CREATE VIEW person_totals AS
SELECT h.person_id,
       sum(rt.played)::bigint AS played,
       sum(rt.scrobbles)::bigint AS scrobbles
FROM recording_totals rt
JOIN recording_headliners h ON h.recording_id = rt.recording_id
GROUP BY h.person_id;
