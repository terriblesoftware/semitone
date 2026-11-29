//! Presentation formatting shared by views.

use semitone_domain::time_zone::TimeZoneName;
use time::{OffsetDateTime, format_description::BorrowedFormatItem, macros::format_description};

const DATE: &[BorrowedFormatItem<'_>] =
    format_description!("[day padding:none] [month repr:short] [year]");

/// A calendar date such as `29 Nov 2026`.
pub(crate) fn date(at: OffsetDateTime) -> String {
    // Formatting a valid date with a static description cannot fail.
    at.format(DATE).unwrap_or_default()
}

/// A date and time such as `29 Nov 2026, 14:03`, on the wall clock of `zone`.
pub(crate) fn date_time(at: OffsetDateTime, zone: &TimeZoneName) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let local = zone.local(at);
    let month = usize::try_from(local.month - 1)
        .ok()
        .and_then(|m| MONTHS.get(m))
        .copied()
        .unwrap_or("?");
    format!(
        "{} {month} {}, {:02}:{:02}",
        local.day, local.year, local.hour, local.minute
    )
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
