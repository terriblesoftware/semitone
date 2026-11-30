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

    /// The elapsed time a (possibly negative) clock difference represents;
    /// negative differences, e.g. from clock adjustments, count as zero.
    #[must_use]
    pub fn from_elapsed(elapsed: time::Duration) -> Self {
        // Whole milliseconds; anything beyond u64 milliseconds (584 million
        // years) saturates.
        Self(
            u64::try_from(elapsed.whole_milliseconds()).unwrap_or(if elapsed.is_negative() {
                0
            } else {
                u64::MAX
            }),
        )
    }

    /// This amount as a clock duration.
    #[must_use]
    pub fn as_elapsed(self) -> time::Duration {
        time::Duration::milliseconds(i64::try_from(self.0).unwrap_or(i64::MAX))
    }

    #[must_use]
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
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
        Self(self.0.saturating_add(rhs.0))
    }
}

impl AddAssign for ListeningTime {
    fn add_assign(&mut self, rhs: Self) {
        *self = *self + rhs;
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

/// How a listen came to be known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListenOrigin {
    /// Observed while it happened (e.g. by polling the player).
    Live,
    /// Imported from a provider's own listening history (e.g. Spotify's
    /// extended streaming history), with the provider's exact play time.
    HistoryImport,
    /// Submitted by a client through the API.
    Submitted,
    /// Recovered after an observation gap; its time is estimated.
    GapFill,
}

impl ListenOrigin {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::HistoryImport => "history_import",
            Self::Submitted => "submitted",
            Self::GapFill => "gap_fill",
        }
    }
}

/// Where an imported history comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImportSource {
    /// Spotify's extended streaming history export.
    Spotify,
    /// A ListenBrainz listens export.
    ListenBrainz,
    /// A Last.fm user's scrobbles, read through its API.
    LastFm,
    /// Finamp's log of plays it could not report while offline.
    Finamp,
}

impl ImportSource {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Spotify => "Spotify history",
            Self::ListenBrainz => "ListenBrainz export",
            Self::LastFm => "Last.fm",
            Self::Finamp => "Finamp offline listens",
        }
    }
}

/// A play from another scrobbler's history, named by its metadata. The
/// duration is often unknown (Last.fm does not record it) and is resolved
/// when the play is imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedPlay {
    /// When the play happened; see `at`.
    pub played_at: time::OffsetDateTime,
    /// Which moment `played_at` marks.
    pub at: PlayMoment,
    /// The Jellyfin item played, when the source names one.
    pub jellyfin_item: Option<crate::catalog::ExternalId>,
    pub artist: crate::catalog::PersonName,
    pub title: crate::catalog::Title,
    pub release: Option<crate::catalog::Title>,
    pub duration: Option<ListeningTime>,
    pub recording: Option<crate::catalog::Mbid>,
}

/// The moment of a play an import's timestamp marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PlayMoment {
    #[default]
    Start,
    /// The end: the play started its duration earlier.
    End,
}

impl ImportedPlay {
    /// When the play started, given its duration.
    #[must_use]
    pub fn started_at(&self, duration: ListeningTime) -> time::OffsetDateTime {
        match self.at {
            PlayMoment::Start => self.played_at,
            PlayMoment::End => self.played_at - duration.as_elapsed(),
        }
    }
}

/// Where an import stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImportStatus {
    Running,
    Done,
}

/// What a finished listen counts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Too short to be a deliberate listen (a skip); not recorded at all.
    Discard,
    /// Recorded, contributing its listening time; `scrobbled` says whether
    /// it also counts as a scrobble.
    Listen { scrobbled: bool },
}

/// When a listen is recorded, and when it also counts as a scrobble.
///
/// Time listened counts for every recorded listen. Scrobbles follow
/// Last.fm's rule so play counts stay comparable: the track must be longer
/// than [`Self::min_track`], and the listen must cover at least half of it
/// or [`Self::absolute`], whichever comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrobbleRule {
    /// Listens shorter than this are discarded as skips.
    pub min_listen: ListeningTime,
    /// Tracks this short or shorter never scrobble.
    pub min_track: ListeningTime,
    /// Listening this long always scrobbles (for long tracks).
    pub absolute: ListeningTime,
}

impl ScrobbleRule {
    pub const DEFAULT: Self = Self {
        min_listen: ListeningTime::from_secs(10),
        min_track: ListeningTime::from_secs(30),
        absolute: ListeningTime::from_secs(4 * 60),
    };

    #[must_use]
    pub fn judge(&self, played: ListeningTime, track: ListeningTime) -> Verdict {
        if played < self.min_listen {
            return Verdict::Discard;
        }
        let half = ListeningTime::from_millis(track.as_millis().div_ceil(2));
        let scrobbled = track > self.min_track && (played >= half || played >= self.absolute);
        Verdict::Listen { scrobbled }
    }
}

impl Default for ScrobbleRule {
    fn default() -> Self {
        Self::DEFAULT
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

    #[test]
    fn skips_are_discarded() {
        let rule = ScrobbleRule::DEFAULT;
        assert_eq!(
            rule.judge(ListeningTime::from_millis(9_999), mss(3, 0)),
            Verdict::Discard
        );
        assert_eq!(
            rule.judge(ListeningTime::from_secs(10), mss(3, 0)),
            Verdict::Listen { scrobbled: false }
        );
    }

    #[test]
    fn scrobbles_need_half_the_track_or_four_minutes() {
        let rule = ScrobbleRule::DEFAULT;
        let scrobbled =
            |played, track| rule.judge(played, track) == Verdict::Listen { scrobbled: true };
        assert!(!scrobbled(mss(1, 29), mss(3, 0)));
        assert!(scrobbled(mss(1, 30), mss(3, 0)));
        // A 9-minute movement: two minutes counts as time, not a scrobble.
        assert!(!scrobbled(mss(2, 0), mss(9, 0)));
        // A 20-minute movement scrobbles after four minutes.
        assert!(scrobbled(mss(4, 0), mss(20, 0)));
        // Very short tracks never scrobble, but their time still counts.
        assert!(!scrobbled(
            ListeningTime::from_secs(30),
            ListeningTime::from_secs(30)
        ));
        assert_eq!(
            rule.judge(ListeningTime::from_secs(25), ListeningTime::from_secs(25)),
            Verdict::Listen { scrobbled: false }
        );
    }

    #[test]
    fn elapsed_clock_time_converts_without_going_negative() {
        assert_eq!(
            ListeningTime::from_elapsed(time::Duration::milliseconds(-5)),
            ListeningTime::ZERO
        );
        assert_eq!(
            ListeningTime::from_elapsed(time::Duration::milliseconds(1500)).as_millis(),
            1500
        );
        assert_eq!(mss(2, 3).as_elapsed(), time::Duration::seconds(123));
    }
}
