//! Who may create an account, decided purely from instance policy and state.

use serde::Deserialize;
use thiserror::Error;

use crate::{account::Role, invite::InviteCode};

/// The instance-wide rule for opening new accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RegistrationPolicy {
    /// Anyone may register.
    Open,
    /// Registration requires a valid invite code.
    #[default]
    #[serde(alias = "invite")]
    InviteOnly,
    /// No new accounts at all.
    Closed,
}

/// Whether the instance has any accounts yet. The very first account is
/// always admitted (as the founding admin), whatever the policy says, so a
/// fresh instance can never lock itself out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Community {
    Empty,
    Established,
}

/// A granted right to register, and on what grounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    /// The first account on the instance.
    Founder,
    /// Registration is open to everyone.
    Public,
    /// Admitted on the strength of an invite, which must be redeemed in the
    /// same transaction that creates the account.
    Invited(InviteCode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum AdmissionDenied {
    #[error("registration requires an invite")]
    InviteRequired,
    #[error("registration is closed")]
    Closed,
}

/// What a prospective user should be told before they fill in the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationOutlook {
    Founder,
    Open,
    InviteOnly,
    Closed,
}

impl RegistrationPolicy {
    pub fn admit(
        self,
        community: Community,
        invite: Option<InviteCode>,
    ) -> Result<Admission, AdmissionDenied> {
        match (community, self, invite) {
            (Community::Empty, _, _) => Ok(Admission::Founder),
            (Community::Established, Self::Open, _) => Ok(Admission::Public),
            (Community::Established, Self::InviteOnly, Some(code)) => Ok(Admission::Invited(code)),
            (Community::Established, Self::InviteOnly, None) => {
                Err(AdmissionDenied::InviteRequired)
            }
            (Community::Established, Self::Closed, _) => Err(AdmissionDenied::Closed),
        }
    }

    #[must_use]
    pub const fn outlook(self, community: Community) -> RegistrationOutlook {
        match (community, self) {
            (Community::Empty, _) => RegistrationOutlook::Founder,
            (Community::Established, Self::Open) => RegistrationOutlook::Open,
            (Community::Established, Self::InviteOnly) => RegistrationOutlook::InviteOnly,
            (Community::Established, Self::Closed) => RegistrationOutlook::Closed,
        }
    }
}

impl Admission {
    /// The role the new account starts with.
    #[must_use]
    pub const fn role(&self) -> Role {
        match self {
            Self::Founder => Role::Admin,
            Self::Public | Self::Invited(_) => Role::User,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code() -> InviteCode {
        InviteCode::from_entropy([7; InviteCode::ENTROPY_BYTES])
    }

    const POLICIES: [RegistrationPolicy; 3] = [
        RegistrationPolicy::Open,
        RegistrationPolicy::InviteOnly,
        RegistrationPolicy::Closed,
    ];

    #[test]
    fn founder_is_always_admitted_as_admin() {
        for policy in POLICIES {
            let admission = policy.admit(Community::Empty, None).unwrap();
            assert_eq!(admission, Admission::Founder);
            assert_eq!(admission.role(), Role::Admin);
        }
    }

    #[test]
    fn established_instances_follow_policy() {
        let code = code();
        let est = Community::Established;

        assert_eq!(
            RegistrationPolicy::Open.admit(est, None),
            Ok(Admission::Public)
        );
        assert_eq!(
            RegistrationPolicy::InviteOnly.admit(est, None),
            Err(AdmissionDenied::InviteRequired)
        );
        assert_eq!(
            RegistrationPolicy::InviteOnly.admit(est, Some(code.clone())),
            Ok(Admission::Invited(code.clone()))
        );
        assert_eq!(
            RegistrationPolicy::Closed.admit(est, Some(code)),
            Err(AdmissionDenied::Closed)
        );
    }

    #[test]
    fn only_the_founder_becomes_admin() {
        let code = code();
        assert_eq!(Admission::Public.role(), Role::User);
        assert_eq!(Admission::Invited(code).role(), Role::User);
    }
}
