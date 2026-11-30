-- Finamp's offline listen log: plays it could not report live, each
-- stamped with when it *stopped*, and naming its Jellyfin item.
ALTER TYPE import_source ADD VALUE 'finamp';
ALTER TABLE history_import_plays
    -- Whether `started_at` is really the end of the play (start = end − duration).
    ADD COLUMN anchored_at_end boolean NOT NULL DEFAULT false,
    ADD COLUMN jellyfin_item external_id;
ALTER TABLE history_import_plays RENAME COLUMN started_at TO played_at;
