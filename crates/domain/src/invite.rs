//! Single-use registration invites.

use std::{fmt, str::FromStr};

use thiserror::Error;
use time::{Duration, OffsetDateTime};

use crate::UserId;

/// An unguessable invite code: 128 random bits as 32 lowercase hex digits.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InviteCode(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("is not a valid invite code")]
pub struct InvalidInviteCode;

impl InviteCode {
    /// Bytes of entropy in a code.
    pub const ENTROPY_BYTES: usize = 16;
    const LEN: usize = Self::ENTROPY_BYTES * 2;

    /// Builds a code from caller-supplied entropy. The caller is responsible
    /// for drawing it from a cryptographically secure source; keeping the
    /// randomness outside keeps the domain pure and deterministic in tests.
    #[must_use]
    pub fn from_entropy(entropy: [u8; Self::ENTROPY_BYTES]) -> Self {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let code = entropy
            .iter()
            .flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 0x0f)]])
            .map(char::from)
            .collect();
        Self(code)
    }

    /// Parses a code, tolerating surrounding whitespace and uppercase input.
    pub fn parse(input: &str) -> Result<Self, InvalidInviteCode> {
        let code = input.trim().to_ascii_lowercase();
        let well_formed =
            code.len() == Self::LEN && code.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        well_formed.then_some(Self(code)).ok_or(InvalidInviteCode)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for InviteCode {
    type Err = InvalidInviteCode;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for InviteCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How long a newly issued invite stays redeemable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InviteLifetime {
    OneDay,
    OneWeek,
    OneMonth,
    Unlimited,
}

impl InviteLifetime {
    pub const ALL: [Self; 4] = [Self::OneDay, Self::OneWeek, Self::OneMonth, Self::Unlimited];

    #[must_use]
    pub const fn duration(self) -> Option<Duration> {
        match self {
            Self::OneDay => Some(Duration::days(1)),
            Self::OneWeek => Some(Duration::weeks(1)),
            Self::OneMonth => Some(Duration::days(30)),
            Self::Unlimited => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OneDay => "1d",
            Self::OneWeek => "7d",
            Self::OneMonth => "30d",
            Self::Unlimited => "unlimited",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::OneDay => "1 day",
            Self::OneWeek => "7 days",
            Self::OneMonth => "30 days",
            Self::Unlimited => "Never expires",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown invite lifetime {0:?}")]
pub struct UnknownInviteLifetime(String);

impl FromStr for InviteLifetime {
    type Err = UnknownInviteLifetime;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|lifetime| lifetime.as_str() == s)
            .ok_or_else(|| UnknownInviteLifetime(s.to_owned()))
    }
}

/// Who redeemed an invite, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Redemption {
    pub by: UserId,
    pub at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    pub code: InviteCode,
    pub created_by: UserId,
    pub created_at: OffsetDateTime,
    pub expires_at: Option<OffsetDateTime>,
    pub redemption: Option<Redemption>,
}

/// Where an invite stands at a given moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteStatus {
    Available,
    Expired,
    Redeemed(Redemption),
}

impl Invite {
    /// A fresh, unredeemed invite.
    #[must_use]
    pub fn issue(
        code: InviteCode,
        created_by: UserId,
        now: OffsetDateTime,
        lifetime: InviteLifetime,
    ) -> Self {
        Self {
            code,
            created_by,
            created_at: now,
            expires_at: lifetime.duration().map(|d| now + d),
            redemption: None,
        }
    }

    #[must_use]
    pub fn status(&self, now: OffsetDateTime) -> InviteStatus {
        match (self.redemption, self.expires_at) {
            (Some(redemption), _) => InviteStatus::Redeemed(redemption),
            (None, Some(expiry)) if expiry <= now => InviteStatus::Expired,
            (None, _) => InviteStatus::Available,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(seed: u8) -> InviteCode {
        InviteCode::from_entropy([seed; InviteCode::ENTROPY_BYTES])
    }

    #[test]
    fn codes_from_entropy_parse_back() {
        let a = InviteCode::from_entropy(*b"\x00\x01semitone\xfe\xffab\x10\x20");
        assert_eq!(a.as_str(), "000173656d69746f6e65feff61621020");
        assert_eq!(InviteCode::parse(a.as_str()), Ok(a.clone()));
        assert_eq!(
            InviteCode::parse(&format!("  {}\n", a.as_str().to_uppercase())),
            Ok(a)
        );
    }

    #[test]
    fn malformed_codes_are_rejected() {
        for bad in ["", "abc", &"g".repeat(32), &"a".repeat(31), &"a".repeat(33)] {
            assert_eq!(InviteCode::parse(bad), Err(InvalidInviteCode), "{bad:?}");
        }
    }

    #[test]
    fn status_follows_redemption_then_expiry() {
        let now = OffsetDateTime::UNIX_EPOCH + Duration::days(100);
        let mut invite = Invite::issue(code(1), UserId::from_raw(1), now, InviteLifetime::OneDay);

        assert_eq!(invite.status(now), InviteStatus::Available);
        assert_eq!(
            invite.status(now + Duration::days(1)),
            InviteStatus::Expired
        );

        let redemption = Redemption {
            by: UserId::from_raw(2),
            at: now,
        };
        invite.redemption = Some(redemption);
        // Redemption wins over expiry: a used invite stays "used" forever.
        assert_eq!(
            invite.status(now + Duration::days(2)),
            InviteStatus::Redeemed(redemption)
        );
    }

    #[test]
    fn unlimited_invites_never_expire() {
        let invite = Invite::issue(
            code(2),
            UserId::from_raw(1),
            OffsetDateTime::UNIX_EPOCH,
            InviteLifetime::Unlimited,
        );
        assert_eq!(invite.expires_at, None);
        assert_eq!(
            invite.status(OffsetDateTime::UNIX_EPOCH + Duration::days(10_000)),
            InviteStatus::Available
        );
    }

    #[test]
    fn lifetime_round_trips_through_str() {
        for lifetime in InviteLifetime::ALL {
            assert_eq!(lifetime.as_str().parse(), Ok(lifetime));
        }
    }
}
