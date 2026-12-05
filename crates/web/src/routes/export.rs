//! Exporting one's own listening history, streamed page by page so even a
//! lifetime of listens never sits in memory at once.

use crate::extract::Path;
use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::{StreamExt as _, stream};
use semitone_app::App;
use semitone_domain::{ListenId, account::User, stats::ExportedListen};
use serde_json::json;
use time::format_description::well_known::Rfc3339;

use crate::{WebState, auth::SignedIn, error::WebError};

pub(super) fn routes() -> Router<WebState> {
    Router::new().route("/settings/export/{format}", get(export))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    /// One JSON object per line.
    JsonLines,
    Csv,
}

impl Format {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "listens.jsonl" => Some(Self::JsonLines),
            "listens.csv" => Some(Self::Csv),
            _ => None,
        }
    }

    const fn content_type(self) -> &'static str {
        match self {
            Self::JsonLines => "application/jsonl; charset=utf-8",
            Self::Csv => "text/csv; charset=utf-8",
        }
    }

    fn header(self) -> Option<String> {
        match self {
            Self::JsonLines => None,
            Self::Csv => Some(
                "started_at,ended_at,played_ms,scrobbled,estimated,provider,origin,title,artists,release,work\r\n".into(),
            ),
        }
    }

    fn row(self, listen: &ExportedListen) -> String {
        let time = |t: time::OffsetDateTime| t.format(&Rfc3339).unwrap_or_default();
        match self {
            Self::JsonLines => {
                let mut line = json!({
                    "started_at": time(listen.started_at),
                    "ended_at": time(listen.ended_at),
                    "played_ms": listen.played.as_millis(),
                    "scrobbled": listen.scrobbled,
                    "estimated": listen.estimated,
                    "provider": listen.provider.as_str(),
                    "origin": listen.origin.as_str(),
                    "title": listen.title,
                    "artists": listen.artists,
                    "release": listen.release,
                    "work": listen.work,
                })
                .to_string();
                line.push('\n');
                line
            }
            Self::Csv => {
                let fields = [
                    time(listen.started_at),
                    time(listen.ended_at),
                    listen.played.as_millis().to_string(),
                    listen.scrobbled.to_string(),
                    listen.estimated.to_string(),
                    listen.provider.as_str().to_owned(),
                    listen.origin.as_str().to_owned(),
                    listen.title.clone(),
                    listen.artists.join("; "),
                    listen.release.clone().unwrap_or_default(),
                    listen.work.clone().unwrap_or_default(),
                ];
                let mut row = fields
                    .iter()
                    .map(|f| csv_field(f))
                    .collect::<Vec<_>>()
                    .join(",");
                row.push_str("\r\n");
                row
            }
        }
    }
}

/// RFC 4180 quoting: fields with commas, quotes or line breaks are quoted,
/// with quotes doubled. Fields that a spreadsheet would treat as a formula
/// are prefixed with a quote mark to defuse CSV injection.
fn csv_field(field: &str) -> String {
    let defused = if field.starts_with(['=', '+', '-', '@']) {
        format!("'{field}")
    } else {
        field.to_owned()
    };
    if defused.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", defused.replace('"', "\"\""))
    } else {
        defused
    }
}

/// The stream's position: before the first page, after a given listen, or done.
enum Cursor {
    Start,
    After(ListenId),
    Done,
}

async fn export(
    State(app): State<App>,
    SignedIn(user): SignedIn,
    Path(name): Path<String>,
) -> Result<Response, WebError> {
    let format = Format::parse(&name).ok_or(WebError::NotFound)?;
    let header = format
        .header()
        .map(|h| Ok::<_, std::io::Error>(Bytes::from(h)));
    let pages = stream::unfold(
        (app, user, Cursor::Start),
        move |(app, user, cursor): (App, User, Cursor)| async move {
            let after = match cursor {
                Cursor::Done => return None,
                Cursor::Start => None,
                Cursor::After(id) => Some(id),
            };
            match app.stats().export_page(&user, after).await {
                Ok(page) if page.is_empty() => None,
                Ok(page) => {
                    let next = page.last().map_or(Cursor::Done, |l| Cursor::After(l.id));
                    let chunk: String = page.iter().map(|l| format.row(l)).collect();
                    Some((Ok(Bytes::from(chunk)), (app, user, next)))
                }
                // Ending the stream with an error aborts the download, so a
                // failure can never pass for a complete (but truncated) export.
                Err(err) => {
                    tracing::error!(error = %err, "export failed mid-stream");
                    Some((
                        Err(std::io::Error::other("export failed")),
                        (app, user, Cursor::Done),
                    ))
                }
            }
        },
    );
    let body = Body::from_stream(stream::iter(header).chain(pages));
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(format.content_type()),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_str(&format!("attachment; filename=\"semitone-{name}\""))
                    .unwrap_or(HeaderValue::from_static("attachment")),
            ),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_fields_are_quoted_and_defused() {
        assert_eq!(csv_field("Aria"), "Aria");
        assert_eq!(
            csv_field("Goldberg Variations, BWV 988"),
            "\"Goldberg Variations, BWV 988\""
        );
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("=HYPERLINK(1)"), "'=HYPERLINK(1)");
    }
}
