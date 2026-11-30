//! Reading a ListenBrainz listens export: a ZIP of JSON Lines files
//! (`listens/<year>/<month>.jsonl`, one listen per line). Bare `.jsonl`
//! files, and the older single JSON array of listens, are accepted too.
//!
//! Each listen is `{"listened_at": <unix seconds>, "track_metadata":
//! {"artist_name", "track_name", "release_name"?, "additional_info"?:
//! {"duration_ms"? | "duration"?, "recording_mbid"?}, "mbid_mapping"?:
//! {"recording_mbid"?}}}`; anything else is ignored.

use std::io::{Cursor, Read as _};

use semitone_domain::{
    catalog::{Mbid, PersonName, Title},
    listening::{ImportedPlay, ListeningTime, PlayMoment},
};
use serde::Deserialize;
use thiserror::Error;
use time::OffsetDateTime;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum InvalidExport {
    #[error("that is not a ListenBrainz export (a ZIP, .jsonl or .json file of listens)")]
    Unrecognised,
    #[error("the ZIP archive could not be read")]
    BadArchive,
}

/// The listens in one uploaded file. Lines that are not listens are
/// skipped, so one odd entry does not spoil an export.
pub(crate) fn parse(file: &[u8]) -> Result<Vec<ImportedPlay>, InvalidExport> {
    if file.starts_with(b"PK") {
        let mut archive =
            zip::ZipArchive::new(Cursor::new(file)).map_err(|_| InvalidExport::BadArchive)?;
        let mut plays = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive
                .by_index(index)
                .map_err(|_| InvalidExport::BadArchive)?;
            let name = entry
                .name()
                .map_err(|_| InvalidExport::BadArchive)?
                .into_owned();
            let jsonl = std::path::Path::new(&name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"));
            if !(name.starts_with("listens/") && jsonl) {
                continue;
            }
            let mut text = String::new();
            entry
                .read_to_string(&mut text)
                .map_err(|_| InvalidExport::BadArchive)?;
            plays.extend(lines(&text));
        }
        return Ok(plays);
    }
    let text = std::str::from_utf8(file).map_err(|_| InvalidExport::Unrecognised)?;
    if text.trim_start().starts_with('[') {
        let listens: Vec<serde_json::Value> =
            serde_json::from_str(text).map_err(|_| InvalidExport::Unrecognised)?;
        return Ok(listens
            .into_iter()
            .filter_map(|v| serde_json::from_value::<Listen>(v).ok()?.into_play())
            .collect());
    }
    let plays: Vec<_> = lines(text).collect();
    if plays.is_empty() && !text.trim().is_empty() {
        return Err(InvalidExport::Unrecognised);
    }
    Ok(plays)
}

fn lines(text: &str) -> impl Iterator<Item = ImportedPlay> + '_ {
    text.lines()
        .filter_map(|line| serde_json::from_str::<Listen>(line).ok()?.into_play())
}

#[derive(Deserialize)]
struct Listen {
    listened_at: i64,
    track_metadata: Metadata,
}

#[derive(Deserialize)]
struct Metadata {
    artist_name: String,
    track_name: String,
    release_name: Option<String>,
    #[serde(default)]
    additional_info: AdditionalInfo,
    mbid_mapping: Option<Mapping>,
}

#[derive(Deserialize, Default)]
struct AdditionalInfo {
    duration_ms: Option<u64>,
    /// Some clients send whole seconds instead.
    duration: Option<u64>,
    recording_mbid: Option<String>,
}

#[derive(Deserialize)]
struct Mapping {
    recording_mbid: Option<String>,
}

impl Listen {
    fn into_play(self) -> Option<ImportedPlay> {
        let meta = self.track_metadata;
        let info = meta.additional_info;
        let recording = info
            .recording_mbid
            .or(meta.mbid_mapping.and_then(|m| m.recording_mbid))
            .and_then(|m| Mbid::parse(&m).ok());
        Some(ImportedPlay {
            played_at: OffsetDateTime::from_unix_timestamp(self.listened_at).ok()?,
            at: PlayMoment::Start,
            jellyfin_item: None,
            artist: PersonName::parse(&meta.artist_name).ok()?,
            title: Title::parse(&meta.track_name).ok()?,
            release: meta.release_name.and_then(|r| Title::parse(&r).ok()),
            duration: info
                .duration_ms
                .or(info.duration.map(|s| s.saturating_mul(1000)))
                .filter(|&ms| ms > 0)
                .map(ListeningTime::from_millis),
            recording,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    const ARIA: &str = r#"{"listened_at": 1700000000, "inserted_at": 1700000001, "recording_msid": "x", "track_metadata": {"artist_name": "Glenn Gould", "track_name": "Aria", "release_name": "Goldberg Variations", "additional_info": {"duration_ms": 184000}, "mbid_mapping": {"recording_mbid": "0b9b1a8e-4b33-4b1a-8f0b-7a2c45a9e6c1"}}}"#;
    const CHACONNE: &str = r#"{"listened_at": 1700000300, "track_metadata": {"artist_name": "Hilary Hahn", "track_name": "Chaconne"}}"#;

    #[test]
    fn zip_exports_read_every_month() {
        let mut buffer = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buffer);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("user.json", options).unwrap();
            zip.write_all(br#"{"user_id": 1, "username": "clara"}"#)
                .unwrap();
            zip.start_file("listens/2023/11.jsonl", options).unwrap();
            writeln!(zip, "{ARIA}\nnot json\n{CHACONNE}").unwrap();
            zip.start_file("feedback.jsonl", options).unwrap();
            zip.write_all(b"{}\n").unwrap();
            zip.finish().unwrap();
        }
        let plays = parse(buffer.get_ref()).unwrap();
        assert_eq!(plays.len(), 2);
        let aria = &plays[0];
        assert_eq!(aria.duration, Some(ListeningTime::from_secs(184)));
        assert_eq!(
            aria.release.as_ref().map(Title::as_str),
            Some("Goldberg Variations")
        );
        assert!(aria.recording.is_some(), "the mapping's MBID is used");
        assert_eq!(plays[1].duration, None, "no duration given");
    }

    #[test]
    fn json_lines_and_arrays_are_accepted_and_other_files_are_not() {
        assert_eq!(
            parse(format!("{ARIA}\n{CHACONNE}\n").as_bytes())
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            parse(format!("[{ARIA}, {CHACONNE}]").as_bytes())
                .unwrap()
                .len(),
            2
        );
        assert_eq!(parse(b"hello"), Err(InvalidExport::Unrecognised));
        assert_eq!(parse(b"PK\x03\x04garbage"), Err(InvalidExport::BadArchive));
    }
}
