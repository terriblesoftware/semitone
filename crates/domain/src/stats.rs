//! The vocabulary of listening statistics.

use std::{fmt, str::FromStr};

use thiserror::Error;
use time::{Duration, OffsetDateTime};

use crate::{
    PersonId,
    catalog::ImageUrl,
    listening::{ListeningTime, ScrobbleCount},
};

/// A span of time listens are counted in: those that *start* within it.
/// Either bound may be open; when both are set, `from < until`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TimeWindow {
    from: Option<OffsetDateTime>,
    until: Option<OffsetDateTime>,
}

impl TimeWindow {
    /// All of history.
    pub const ALL: Self = Self {
        from: None,
        until: None,
    };

    /// `[from, until)`, if non-empty.
    #[must_use]
    pub fn between(from: OffsetDateTime, until: OffsetDateTime) -> Option<Self> {
        (from < until).then_some(Self {
            from: Some(from),
            until: Some(until),
        })
    }

    /// From `from` onwards.
    #[must_use]
    pub const fn since(from: OffsetDateTime) -> Self {
        Self {
            from: Some(from),
            until: None,
        }
    }

    #[must_use]
    pub const fn from(self) -> Option<OffsetDateTime> {
        self.from
    }

    #[must_use]
    pub const fn until(self) -> Option<OffsetDateTime> {
        self.until
    }
}

/// Whose listening a statistic covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    User(crate::UserId),
    /// Every account that shares its listening: active and not private.
    Everyone,
}

impl Scope {
    #[must_use]
    pub const fn user(self) -> Option<crate::UserId> {
        match self {
            Self::User(user) => Some(user),
            Self::Everyone => None,
        }
    }
}

/// A rolling window of listening history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Period {
    Week,
    #[default]
    Month,
    Year,
    AllTime,
}

impl Period {
    pub const ALL: [Self; 4] = [Self::Week, Self::Month, Self::Year, Self::AllTime];

    /// The window this period covers: from its span before `now` onwards
    /// (open-ended, so a client clock slightly ahead of ours loses nothing).
    #[must_use]
    pub fn window(self, now: OffsetDateTime) -> TimeWindow {
        let span = match self {
            Self::Week => Duration::days(7),
            Self::Month => Duration::days(30),
            Self::Year => Duration::days(365),
            Self::AllTime => return TimeWindow::ALL,
        };
        TimeWindow::since(now - span)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Week => "7d",
            Self::Month => "30d",
            Self::Year => "365d",
            Self::AllTime => "all",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Week => "Last 7 days",
            Self::Month => "Last 30 days",
            Self::Year => "Last 365 days",
            Self::AllTime => "All time",
        }
    }
}

/// A range of calendar days, both ends included: `first <= last`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DateRange {
    first: time::Date,
    last: time::Date,
}

impl DateRange {
    /// The days from `first` to `last`, if `first` is not after `last`.
    #[must_use]
    pub fn new(first: time::Date, last: time::Date) -> Option<Self> {
        (first <= last).then_some(Self { first, last })
    }

    /// Parses `YYYY-MM-DD` ends, as date inputs submit them.
    #[must_use]
    pub fn parse(first: &str, last: &str) -> Option<Self> {
        let format = time::macros::format_description!("[year]-[month]-[day]");
        let date = |s: &str| time::Date::parse(s.trim(), &format).ok();
        Self::new(date(first)?, date(last)?)
    }

    #[must_use]
    pub const fn first(self) -> time::Date {
        self.first
    }

    #[must_use]
    pub const fn last(self) -> time::Date {
        self.last
    }

    /// The instants the days span on `zone`'s wall clock.
    #[must_use]
    pub fn window(self, zone: &crate::time_zone::TimeZoneName) -> TimeWindow {
        let start = zone.start_of(self.first);
        match self.last.next_day() {
            Some(after) => {
                TimeWindow::between(start, zone.start_of(after)).unwrap_or(TimeWindow::ALL)
            }
            // The last representable day: open-ended.
            None => TimeWindow::since(start),
        }
    }
}

/// The span statistics cover: a rolling period ending now, or chosen days.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Span {
    Rolling(Period),
    Days(DateRange),
}

impl From<Period> for Span {
    fn from(period: Period) -> Self {
        Self::Rolling(period)
    }
}

impl Default for Span {
    fn default() -> Self {
        Self::Rolling(Period::default())
    }
}

impl Span {
    /// The window as of `now`; days are read on `zone`'s wall clock.
    #[must_use]
    pub fn window(self, now: OffsetDateTime, zone: &crate::time_zone::TimeZoneName) -> TimeWindow {
        match self {
            Self::Rolling(period) => period.window(now),
            Self::Days(range) => range.window(zone),
        }
    }

    /// The rolling period, if this is one.
    #[must_use]
    pub const fn rolling(self) -> Option<Period> {
        match self {
            Self::Rolling(period) => Some(period),
            Self::Days(_) => None,
        }
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rolling(period) => f.write_str(period.label()),
            Self::Days(range) if range.first == range.last => write!(f, "{}", range.first),
            Self::Days(range) => write!(f, "{} – {}", range.first, range.last),
        }
    }
}

