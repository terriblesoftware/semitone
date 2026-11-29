//! Spotify's "Extended streaming history" export
//! (`Streaming_History_Audio_*.json`): one record per stream, with the exact
//! milliseconds played.

use semitone_domain::{catalog::ExternalId, listening::ListeningTime};
use serde::Deserialize;
use thiserror::Error;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// One stream of a track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub track: ExternalId,
    /// When the stream ended (Spotify's `ts`).
    pub ended_at: OffsetDateTime,
    pub played: ListeningTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("not a Spotify streaming history file: {0}")]
pub struct InvalidHistory(String);

#[derive(Deserialize)]
struct Row {
    ts: String,
    ms_played: u64,
    spotify_track_uri: Option<String>,
}

/// Parses one export file. Podcast episodes, audiobooks and local files have
/// no track URI and are left out; any other malformed record rejects the
/// file, since it would mean this is not the format we think it is.
pub fn parse_history(json: &[u8]) -> Result<Vec<HistoryEntry>, InvalidHistory> {
    let rows: Vec<Row> = serde_json::from_slice(json).map_err(|e| InvalidHistory(e.to_string()))?;
    rows.into_iter()
        .filter_map(|row| {
            let id = row
                .spotify_track_uri?
                .strip_prefix("spotify:track:")
                .map(str::to_owned)?;
            Some((id, row.ts, row.ms_played))
        })
        .map(|(id, ts, ms)| {
            Ok(HistoryEntry {
                track: ExternalId::parse(&id)
                    .map_err(|_| InvalidHistory(format!("bad track id {id:?}")))?,
                ended_at: OffsetDateTime::parse(&ts, &Rfc3339)
                    .map_err(|_| InvalidHistory(format!("bad timestamp {ts:?}")))?,
                played: ListeningTime::from_millis(ms),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tracks_and_skips_episodes() {
        let json = br#"[
            {"ts":"2023-04-01T12:00:00Z","platform":"linux","ms_played":184733,"conn_country":"SE",
             "master_metadata_track_name":"Aria","master_metadata_album_artist_name":"Glenn Gould",
             "master_metadata_album_album_name":"Goldberg","spotify_track_uri":"spotify:track:5uIX4NtMHX5WnwPkXZ6Z5s",
             "episode_name":null,"reason_start":"trackdone","reason_end":"trackdone","shuffle":false,"skipped":false},
            {"ts":"2023-04-01T13:00:00Z","ms_played":60000,"spotify_track_uri":null,
             "episode_name":"A podcast","spotify_episode_uri":"spotify:episode:xyz"}
        ]"#;
        let entries = parse_history(json).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].track.as_str(), "5uIX4NtMHX5WnwPkXZ6Z5s");
        assert_eq!(entries[0].played, ListeningTime::from_millis(184_733));
        assert_eq!(entries[0].ended_at.unix_timestamp(), 1_680_350_400);
    }

    #[test]
    fn rejects_other_files() {
        assert!(parse_history(b"{}").is_err());
        assert!(
            parse_history(
                br#"[{"ts":"yesterday","ms_played":1,"spotify_track_uri":"spotify:track:a"}]"#
            )
            .is_err()
        );
        assert_eq!(parse_history(b"[]").unwrap(), []);
    }
}
