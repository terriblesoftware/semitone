//! Reading Finamp's offline listen log (`listens.json`, shared from the
//! app): one JSON object per line, written when a play could not be
//! reported to Jellyfin live.
//!
//! Each entry is `{"timestamp": <unix seconds when playback stopped>,
//! "item_id", "title", "artist", "album", "track_mbid", "user_id",
//! "device"}` (Finamp's `OfflineListenLogHelper`). `track_mbid` is a
//! MusicBrainz *release track*, not a recording, so it is not used; plays
//! are matched through their Jellyfin item, or by metadata.

use semitone_domain::{
    catalog::{ExternalId, PersonName, Title},
    listening::{ImportedPlay, PlayMoment},
};
use serde::Deserialize;
use time::OffsetDateTime;

use super::listenbrainz::InvalidExport;

#[derive(Deserialize)]
struct Entry {
    timestamp: i64,
    item_id: Option<String>,
    title: String,
    artist: Option<String>,
    album: Option<String>,
}

/// The plays in a Finamp log. Lines that are not entries are skipped.
pub(crate) fn parse(file: &[u8]) -> Result<Vec<ImportedPlay>, InvalidExport> {
    let text = std::str::from_utf8(file).map_err(|_| InvalidExport::Unrecognised)?;
    let plays: Vec<_> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Entry>(line).ok())
        .filter_map(|entry| {
            Some(ImportedPlay {
                played_at: OffsetDateTime::from_unix_timestamp(entry.timestamp).ok()?,
                at: PlayMoment::End,
                jellyfin_item: entry
                    .item_id
                    .as_deref()
                    .and_then(|id| ExternalId::parse(id).ok()),
                // Finamp logs the album artist; without one, the track
                // cannot be named, but may still match by its item.
                artist: PersonName::parse(entry.artist.as_deref().unwrap_or("Unknown artist"))
                    .ok()?,
                title: Title::parse(&entry.title).ok()?,
                release: entry.album.and_then(|a| Title::parse(&a).ok()),
                duration: None,
                recording: None,
            })
        })
        .collect();
    if plays.is_empty() && !text.trim().is_empty() {
        return Err(InvalidExport::Unrecognised);
    }
    Ok(plays)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finamp_logs_are_read_line_by_line() {
        let log = concat!(
            r#"{"timestamp":1700000184,"item_id":"7d9a3c","title":"Aria","artist":"Glenn Gould","album":"Goldberg Variations","track_mbid":"x","user_id":"u","device":{"name":"Pixel","id":"d"}}"#,
            "\n",
            r#"{"timestamp":1700000300,"item_id":null,"title":"Chaconne","artist":null,"album":null,"track_mbid":null,"user_id":"u","device":{"name":null,"id":null}}"#,
            "\n"
        );
        let plays = parse(log.as_bytes()).unwrap();
        assert_eq!(plays.len(), 2);
        assert_eq!(plays[0].at, PlayMoment::End);
        assert_eq!(
            plays[0].jellyfin_item.as_ref().map(ExternalId::as_str),
            Some("7d9a3c")
        );
        assert_eq!(
            plays[0].release.as_ref().map(Title::as_str),
            Some("Goldberg Variations")
        );
        assert_eq!(plays[1].artist.as_str(), "Unknown artist");
        assert_eq!(parse(b"[not a log]"), Err(InvalidExport::Unrecognised));
    }
}
