//! Presentation formatting shared by views.

use time::{OffsetDateTime, format_description::BorrowedFormatItem, macros::format_description};

const DATE: &[BorrowedFormatItem<'_>] =
    format_description!("[day padding:none] [month repr:short] [year]");
const DATE_TIME: &[BorrowedFormatItem<'_>] =
    format_description!("[day padding:none] [month repr:short] [year], [hour]:[minute]");

/// A calendar date such as `29 Nov 2026`.
pub(crate) fn date(at: OffsetDateTime) -> String {
    // Formatting a valid date with a static description cannot fail.
    at.format(DATE).unwrap_or_default()
}

/// A date and time such as `29 Nov 2026, 14:03` (UTC until per-user time
/// zones arrive).
pub(crate) fn date_time(at: OffsetDateTime) -> String {
    at.to_offset(time::UtcOffset::UTC)
        .format(DATE_TIME)
        .unwrap_or_default()
}

/// Capitalises the first letter. Domain errors read as sentence fragments
/// ("must be at least 8 characters"); the interface shows them as sentences.
pub(crate) fn capitalise(message: &str) -> String {
    let mut chars = message.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A full sentence: capitalised, ending in a period.
pub(crate) fn sentence(message: &str) -> String {
    let capitalised = capitalise(message);
    if capitalised.ends_with(['.', '!', '?']) {
        capitalised
    } else {
        format!("{capitalised}.")
    }
}
