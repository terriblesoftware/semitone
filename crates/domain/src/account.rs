//! User accounts: identity, profile, roles, and permissions.

use std::{fmt, str::FromStr};

use thiserror::Error;
use time::OffsetDateTime;

use crate::UserId;

// ---------------------------------------------------------------------------
// Username
// ---------------------------------------------------------------------------

/// A login and URL handle: 2–32 ASCII letters, digits, `_` or `-`.
///
/// Usernames keep the casing their owner chose but are unique
/// case-insensitively; [`Username::canonical`] is the comparison key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Username(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum UsernameError {
    #[error(
        "must be between {} and {} characters",
        Username::MIN_LEN,
        Username::MAX_LEN
    )]
    Length,
    #[error("may only contain letters, digits, '_' and '-' (found {0:?})")]
    InvalidCharacter(char),
}

impl Username {
    pub const MIN_LEN: usize = 2;
    pub const MAX_LEN: usize = 32;

    pub fn parse(input: &str) -> Result<Self, UsernameError> {
        if let Some(bad) = input
            .chars()
            .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
        {
            return Err(UsernameError::InvalidCharacter(bad));
        }
        // Only ASCII remains, so byte length equals character count.
        if !(Self::MIN_LEN..=Self::MAX_LEN).contains(&input.len()) {
            return Err(UsernameError::Length);
        }
        Ok(Self(input.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The case-insensitive identity of this username.
    #[must_use]
    pub fn canonical(&self) -> String {
        self.0.to_ascii_lowercase()
    }
}

impl FromStr for Username {
    type Err = UsernameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for Username {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// ---------------------------------------------------------------------------
// DisplayName
// ---------------------------------------------------------------------------

/// A free-form public name: 1–64 characters, trimmed, no control characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DisplayName(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DisplayNameError {
    #[error("must be between 1 and {} characters", DisplayName::MAX_CHARS)]
    Length,
    #[error("must not contain control characters")]
    ControlCharacter,
}

impl DisplayName {
    pub const MAX_CHARS: usize = 64;

    /// Parses a display name, trimming surrounding whitespace.
    pub fn parse(input: &str) -> Result<Self, DisplayNameError> {
        let trimmed = input.trim();
        if trimmed.chars().any(char::is_control) {
            return Err(DisplayNameError::ControlCharacter);
        }
        if !(1..=Self::MAX_CHARS).contains(&trimmed.chars().count()) {
            return Err(DisplayNameError::Length);
        }
        Ok(Self(trimmed.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DisplayName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// ---------------------------------------------------------------------------
// EmailAddress
// ---------------------------------------------------------------------------

/// A syntactically plausible email address.
///
/// Deliberately lenient (full RFC 5322 validation rejects real addresses and
/// accepts useless ones); deliverability can only be proven by sending mail.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EmailAddress(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("is not a valid email address")]
pub struct EmailAddressError;

impl EmailAddress {
    pub const MAX_LEN: usize = 254;

    pub fn parse(input: &str) -> Result<Self, EmailAddressError> {
        let trimmed = input.trim();
        let (local, domain) = trimmed.split_once('@').ok_or(EmailAddressError)?;
        let well_formed = trimmed.len() <= Self::MAX_LEN
            && !local.is_empty()
            && !domain.is_empty()
            && !domain.contains('@')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && !trimmed.chars().any(|c| c.is_whitespace() || c.is_control());
        if well_formed {
            Ok(Self(trimmed.to_owned()))
        } else {
            Err(EmailAddressError)
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EmailAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// ---------------------------------------------------------------------------
// Roles & permissions
// ---------------------------------------------------------------------------

/// A user's privilege level. Variants are ordered from least to most
/// privileged, and each role holds every permission of the roles below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    User,
    Editor,
    Admin,
}

/// Something a user may be allowed to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    /// Wiki-style catalog edits: fields, credits, matching, movements.
    EditCatalog,
    /// Structural, destructive catalog operations: merges, splits, deletes.
    RestructureCatalog,
    /// Create and revoke registration invites.
    IssueInvites,
    /// Change other users' roles and account status.
    ManageUsers,
}

impl Permission {
    /// The least privileged role that holds this permission.
    #[must_use]
    pub const fn minimum_role(self) -> Role {
        match self {
            Self::EditCatalog => Role::User,
            Self::RestructureCatalog => Role::Editor,
            Self::IssueInvites | Self::ManageUsers => Role::Admin,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("unknown role {0:?}")]
pub struct UnknownRole(String);

impl Role {
    pub const ALL: [Self; 3] = [Self::User, Self::Editor, Self::Admin];

    #[must_use]
    pub fn allows(self, permission: Permission) -> bool {
        self >= permission.minimum_role()
    }

    /// Stable machine-readable name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Editor => "editor",
            Self::Admin => "admin",
        }
    }

    /// Human-readable name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::Editor => "Editor",
            Self::Admin => "Admin",
        }
    }
}

impl FromStr for Role {
    type Err = UnknownRole;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|role| role.as_str() == s)
            .ok_or_else(|| UnknownRole(s.to_owned()))
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

// ---------------------------------------------------------------------------
// User
// ---------------------------------------------------------------------------

/// Whether an account may currently sign in and act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    Active,
    Disabled { since: OffsetDateTime },
}

/// Who may see an account's profile, listening and reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ProfileVisibility {
    /// Anyone, signed in or not.
    #[default]
    Public,
    /// People signed in to this instance.
    Members,
    /// Only the owner (and administrators). Private listening is also left
    /// out of every shared view, such as charts.
    Private,
}

impl ProfileVisibility {
    pub const ALL: [Self; 3] = [Self::Public, Self::Members, Self::Private];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Members => "members",
            Self::Private => "private",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Public => "Public: anyone can see your listening",
            Self::Members => "Members: only people signed in here",
            Self::Private => "Private: only you",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == name)
    }
}

/// A registered account. Every field upholds its own invariants, so the
/// struct is plain data; secrets (password hashes) are deliberately absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: UserId,
    pub username: Username,
    pub email: Option<EmailAddress>,
    pub display_name: Option<DisplayName>,
    pub role: Role,
    pub status: AccountStatus,
    pub created_at: OffsetDateTime,
    /// What "today" and "this evening" mean for this user.
    pub time_zone: crate::time_zone::TimeZoneName,
    pub visibility: ProfileVisibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("this action requires the {:?} permission", .0)]
pub struct PermissionDenied(pub Permission);

impl User {
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(self.status, AccountStatus::Active)
    }

    /// Whether this user may currently exercise `permission`.
    /// Disabled accounts hold no permissions at all.
    #[must_use]
    pub fn can(&self, permission: Permission) -> bool {
        self.is_active() && self.role.allows(permission)
    }

    pub fn authorize(&self, permission: Permission) -> Result<(), PermissionDenied> {
        if self.can(permission) {
            Ok(())
        } else {
            Err(PermissionDenied(permission))
        }
    }

    /// The name to show publicly: the display name if set, else the username.
    #[must_use]
    pub fn public_name(&self) -> &str {
        self.display_name
            .as_ref()
            .map_or(self.username.as_str(), DisplayName::as_str)
    }

    /// Whether `viewer` (`None` when signed out) may see this account's
    /// profile, listening and reports. Owners always may; administrators may
    /// see everything, including disabled accounts, which nobody else can.
    #[must_use]
    pub fn profile_visible_to(&self, viewer: Option<&User>) -> bool {
        let viewer = viewer.filter(|v| v.is_active());
        if viewer.is_some_and(|v| v.id == self.id || v.can(Permission::ManageUsers)) {
            return true;
        }
        self.is_active()
            && match self.visibility {
                ProfileVisibility::Public => true,
                ProfileVisibility::Members => viewer.is_some(),
                ProfileVisibility::Private => false,
            }
    }

    /// Whether this account is an active admin: the accounts that must never
    /// all disappear, or nobody could manage the instance.
    #[must_use]
    pub fn is_active_admin(&self) -> bool {
        self.is_active() && self.role == Role::Admin
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: i64, role: Role, visibility: ProfileVisibility) -> User {
        User {
            id: UserId::from_raw(id),
            username: Username::parse(&format!("user{id}")).unwrap(),
            email: None,
            display_name: None,
            role,
            status: AccountStatus::Active,
            created_at: OffsetDateTime::UNIX_EPOCH,
            time_zone: crate::time_zone::TimeZoneName::utc(),
            visibility,
        }
    }

    #[test]
    fn profile_visibility_follows_the_owners_choice() {
        use ProfileVisibility::{Members, Private, Public};
        let member = account(2, Role::User, Public);
        let admin = account(3, Role::Admin, Public);
        let disabled_viewer = User {
            status: AccountStatus::Disabled {
                since: OffsetDateTime::UNIX_EPOCH,
            },
            ..account(4, Role::User, Public)
        };
        for (visibility, anonymous, signed_in) in [
            (Public, true, true),
            (Members, false, true),
            (Private, false, false),
        ] {
            let owner = account(1, Role::User, visibility);
            assert_eq!(owner.profile_visible_to(None), anonymous, "{visibility:?}");
            assert_eq!(
                owner.profile_visible_to(Some(&member)),
                signed_in,
                "{visibility:?}"
            );
            assert_eq!(
                owner.profile_visible_to(Some(&disabled_viewer)),
                anonymous,
                "{visibility:?}"
            );
            assert!(owner.profile_visible_to(Some(&owner)));
            assert!(owner.profile_visible_to(Some(&admin)));
        }
        let gone = User {
            status: AccountStatus::Disabled {
                since: OffsetDateTime::UNIX_EPOCH,
            },
            ..account(1, Role::User, Public)
        };
        assert!(!gone.profile_visible_to(None) && !gone.profile_visible_to(Some(&member)));
        assert!(gone.profile_visible_to(Some(&admin)));
    }

    #[test]
    fn username_accepts_valid_handles() {
        for ok in ["ab", "Bach_1685", "glenn-gould", &"x".repeat(32)] {
            assert!(Username::parse(ok).is_ok(), "{ok:?} should be valid");
        }
    }

    #[test]
    fn username_rejects_bad_length_and_characters() {
        assert_eq!(Username::parse("a"), Err(UsernameError::Length));
        assert_eq!(Username::parse(&"x".repeat(33)), Err(UsernameError::Length));
        assert_eq!(Username::parse(""), Err(UsernameError::Length));
        assert_eq!(
            Username::parse("bad name"),
            Err(UsernameError::InvalidCharacter(' '))
        );
        assert_eq!(
            Username::parse("dvořák"),
            Err(UsernameError::InvalidCharacter('ř'))
        );
    }

    #[test]
    fn username_canonical_is_case_insensitive() {
        let a = Username::parse("ClaraSchumann").unwrap();
        let b = Username::parse("claraschumann").unwrap();
        assert_ne!(a, b);
        assert_eq!(a.canonical(), b.canonical());
    }

    #[test]
    fn display_name_trims_and_counts_characters() {
        assert_eq!(
            DisplayName::parse("  Antonín Dvořák ").unwrap().as_str(),
            "Antonín Dvořák"
        );
        assert!(DisplayName::parse(&"é".repeat(64)).is_ok());
        assert_eq!(
            DisplayName::parse(&"é".repeat(65)),
            Err(DisplayNameError::Length)
        );
        assert_eq!(DisplayName::parse("   "), Err(DisplayNameError::Length));
        assert_eq!(
            DisplayName::parse("a\u{7}b"),
            Err(DisplayNameError::ControlCharacter)
        );
    }

    #[test]
    fn email_is_lenient_but_structural() {
        assert!(EmailAddress::parse("clara@example.org").is_ok());
        assert!(EmailAddress::parse("a+b@sub.example").is_ok());
        for bad in [
            "",
            "no-at",
            "@example.org",
            "a@",
            "a@b@c",
            "a b@c.d",
            "a@.c",
            "a@c.",
        ] {
            assert!(
                EmailAddress::parse(bad).is_err(),
                "{bad:?} should be invalid"
            );
        }
    }

    #[test]
    fn roles_are_hierarchical() {
        assert!(Role::User.allows(Permission::EditCatalog));
        assert!(!Role::User.allows(Permission::RestructureCatalog));
        assert!(Role::Editor.allows(Permission::RestructureCatalog));
        assert!(!Role::Editor.allows(Permission::ManageUsers));
        for permission in [
            Permission::EditCatalog,
            Permission::RestructureCatalog,
            Permission::IssueInvites,
            Permission::ManageUsers,
        ] {
            assert!(Role::Admin.allows(permission));
        }
    }

    #[test]
    fn role_round_trips_through_str() {
        for role in Role::ALL {
            assert_eq!(role.as_str().parse::<Role>(), Ok(role));
        }
        assert!("root".parse::<Role>().is_err());
    }

    #[test]
    fn disabled_users_hold_no_permissions() {
        let mut user = User {
            id: UserId::from_raw(1),
            username: Username::parse("admin").unwrap(),
            email: None,
            display_name: None,
            role: Role::Admin,
            status: AccountStatus::Active,
            created_at: OffsetDateTime::UNIX_EPOCH,
            time_zone: crate::time_zone::TimeZoneName::utc(),
            visibility: crate::account::ProfileVisibility::Public,
        };
        assert!(user.can(Permission::ManageUsers));
        user.status = AccountStatus::Disabled {
            since: OffsetDateTime::UNIX_EPOCH,
        };
        assert!(!user.can(Permission::EditCatalog));
        assert_eq!(
            user.authorize(Permission::ManageUsers),
            Err(PermissionDenied(Permission::ManageUsers))
        );
    }
}
