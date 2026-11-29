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
    pub started_at: OffsetDateTime,
    pub played: ListeningTime,
    pub scrobbled: bool,
    pub title: String,
    pub artists: Vec<String>,
    pub release: Option<String>,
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
}
