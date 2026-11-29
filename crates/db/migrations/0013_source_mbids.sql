-- The MusicBrainz recording a provider says an item is (Jellyfin's
-- ProviderIds, submitted recording MBIDs). A hint for enrichment, which
-- links the catalog's recording through the edit history.
ALTER TABLE source_tracks ADD COLUMN recording_mbid uuid;
