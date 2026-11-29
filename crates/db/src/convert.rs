//! Conversions between domain values and their column representations.

use semitone_domain::listening::ListeningTime;

use crate::DbError;

/// A listening time as a `millis` column (`bigint`, non-negative).
pub(crate) fn millis(time: ListeningTime) -> i64 {
    // Listening times stay far below i64::MAX milliseconds (292 million years).
    i64::try_from(time.as_millis()).unwrap_or(i64::MAX)
}

/// A `millis` column as a listening time. Negative values are excluded by
/// the `millis` domain, so one here means the data is corrupt.
pub(crate) fn listening_time(millis: i64, entity: &'static str) -> Result<ListeningTime, DbError> {
    u64::try_from(millis)
        .map(ListeningTime::from_millis)
        .map_err(DbError::corrupt(entity))
}
