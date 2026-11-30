-- Shared listening for one recording, work (with its movements) or person
-- (as headliner), reached through indexes from the entity to its source
-- tracks' rollup rows. Pages showing particular entities use these; the
-- *_totals views remain for ranking every entity at once. (The views
-- aggregate everything before filtering: ~50 ms per entity at a million
-- listens, against well under a millisecond here.)
CREATE FUNCTION recording_listening(rid bigint)
RETURNS TABLE (played bigint, scrobbles bigint) LANGUAGE sql STABLE AS $$
    SELECT coalesce(sum(t.played), 0)::bigint, coalesce(sum(t.scrobbles), 0)::bigint
    FROM source_tracks st JOIN source_track_totals t ON t.source_track_id = st.id
    WHERE st.recording_id = rid
$$;

CREATE FUNCTION work_listening(wid bigint)
RETURNS TABLE (played bigint, scrobbles bigint) LANGUAGE sql STABLE AS $$
    SELECT coalesce(sum(t.played), 0)::bigint, coalesce(sum(t.scrobbles), 0)::bigint
    FROM work_ancestors a
    JOIN recordings r ON r.work_id = a.work_id
    JOIN source_tracks st ON st.recording_id = r.id
    JOIN source_track_totals t ON t.source_track_id = st.id
    WHERE a.ancestor_id = wid
$$;

CREATE FUNCTION person_listening(pid bigint)
RETURNS TABLE (played bigint, scrobbles bigint) LANGUAGE sql STABLE AS $$
    SELECT coalesce(sum(t.played), 0)::bigint, coalesce(sum(t.scrobbles), 0)::bigint
    FROM recording_headliners h
    JOIN source_tracks st ON st.recording_id = h.recording_id
    JOIN source_track_totals t ON t.source_track_id = st.id
    WHERE h.person_id = pid
$$;
