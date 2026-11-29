//! Units of listening: exact time listened, and scrobble counts.
//!
//! Time is kept in whole milliseconds and summed exactly. Rounding only
//! happens when a value is formatted for display, so five short movements
//! always add up to their true total.

use std::{
    fmt,
    iter::Sum,
    ops::{Add, AddAssign},
};

/// An exact amount of listening time, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ListeningTime(u64);

impl ListeningTime {
    pub const ZERO: Self = Self(0);

    #[must_use]
    pub const fn from_millis(ms: u64) -> Self {
        Self(ms)
    }

    #[must_use]
    pub const fn from_secs(secs: u64) -> Self {
        Self(secs * 1000)
    }

    #[must_use]
    pub const fn as_millis(self) -> u64 {
        self.0
    }

    /// Formats as `h:mm:ss` at any magnitude (e.g. for tooltips).
    #[must_use]
    pub const fn exact(self) -> Exact {
        Exact(self)
    }

    /// (hours, minutes, seconds), truncating sub-second remainders.
    const fn hms(self) -> (u64, u64, u64) {
        let secs = self.0 / 1000;
        (secs / 3600, (secs % 3600) / 60, secs % 60)
    }
}

/// Compact formatting that grows with magnitude:
/// `11:55` → `3:04:17` → `127 h 12 m`.
impl fmt::Display for ListeningTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.hms() {
            (0, m, s) => write!(f, "{m}:{s:02}"),
            (h @ 1..100, m, s) => write!(f, "{h}:{m:02}:{s:02}"),
            (h, m, _) => write!(f, "{h} h {m} m"),
        }
    }
}

/// See [`ListeningTime::exact`].
#[derive(Debug, Clone, Copy)]
pub struct Exact(ListeningTime);

impl fmt::Display for Exact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (h, m, s) = self.0.hms();
        write!(f, "{h}:{m:02}:{s:02}")
    }
}

impl Add for ListeningTime {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}

impl AddAssign for ListeningTime {
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

impl Sum for ListeningTime {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::ZERO, Add::add)
    }
}

/// A number of scrobbles (listens that met the scrobble threshold).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ScrobbleCount(u64);

impl ScrobbleCount {
    pub const ZERO: Self = Self(0);

    #[must_use]
    pub const fn new(count: u64) -> Self {
        Self(count)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ScrobbleCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Add for ScrobbleCount {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}

impl Sum for ScrobbleCount {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::ZERO, Add::add)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mss(m: u64, s: u64) -> ListeningTime {
        ListeningTime::from_secs(m * 60 + s)
    }

    #[test]
    fn movements_sum_exactly() {
        let suite = [mss(1, 32), mss(3, 43), mss(1, 25), mss(2, 52), mss(2, 23)];
        let total: ListeningTime = suite.into_iter().sum();
        assert_eq!(total, mss(11, 55));
        assert_eq!(total.to_string(), "11:55");
    }

    #[test]
    fn milliseconds_are_never_lost_in_sums() {
        let total: ListeningTime = std::iter::repeat_n(ListeningTime::from_millis(999), 3).sum();
        assert_eq!(total.as_millis(), 2997);
        assert_eq!(total.to_string(), "0:02");
    }

    #[test]
    fn compact_format_grows_with_magnitude() {
        assert_eq!(ListeningTime::ZERO.to_string(), "0:00");
        assert_eq!(mss(59, 59).to_string(), "59:59");
        assert_eq!(mss(184, 17).to_string(), "3:04:17");
        assert_eq!(mss(99 * 60 + 59, 59).to_string(), "99:59:59");
        assert_eq!(mss(127 * 60 + 12, 30).to_string(), "127 h 12 m");
    }

    #[test]
    fn exact_format_is_always_hms() {
        assert_eq!(mss(11, 55).exact().to_string(), "0:11:55");
        assert_eq!(mss(127 * 60 + 12, 30).exact().to_string(), "127:12:30");
    }
}
