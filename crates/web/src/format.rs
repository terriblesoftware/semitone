//! Presentation formatting shared by views.

use time::{OffsetDateTime, format_description::BorrowedFormatItem, macros::format_description};

const DATE: &[BorrowedFormatItem<'_>] =
    format_description!("[day padding:none] [month repr:short] [year]");

/// A calendar date such as `29 Nov 2026`.
pub(crate) fn date(at: OffsetDateTime) -> String {
    // Formatting a valid date with a static description cannot fail.
    at.format(DATE).unwrap_or_default()
}
