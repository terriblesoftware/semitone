-- Shared listening per provider track, kept up to date by triggers, so
-- catalog totals no longer aggregate every listen on every page view
-- (measured: ~1 s per work page at a million listens, now milliseconds).
--
-- Only accounts in sharing_users count. Totals are per *source* track, so
-- catalog merges and rematches need no maintenance: they only change
-- which recording a source track belongs to.
CREATE TABLE source_track_totals (
    source_track_id bigint PRIMARY KEY REFERENCES source_tracks (id) ON DELETE CASCADE,
    played          bigint NOT NULL CHECK (played >= 0),
    scrobbles       bigint NOT NULL CHECK (scrobbles >= 0)
);

-- Adds (sign = 1) or removes (sign = -1) one account's whole listening.
-- Removal updates rows that must exist; only addition may insert.
CREATE FUNCTION roll_up_user(uid bigint, sign integer) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    IF sign > 0 THEN
        INSERT INTO source_track_totals AS t (source_track_id, played, scrobbles)
        SELECT source_track_id, sum(played), count(*) FILTER (WHERE scrobbled)
        FROM listens WHERE user_id = uid GROUP BY source_track_id
        ON CONFLICT (source_track_id) DO UPDATE
            SET played = t.played + excluded.played, scrobbles = t.scrobbles + excluded.scrobbles;
    ELSE
        UPDATE source_track_totals t
        SET played = t.played - mine.played, scrobbles = t.scrobbles - mine.scrobbles
        FROM (SELECT source_track_id, sum(played) AS played, count(*) FILTER (WHERE scrobbled) AS scrobbles
              FROM listens WHERE user_id = uid GROUP BY source_track_id) mine
        WHERE t.source_track_id = mine.source_track_id;
    END IF;
END $$;

CREATE FUNCTION listens_roll_up() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF EXISTS (SELECT 1 FROM sharing_users WHERE id = NEW.user_id) THEN
            INSERT INTO source_track_totals AS t (source_track_id, played, scrobbles)
            VALUES (NEW.source_track_id, NEW.played, NEW.scrobbled::int)
            ON CONFLICT (source_track_id) DO UPDATE
                SET played = t.played + excluded.played, scrobbles = t.scrobbles + excluded.scrobbles;
        END IF;
    ELSIF EXISTS (SELECT 1 FROM sharing_users WHERE id = OLD.user_id) THEN
        UPDATE source_track_totals
        SET played = played - OLD.played, scrobbles = scrobbles - OLD.scrobbled::int
        WHERE source_track_id = OLD.source_track_id;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER listens_roll_up AFTER INSERT OR DELETE ON listens
    FOR EACH ROW EXECUTE FUNCTION listens_roll_up();

-- An account starting or stopping to share (privacy, disabling) moves its
-- whole contribution in one statement.
CREATE FUNCTION users_roll_up() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    was boolean := OLD.disabled_at IS NULL AND OLD.profile_visibility <> 'private';
    now_sharing boolean := NEW.disabled_at IS NULL AND NEW.profile_visibility <> 'private';
BEGIN
    IF was AND NOT now_sharing THEN
        PERFORM roll_up_user(NEW.id, -1);
    ELSIF now_sharing AND NOT was THEN
        PERFORM roll_up_user(NEW.id, 1);
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER users_roll_up AFTER UPDATE OF profile_visibility, disabled_at ON users
    FOR EACH ROW EXECUTE FUNCTION users_roll_up();

-- A deleted account's listens are removed by cascade *after* the account
-- row is gone, when the listen trigger can no longer tell whether it
-- shared; so its contribution is removed first, here.
CREATE FUNCTION users_delete_roll_up() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.disabled_at IS NULL AND OLD.profile_visibility <> 'private' THEN
        PERFORM roll_up_user(OLD.id, -1);
    END IF;
    RETURN OLD;
END $$;
CREATE TRIGGER users_delete_roll_up BEFORE DELETE ON users
    FOR EACH ROW EXECUTE FUNCTION users_delete_roll_up();

INSERT INTO source_track_totals (source_track_id, played, scrobbles)
SELECT source_track_id, sum(played), count(*) FILTER (WHERE scrobbled)
FROM listens WHERE user_id IN (SELECT id FROM sharing_users)
GROUP BY source_track_id;

CREATE OR REPLACE VIEW recording_totals AS
SELECT st.recording_id,
       sum(t.played)::bigint AS played,
       sum(t.scrobbles)::bigint AS scrobbles
FROM source_track_totals t
JOIN source_tracks st ON st.id = t.source_track_id
WHERE st.recording_id IS NOT NULL
GROUP BY st.recording_id;
