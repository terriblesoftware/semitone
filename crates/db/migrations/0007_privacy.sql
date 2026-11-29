-- Who may see an account's profile, listening and reports. Private
-- listening is also left out of shared views such as charts.
CREATE TYPE profile_visibility AS ENUM ('public', 'members', 'private');
ALTER TABLE users ADD COLUMN profile_visibility profile_visibility NOT NULL DEFAULT 'public';

-- The accounts whose listening appears in shared views (catalog totals,
-- charts): active and not private. The single definition of "shared".
CREATE VIEW sharing_users AS
SELECT id FROM users WHERE disabled_at IS NULL AND profile_visibility <> 'private';

CREATE OR REPLACE VIEW recording_totals AS
SELECT st.recording_id,
       sum(l.played)::bigint AS played,
       count(*) FILTER (WHERE l.scrobbled) AS scrobbles
FROM listens l
JOIN source_tracks st ON st.id = l.source_track_id
WHERE st.recording_id IS NOT NULL
  AND l.user_id IN (SELECT id FROM sharing_users)
GROUP BY st.recording_id;
