//! Listening reports: calendar weeks, months and years on the owner's
//! wall clock, and the figures derived from their days.

use std::fmt;

use time::{Date, Month, Weekday};

use crate::listening::ListeningTime;

use crate::{
    stats::{ArtistEntry, Ranked, TimeWindow, Totals},
    time_zone::TimeZoneName,
};

/// The length of a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReportKind {
    /// A Monday-to-Sunday week (ISO 8601).
    Week,
    Month,
    Year,
}

impl ReportKind {
    pub const ALL: [Self; 3] = [Self::Week, Self::Month, Self::Year];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Week => "week",
            Self::Month => "month",
            Self::Year => "year",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Week => "Weekly",
            Self::Month => "Monthly",
            Self::Year => "Yearly",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == name)
    }
}

/// One calendar week, month or year. Invariant: `start` is the period's
/// first day (a Monday, the 1st, or 1 January), so every period has exactly
/// one representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReportPeriod {
    kind: ReportKind,
    start: Date,
}

impl ReportPeriod {
    /// The period of `kind` that `day` falls in.
    #[must_use]
    pub fn containing(kind: ReportKind, day: Date) -> Self {
        let start = match kind {
            ReportKind::Week => day
                .checked_sub(time::Duration::days(i64::from(
                    day.weekday().number_days_from_monday(),
                )))
                .unwrap_or(Date::MIN),
            ReportKind::Month => day.replace_day(1).unwrap_or(day),
            ReportKind::Year => day
                .replace_month(Month::January)
                .and_then(|d| d.replace_day(1))
                .unwrap_or(day),
        };
        Self { kind, start }
    }

    /// Parses the key [`ReportPeriod::key`] produces: `2026-11-23` (a
    /// week's Monday), `2026-11` or `2026`. Unaligned keys are rejected
    /// rather than silently moved.
    #[must_use]
    pub fn parse(kind: ReportKind, key: &str) -> Option<Self> {
        let number = |s: &str| {
            s.parse::<i32>()
                .ok()
                .filter(|_| s.bytes().all(|b| b.is_ascii_digit()))
        };
        let start = match (kind, key.split('-').collect::<Vec<_>>().as_slice()) {
            (ReportKind::Week, [y, m, d]) => Date::from_calendar_date(
                number(y)?,
                Month::try_from(u8::try_from(number(m)?).ok()?).ok()?,
                u8::try_from(number(d)?).ok()?,
            )
            .ok()
            .filter(|date| date.weekday() == Weekday::Monday)?,
            (ReportKind::Month, [y, m]) => Date::from_calendar_date(
                number(y)?,
                Month::try_from(u8::try_from(number(m)?).ok()?).ok()?,
                1,
            )
            .ok()?,
            (ReportKind::Year, [y]) => {
                Date::from_calendar_date(number(y)?, Month::January, 1).ok()?
            }
            _ => return None,
        };
        Some(Self { kind, start })
    }

    #[must_use]
    pub const fn kind(self) -> ReportKind {
        self.kind
    }

    #[must_use]
    pub const fn start(self) -> Date {
        self.start
    }

    /// The first day after the period (saturating at the end of time).
    #[must_use]
    pub fn end(self) -> Date {
        let end = match self.kind {
            ReportKind::Week => self.start.checked_add(time::Duration::days(7)),
            ReportKind::Month => match self.start.month() {
                Month::December => {
                    Date::from_calendar_date(self.start.year() + 1, Month::January, 1).ok()
                }
                month => self.start.replace_month(month.next()).ok(),
            },
            ReportKind::Year => {
                Date::from_calendar_date(self.start.year() + 1, Month::January, 1).ok()
            }
        };
        end.unwrap_or(Date::MAX)
    }

    #[must_use]
    pub fn next(self) -> Self {
        Self {
            kind: self.kind,
            start: self.end(),
        }
    }

    #[must_use]
    pub fn previous(self) -> Self {
        self.start
            .previous_day()
            .map_or(self, |day| Self::containing(self.kind, day))
    }

    /// Every day of the period, in order.
    pub fn days(self) -> impl Iterator<Item = Date> {
        let end = self.end();
        std::iter::successors(Some(self.start), |day: &Date| day.next_day())
            .take_while(move |day| *day < end)
    }

    /// The instants the period spans on `zone`'s wall clock.
    #[must_use]
    pub fn window(self, zone: &TimeZoneName) -> TimeWindow {
        TimeWindow::between(zone.start_of(self.start), zone.start_of(self.end()))
            .unwrap_or(TimeWindow::ALL)
    }

    /// The URL key: `2026-11-23`, `2026-11` or `2026`.
    #[must_use]
    pub fn key(self) -> String {
        let (y, m, d) = (
            self.start.year(),
            u8::from(self.start.month()),
            self.start.day(),
        );
        match self.kind {
            ReportKind::Week => format!("{y:04}-{m:02}-{d:02}"),
            ReportKind::Month => format!("{y:04}-{m:02}"),
            ReportKind::Year => format!("{y:04}"),
        }
    }
}

impl fmt::Display for ReportPeriod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let start = self.start;
        match self.kind {
            ReportKind::Week => {
                let last = self.end().previous_day().unwrap_or(start);
                write!(
                    f,
                    "{} {} – {} {} {}",
                    start.day(),
                    short(start.month()),
                    last.day(),
                    short(last.month()),
                    last.year()
                )
            }
            ReportKind::Month => write!(f, "{} {}", start.month(), start.year()),
            ReportKind::Year => write!(f, "{}", start.year()),
        }
    }
}

fn short(month: Month) -> &'static str {
    const NAMES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    NAMES[usize::from(u8::from(month)) - 1]
}

