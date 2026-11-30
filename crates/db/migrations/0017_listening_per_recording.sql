-- Listening per recording for one user (or everyone sharing) within a
-- time window: the single definition the rankings build on. Aggregating
-- per recording *before* joining headliners and work roots is what keeps
-- rankings fast (measured: an all-time artist ranking 727 ms → ~100 ms).
-- Everyone's all-time listening comes from the maintained rollup.
-- A plain-SQL function, so the planner inlines it and prunes the branch
-- its arguments rule out.
CREATE FUNCTION listening_per_recording(uid bigint, since timestamptz, until timestamptz)
RETURNS TABLE (recording_id bigint, played bigint, scrobbles bigint)
LANGUAGE sql STABLE AS $$
    SELECT st.recording_id, sum(l.played)::bigint, count(*) FILTER (WHERE l.scrobbled)
    FROM listens l
    JOIN source_tracks st ON st.id = l.source_track_id
    WHERE st.recording_id IS NOT NULL
      AND NOT (uid IS NULL AND since IS NULL AND until IS NULL)
      AND (uid IS NULL OR l.user_id = uid)
      AND (uid IS NOT NULL OR l.user_id IN (SELECT id FROM sharing_users))
      AND (since IS NULL OR l.started_at >= since)
      AND (until IS NULL OR l.started_at < until)
    GROUP BY st.recording_id
    UNION ALL
    SELECT recording_id, played, scrobbles FROM recording_totals
    WHERE uid IS NULL AND since IS NULL AND until IS NULL
$$;
