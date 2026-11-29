//! Users' time zones: what "today", "this week" and "8 pm" mean for them.

use std::fmt;

use thiserror::Error;
use time::OffsetDateTime;

/// An IANA time zone name known to the bundled time zone database, e.g.
/// `Europe/Stockholm`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TimeZoneName(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("not a known time zone (use a name like “Europe/Stockholm”)")]
pub struct UnknownTimeZone;

/// A moment as a wall clock in some zone shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i16,
    pub month: i8,
    pub day: i8,
    pub hour: i8,
    pub minute: i8,
}

impl TimeZoneName {
    pub fn parse(input: &str) -> Result<Self, UnknownTimeZone> {
        let name = input.trim();
        let tz = jiff::tz::db().get(name).map_err(|_| UnknownTimeZone)?;
        // Store the database's canonical spelling of the name.
        Ok(Self(tz.iana_name().unwrap_or(name).to_owned()))
    }

    /// Every zone name the database knows, sorted.
    #[must_use]
    pub fn all() -> Vec<String> {
        let mut names: Vec<String> = jiff::tz::db()
            .available()
            .map(|n| n.as_str().to_owned())
            .collect();
        names.sort_unstable();
        names
    }

    #[must_use]
    pub fn utc() -> Self {
        Self("UTC".to_owned())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The wall-clock reading of `at` in this zone.
    #[must_use]
    pub fn local(&self, at: OffsetDateTime) -> LocalTime {
        let zone = jiff::tz::db()
            .get(&self.0)
            .unwrap_or(jiff::tz::TimeZone::UTC);
        let stamp = jiff::Timestamp::from_second(at.unix_timestamp())
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
        let local = zone.to_datetime(stamp);
        LocalTime {
            year: local.year(),
            month: local.month(),
            day: local.day(),
            hour: local.hour(),
            minute: local.minute(),
        }
    }
}

impl TimeZoneName {
    fn zone(&self) -> jiff::tz::TimeZone {
        jiff::tz::db()
            .get(&self.0)
            .unwrap_or(jiff::tz::TimeZone::UTC)
    }

    /// The instant `day` begins on this zone's wall clock. Where a
    /// daylight-saving jump skips midnight, the day begins when it ends.
    #[must_use]
    pub fn start_of(&self, day: time::Date) -> OffsetDateTime {
        let civil = jiff::civil::date(
            i16::try_from(day.year()).unwrap_or(i16::MAX),
            i8::try_from(u8::from(day.month())).unwrap_or(1),
            i8::try_from(day.day()).unwrap_or(1),
        );
        let second = self.zone().to_timestamp(civil.at(0, 0, 0, 0)).map_or_else(
            |_| day.midnight().assume_utc().unix_timestamp(),
            jiff::Timestamp::as_second,
        );
        OffsetDateTime::from_unix_timestamp(second).unwrap_or(OffsetDateTime::UNIX_EPOCH)
    }

    /// Today's date on this zone's wall clock.
    #[must_use]
    pub fn today(&self, now: OffsetDateTime) -> time::Date {
        let local = self.local(now);
        time::Date::from_calendar_date(
            i32::from(local.year),
            time::Month::try_from(u8::try_from(local.month).unwrap_or(1))
                .unwrap_or(time::Month::January),
            u8::try_from(local.day).unwrap_or(1),
        )
        .unwrap_or_else(|_| now.date())
    }
}

impl Default for TimeZoneName {
    fn default() -> Self {
        Self::utc()
    }
}

impl fmt::Display for TimeZoneName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_zones_parse_and_others_do_not() {
        assert_eq!(
            TimeZoneName::parse(" Europe/Stockholm ").unwrap().as_str(),
            "Europe/Stockholm"
        );
        assert!(TimeZoneName::parse("UTC").is_ok());
        for bad in ["", "Mars/Olympus_Mons", "Europe/Stockholm; DROP TABLE"] {
            assert!(TimeZoneName::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn local_time_follows_the_zone_and_daylight_saving() {
        use time::macros::datetime;
        let tz = TimeZoneName::parse("Europe/Stockholm").unwrap();
        // In January Stockholm is UTC+1: 23:30 UTC is already tomorrow.
        let winter = tz.local(datetime!(2026-01-15 23:30 UTC));
        assert_eq!((winter.day, winter.hour, winter.minute), (16, 0, 30));
        // In July it is UTC+2.
        let summer = tz.local(datetime!(2026-07-15 22:30 UTC));
        assert_eq!((summer.day, summer.hour), (16, 0));
        assert_eq!(
            TimeZoneName::utc()
                .local(datetime!(2026-07-15 22:30 UTC))
                .hour,
            22
        );
    }
}
