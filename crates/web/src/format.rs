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

/// When something happened, relative to `now` while recent ("just now",
/// "12 min ago", "3 h ago", "yesterday"), else as a date on `zone`'s clock.
pub(crate) fn ago(at: OffsetDateTime, now: OffsetDateTime, zone: &TimeZoneName) -> String {
    let elapsed = now - at;
    let minutes = elapsed.whole_minutes();
    let today = zone.local(now);
    let then = zone.local(at);
    let same_day = (today.year, today.month, today.day) == (then.year, then.month, then.day);
    match minutes {
        m if m < 1 => "just now".into(),
        m if m < 60 => format!("{m} min ago"),
        m if m < 24 * 60 && same_day => format!("{} h ago", m / 60),
        m if m < 48 * 60 => {
            let yesterday = zone.local(now - time::Duration::days(1));
            if (yesterday.year, yesterday.month, yesterday.day) == (then.year, then.month, then.day)
            {
                format!("yesterday {:02}:{:02}", then.hour, then.minute)
            } else {
                date_time(at, zone)
            }
        }
        _ => date_time(at, zone),
    }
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

#[cfg(test)]
mod ago_tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn recent_times_read_naturally() {
        let zone = TimeZoneName::utc();
        let now = datetime!(2026-11-30 12:00 UTC);
        assert_eq!(ago(now, now, &zone), "just now");
        assert_eq!(
            ago(datetime!(2026-11-30 11:48 UTC), now, &zone),
            "12 min ago"
        );
        assert_eq!(ago(datetime!(2026-11-30 09:00 UTC), now, &zone), "3 h ago");
        assert_eq!(
            ago(datetime!(2026-11-29 22:15 UTC), now, &zone),
            "yesterday 22:15"
        );
        assert_eq!(
            ago(datetime!(2026-11-20 08:05 UTC), now, &zone),
            "20 Nov 2026, 08:05"
        );
    }
}
