-- Recordings and works a user loves. Typed tables (not a polymorphic
-- entity column) so every love references a real row. Merges move loves
-- to the surviving entry.
CREATE TABLE loved_recordings (
    user_id      bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    recording_id bigint      NOT NULL REFERENCES recordings (id) ON DELETE CASCADE,
    loved_at     timestamptz NOT NULL,
    PRIMARY KEY (user_id, recording_id)
);
CREATE INDEX loved_recordings_recording_idx ON loved_recordings (recording_id);
CREATE INDEX loved_recordings_recent_idx ON loved_recordings (user_id, loved_at DESC);

CREATE TABLE loved_works (
    user_id   bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    work_id   bigint      NOT NULL REFERENCES works (id) ON DELETE CASCADE,
    loved_at  timestamptz NOT NULL,
    PRIMARY KEY (user_id, work_id)
);
CREATE INDEX loved_works_work_idx ON loved_works (work_id);
CREATE INDEX loved_works_recent_idx ON loved_works (user_id, loved_at DESC);