/// Listening on one local day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayTotals {
    pub day: Date,
    pub totals: Totals,
}

/// A run of consecutive days with listening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Streak {
    pub first: Date,
    pub days: u32,
}

impl Streak {
    /// The longest run of consecutive days in `days` (ascending, distinct);
    /// the earliest wins a tie.
    #[must_use]
    pub fn longest(days: impl IntoIterator<Item = Date>) -> Option<Self> {
        let mut best: Option<Self> = None;
        let mut current: Option<(Self, Date)> = None;
        for day in days {
            let streak = match current {
                Some((streak, last)) if last.next_day() == Some(day) => Self {
                    days: streak.days + 1,
                    ..streak
                },
                _ => Self {
                    first: day,
                    days: 1,
                },
            };
            current = Some((streak, day));
            if best.is_none_or(|b| streak.days > b.days) {
                best = Some(streak);
            }
        }
        best
    }
}

/// Listening by local weekday and hour: `cells[weekday][hour]`, Monday
/// first. A listen counts towards the hour it started in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListeningClock {
    pub cells: [[ListeningTime; 24]; 7],
}

impl ListeningClock {
    /// The busiest cell's time (for scaling a heat map).
    #[must_use]
    pub fn peak(&self) -> ListeningTime {
        self.cells
            .iter()
            .flatten()
            .copied()
            .max()
            .unwrap_or_default()
    }
}

/// Everything a report shows.
#[derive(Debug, Clone)]
pub struct ListeningReport {
    pub period: ReportPeriod,
    pub totals: Totals,
    /// The same figures for the period before, for comparison.
    pub previous: Totals,
    pub top_artists: Vec<Ranked<ArtistEntry>>,
    pub top_works: Vec<Ranked<crate::stats::TitledEntry<crate::WorkId>>>,
    pub top_recordings: Vec<Ranked<crate::stats::TitledEntry<crate::RecordingId>>>,
    /// Artists first heard in this period, ranked by time.
    pub discoveries: Vec<Ranked<ArtistEntry>>,
    /// Listening per day; days without listening are absent.
    pub days: Vec<DayTotals>,
    pub clock: ListeningClock,
}

impl ListeningReport {
    #[must_use]
    pub fn longest_streak(&self) -> Option<Streak> {
        Streak::longest(
            self.days
                .iter()
                .filter(|d| d.totals.time > ListeningTime::ZERO)
                .map(|d| d.day),
        )
    }

    #[must_use]
    pub fn busiest_day(&self) -> Option<DayTotals> {
        // Earliest wins ties, so the answer is stable.
        self.days
            .iter()
            .copied()
            .rev()
            .max_by_key(|d| d.totals.time)
    }

    /// Days with any listening.
    #[must_use]
    pub fn active_days(&self) -> usize {
        self.days
            .iter()
            .filter(|d| d.totals.time > ListeningTime::ZERO)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use time::macros::date;

    use super::*;

    #[test]
    fn periods_are_aligned_and_round_trip_through_keys() {
        let day = date!(2026 - 11 - 29); // a Sunday
        let week = ReportPeriod::containing(ReportKind::Week, day);
        assert_eq!(week.start(), date!(2026 - 11 - 23));
        assert_eq!(week.end(), date!(2026 - 11 - 30));
        assert_eq!(week.key(), "2026-11-23");
        assert_eq!(week.to_string(), "23 Nov – 29 Nov 2026");
        for kind in ReportKind::ALL {
            let period = ReportPeriod::containing(kind, day);
            assert_eq!(ReportPeriod::parse(kind, &period.key()), Some(period));
            assert_eq!(period.next().previous(), period);
            assert!(
                period
                    .days()
                    .all(|d| ReportPeriod::containing(kind, d) == period)
            );
        }
        assert_eq!(
            ReportPeriod::containing(ReportKind::Month, date!(2026 - 12 - 31))
                .next()
                .key(),
            "2027-01"
        );
        assert_eq!(
            ReportPeriod::containing(ReportKind::Year, day)
                .days()
                .count(),
            365
        );
    }

    #[test]
    fn unaligned_or_malformed_keys_are_rejected() {
        for (kind, key) in [
            (ReportKind::Week, "2026-11-24"), // a Tuesday
            (ReportKind::Week, "2026-11"),
            (ReportKind::Month, "2026-13"),
            (ReportKind::Month, "2026-+1"),
            (ReportKind::Year, "twenty"),
            (ReportKind::Year, "2026-01"),
        ] {
            assert_eq!(ReportPeriod::parse(kind, key), None, "{kind:?} {key}");
        }
    }

    #[test]
    fn periods_follow_the_owners_wall_clock() {
        let tz = TimeZoneName::parse("Europe/Stockholm").unwrap();
        let month = ReportPeriod::parse(ReportKind::Month, "2026-07")
            .unwrap()
            .window(&tz);
        assert_eq!(
            month.from(),
            Some(time::macros::datetime!(2026-06-30 22:00 UTC))
        );
        assert_eq!(
            month.until(),
            Some(time::macros::datetime!(2026-07-31 22:00 UTC))
        );
    }

    #[test]
    fn the_longest_streak_wins_and_ties_go_to_the_earliest() {
        let days = [
            date!(2026 - 01 - 01),
            date!(2026 - 01 - 02),
            date!(2026 - 01 - 04),
            date!(2026 - 01 - 05),
            date!(2026 - 01 - 06),
            date!(2026 - 01 - 08),
            date!(2026 - 01 - 09),
            date!(2026 - 01 - 10),
        ];
        assert_eq!(
            Streak::longest(days),
            Some(Streak {
                first: date!(2026 - 01 - 04),
                days: 3
            })
        );
        assert_eq!(Streak::longest([]), None);
    }
}