/// What rankings are ordered by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Metric {
    #[default]
    Time,
    Scrobbles,
}

impl Metric {
    pub const ALL: [Self; 2] = [Self::Time, Self::Scrobbles];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Time => "time",
            Self::Scrobbles => "scrobbles",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Time => "Time listened",
            Self::Scrobbles => "Scrobbles",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown value {0:?}")]
pub struct UnknownValue(String);

macro_rules! from_str_via_all {
    ($($t:ty),+) => {$(
        impl FromStr for $t {
            type Err = UnknownValue;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::ALL.into_iter().find(|v| v.as_str() == s).ok_or_else(|| UnknownValue(s.to_owned()))
            }
        }

        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.label())
            }
        }
    )+};
}

from_str_via_all!(Period, Metric);

/// Listening time and scrobbles together: every statistic carries both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Totals {
    pub time: ListeningTime,
    pub scrobbles: ScrobbleCount,
}

impl std::ops::Add for Totals {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self {
            time: self.time + rhs.time,
            scrobbles: self.scrobbles + rhs.scrobbles,
        }
    }
}

// ---------------------------------------------------------------------------
// Read models: what statistics queries return
// ---------------------------------------------------------------------------

/// A ranked entry: the thing, and how much it was listened to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranked<T> {
    pub item: T,
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistEntry {
    pub id: PersonId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitledEntry<Id> {
    pub id: Id,
    pub title: String,
    /// Headline names, in credit order.
    pub artists: Vec<String>,
}

/// One past listen, as shown in a history list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentListen {
    pub id: crate::ListenId,
    pub started_at: OffsetDateTime,
    pub played: ListeningTime,
    pub scrobbled: bool,
    pub title: String,
    /// The recording listened to (absent if its track was unmatched).
    pub recording: Option<crate::RecordingId>,
    /// The headliners, linkable.
    pub artists: Vec<ArtistEntry>,
    /// What the recording performs, if it is matched.
    pub work: Option<ListenedWork>,
    pub release: Option<String>,
    /// The release's cover art, when the provider supplied it.
    pub image: Option<String>,
}

/// The work a listen was of: a whole work, or a movement of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenedWork {
    Whole(WorkRef),
    Movement { movement: WorkRef, of: WorkRef },
}

impl ListenedWork {
    /// The whole work (the movement's, for a movement).
    #[must_use]
    pub fn whole(&self) -> &WorkRef {
        match self {
            Self::Whole(work) | Self::Movement { of: work, .. } => work,
        }
    }
}

/// A work, by id and title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkRef {
    pub id: crate::WorkId,
    pub title: String,
}

/// What a user is listening to right now (their most recent session).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlaying {
    pub title: String,
    pub artists: Vec<String>,
    pub release: Option<String>,
    pub image: Option<ImageUrl>,
    pub position: ListeningTime,
    pub duration: ListeningTime,
    pub playing: bool,
    pub observed_at: OffsetDateTime,
}

/// One listen, as exported to its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedListen {
    pub id: crate::ListenId,
    pub started_at: OffsetDateTime,
    pub ended_at: OffsetDateTime,
    pub played: ListeningTime,
    pub scrobbled: bool,
    pub estimated: bool,
    pub provider: crate::catalog::Provider,
    pub origin: crate::listening::ListenOrigin,
    pub title: String,
    pub artists: Vec<String>,
    pub release: Option<String>,
    pub work: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods_and_metrics_round_trip() {
        for period in Period::ALL {
            assert_eq!(period.as_str().parse(), Ok(period));
        }
        for metric in Metric::ALL {
            assert_eq!(metric.as_str().parse(), Ok(metric));
        }
        assert!("forever".parse::<Period>().is_err());
    }

    #[test]
    fn windows_end_now() {
        let now = OffsetDateTime::UNIX_EPOCH + Duration::days(1000);
        assert_eq!(
            Period::Week.window(now),
            TimeWindow::since(now - Duration::days(7))
        );
        assert_eq!(Period::AllTime.window(now), TimeWindow::ALL);
    }

    #[test]
    fn date_ranges_are_ordered_and_follow_the_zone() {
        use time::macros::{date, datetime};
        assert_eq!(DateRange::parse("2026-03-02", "2026-03-01"), None);
        assert_eq!(DateRange::parse("2026-13-01", "2026-03-01"), None);
        let range = DateRange::parse("2026-07-01", " 2026-07-01").unwrap();
        assert_eq!(
            (range.first(), range.last()),
            (date!(2026 - 07 - 01), date!(2026 - 07 - 01))
        );
        let zone = crate::time_zone::TimeZoneName::parse("Europe/Stockholm").unwrap();
        let window = Span::Days(range).window(OffsetDateTime::UNIX_EPOCH, &zone);
        assert_eq!(window.from(), Some(datetime!(2026-06-30 22:00 UTC)));
        assert_eq!(window.until(), Some(datetime!(2026-07-01 22:00 UTC)));
        assert_eq!(Span::Days(range).to_string(), "2026-07-01");
    }
}
