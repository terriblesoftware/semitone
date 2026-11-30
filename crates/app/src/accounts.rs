//! Registration, signing in, and self-service account management.

use semitone_db::{Lock, invites, users};
use semitone_domain::credentials::{Credential, ExternalIdentity};
use semitone_domain::{
    UserId,
    account::{DisplayName, EmailAddress, User, Username},
    credentials::{NewPassword, PasswordAttempt},
    invite::InviteCode,
    registration::{Admission, AdmissionDenied, RegistrationOutlook},
};
use thiserror::Error;
use time::OffsetDateTime;

use crate::{AccountService, InternalError, error::internal_error_conversions};

/// A validated request to create an account.
#[derive(Debug)]
pub struct Registration {
    pub username: Username,
    pub email: Option<EmailAddress>,
    pub credential: Credential,
    pub invite: Option<InviteCode>,
}

#[derive(Debug, Error)]
pub enum RegisterError {
    #[error(transparent)]
    Denied(#[from] AdmissionDenied),
    #[error("the invite is unknown, expired or already used")]
    InvalidInvite,
    #[error("that username is already taken")]
    UsernameTaken,
    #[error("that email address is already in use")]
    EmailTaken,
    #[error("that sign-in already belongs to another account")]
    IdentityTaken,
    #[error(transparent)]
    Internal(InternalError),
}

/// Why signing in through an OpenID provider did not work.
#[derive(Debug, Error)]
pub enum ExternalSignInError {
    #[error("this account has been disabled")]
    Disabled,
    /// No account uses this identity, and policy forbids creating one.
    #[error(transparent)]
    Denied(#[from] AdmissionDenied),
    #[error("the invite is unknown, expired or already used")]
    InvalidInvite,
    #[error(transparent)]
    Internal(InternalError),
}

#[derive(Debug, Error)]
pub enum LinkExternalError {
    #[error("that sign-in already belongs to another account")]
    LinkedElsewhere,
    #[error("your account is already linked to that provider")]
    AlreadyLinked,
    #[error(transparent)]
    Internal(InternalError),
}

/// What a provider says about someone signing in for the first time,
/// used to name their new account.
#[derive(Debug, Clone, Default)]
pub struct ExternalProfile {
    pub preferred_username: Option<String>,
    /// A verified email address.
    pub email: Option<EmailAddress>,
}

#[derive(Debug, Error)]
pub enum SignInError {
    /// Unknown username or wrong password; deliberately indistinguishable.
    #[error("incorrect username or password")]
    InvalidCredentials,
    #[error("this account has been disabled")]
    Disabled,
    #[error(transparent)]
    Internal(InternalError),
}

#[derive(Debug, Error)]
pub enum ChangePasswordError {
    #[error("the current password is incorrect")]
    WrongPassword,
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(
    RegisterError,
    SignInError,
    ChangePasswordError,
    ExternalSignInError,
    LinkExternalError
);

impl AccountService<'_> {
    /// What someone arriving at the registration page should be told.
    pub async fn registration_outlook(self) -> Result<RegistrationOutlook, InternalError> {
        let community = users::community(self.app.db.pool()).await?;
        Ok(self.app.registration.outlook(community))
    }

    /// Creates an account if instance policy admits it. The first account on
    /// an instance always becomes its founding admin.
    pub async fn register(self, registration: Registration) -> Result<User, RegisterError> {
        let Registration {
            username,
            email,
            credential,
            invite,
        } = registration;

        // Hash before opening the transaction: it is slow, and must not be
        // done while holding the registration lock.
        let (password_hash, identity) = match credential {
            Credential::Password(password) => (Some(self.app.hasher.hash(password).await?), None),
            Credential::External(identity) => (None, Some(identity)),
        };

        let mut tx = self.app.db.begin().await?;
        // Serialise registrations so exactly one account can be the founder.
        tx.lock(Lock::Registration).await?;

        let community = users::community(&mut *tx).await?;
        let admission = self.app.registration.admit(community, invite)?;

        let new = users::NewUser {
            username: &username,
            email: email.as_ref(),
            password_hash: password_hash.as_ref(),
            role: admission.role(),
        };
        let user = users::insert(&mut *tx, &new)
            .await
            .map_err(|err| match err {
                users::InsertUserError::UsernameTaken => RegisterError::UsernameTaken,
                users::InsertUserError::EmailTaken => RegisterError::EmailTaken,
                users::InsertUserError::Db(db) => db.into(),
            })?;

        if let Some(identity) = &identity {
            users::link_identity(&mut *tx, user.id, identity)
                .await
                .map_err(|err| match err {
                    users::LinkIdentityError::Db(db) => RegisterError::from(db),
                    _ => RegisterError::IdentityTaken,
                })?;
        }

        if let Admission::Invited(code) = &admission {
            let redeemed =
                invites::redeem(&mut *tx, code, user.id, OffsetDateTime::now_utc()).await?;
            if !redeemed {
                // Dropping `tx` rolls back the account we just inserted.
                return Err(RegisterError::InvalidInvite);
            }
        }

        tx.commit().await?;
        tracing::info!(user = %user.id, username = %user.username, role = ?user.role, "account registered");
        Ok(user)
    }

    /// Checks credentials. `login` is whatever was typed into the form: it
    /// is not required to be a well-formed username, and a malformed one is
    /// treated exactly like an unknown one.
    pub async fn sign_in(self, login: &str, attempt: PasswordAttempt) -> Result<User, SignInError> {
        let account = match Username::parse(login) {
            Ok(username) => users::find_credentials(self.app.db.pool(), &username).await?,
            Err(_) => None,
        };
        let (user, hash) = account.unzip();

        // Always verify (against a decoy if needed) so timing leaks nothing.
        // An account without a password (it signs in through a provider)
        // verifies against the decoy too, and so never by password.
        if !self.app.hasher.verify(attempt, hash.flatten()).await? {
            return Err(SignInError::InvalidCredentials);
        }
        let user = user.ok_or(SignInError::InvalidCredentials)?;
        if !user.is_active() {
            return Err(SignInError::Disabled);
        }
        Ok(user)
    }

    pub async fn user(self, id: UserId) -> Result<Option<User>, InternalError> {
        Ok(users::find(self.app.db.pool(), id).await?)
    }

    pub async fn user_by_username(
        self,
        username: &Username,
    ) -> Result<Option<User>, InternalError> {
        Ok(users::find_by_username(self.app.db.pool(), username).await?)
    }

    pub async fn change_password(
        self,
        user: &User,
        current: PasswordAttempt,
        new: NewPassword,
    ) -> Result<(), ChangePasswordError> {
        let hash = users::password_hash(self.app.db.pool(), user.id).await?;
        if !self.app.hasher.verify(current, hash).await? {
            return Err(ChangePasswordError::WrongPassword);
        }
        let new_hash = self.app.hasher.hash(new).await?;
        users::update_password_hash(self.app.db.pool(), user.id, &new_hash).await?;
        tracing::info!(user = %user.id, "password changed");
        Ok(())
    }

    /// Sets or clears the user's display name. Returns the updated user, or
    /// `None` if the account no longer exists.
    pub async fn update_display_name(
        self,
        user: &User,
        display_name: Option<DisplayName>,
    ) -> Result<Option<User>, InternalError> {
        Ok(users::update_display_name(self.app.db.pool(), user.id, display_name.as_ref()).await?)
    }

    /// Sets the user's time zone. Returns `false` if the account is gone.
    pub async fn update_time_zone(
        self,
        user: &User,
        time_zone: &semitone_domain::time_zone::TimeZoneName,
    ) -> Result<bool, InternalError> {
        Ok(users::update_time_zone(self.app.db.pool(), user.id, time_zone).await?)
    }

    /// Sets who may see the user's profile and listening.
    pub async fn update_visibility(
        self,
        user: &User,
        visibility: semitone_domain::account::ProfileVisibility,
    ) -> Result<bool, InternalError> {
        Ok(users::update_visibility(self.app.db.pool(), user.id, visibility).await?)
    }

    // -----------------------------------------------------------------------
    // Signing in through an OpenID provider
    // -----------------------------------------------------------------------

    /// Signs in the account `identity` belongs to, creating one (under the
    /// instance's registration policy, with `invite` if needed) the first
    /// time. The new account is named after `profile`.
    pub async fn sign_in_external(
        self,
        identity: ExternalIdentity,
        profile: &ExternalProfile,
        invite: Option<InviteCode>,
    ) -> Result<User, ExternalSignInError> {
        if let Some(user) = users::find_by_identity(self.app.db.pool(), &identity).await? {
            return if user.is_active() {
                Ok(user)
            } else {
                Err(ExternalSignInError::Disabled)
            };
        }
        let mut email = profile.email.clone();
        for username in username_candidates(profile) {
            let registration = Registration {
                username,
                email: email.clone(),
                credential: Credential::External(identity.clone()),
                invite: invite.clone(),
            };
            match self.register(registration).await {
                Ok(user) => return Ok(user),
                Err(RegisterError::UsernameTaken) => {}
                // The address belongs to another account: create this one without it.
                Err(RegisterError::EmailTaken) => email = None,
                // Someone signed in with the same identity a moment ago.
                Err(RegisterError::IdentityTaken) => {
                    return users::find_by_identity(self.app.db.pool(), &identity)
                        .await?
                        .ok_or_else(|| InternalError::Startup("identity vanished".into()).into());
                }
                Err(RegisterError::Denied(denied)) => return Err(denied.into()),
                Err(RegisterError::InvalidInvite) => {
                    return Err(ExternalSignInError::InvalidInvite);
                }
                Err(RegisterError::Internal(err)) => return Err(err.into()),
            }
        }
        Err(InternalError::Startup("no free username could be derived".into()).into())
    }

    /// Lets `user` also sign in with `identity`.
    pub async fn link_external(
        self,
        user: &User,
        identity: &ExternalIdentity,
    ) -> Result<(), LinkExternalError> {
        users::link_identity(self.app.db.pool(), user.id, identity)
            .await
            .map_err(|err| match err {
                users::LinkIdentityError::LinkedElsewhere => LinkExternalError::LinkedElsewhere,
                users::LinkIdentityError::AlreadyLinked => LinkExternalError::AlreadyLinked,
                users::LinkIdentityError::Db(db) => db.into(),
            })
    }

    /// Removes `user`'s sign-in through `issuer`, unless it is their only
    /// way to sign in. Returns whether it was removed.
    pub async fn unlink_external(self, user: &User, issuer: &str) -> Result<bool, InternalError> {
        let mut tx = self.app.db.begin().await?;
        // Serialise with other changes to this account's ways to sign in.
        users::lock(&mut tx, user.id).await?;
        let removed = users::unlink_identity(&mut *tx, user.id, issuer).await?;
        tx.commit().await?;
        Ok(removed)
    }

    /// The providers `user` can sign in through.
    pub async fn external_identities(self, user: &User) -> Result<Vec<String>, InternalError> {
        Ok(users::identities_of(self.app.db.pool(), user.id).await?)
    }

    pub async fn has_password(self, user: &User) -> Result<bool, InternalError> {
        Ok(users::password_hash(self.app.db.pool(), user.id)
            .await?
            .is_some())
    }

    /// Gives an account that signs in through a provider a password too.
    /// Returns `false` if it already has one (change it instead).
    pub async fn set_first_password(
        self,
        user: &User,
        password: NewPassword,
    ) -> Result<bool, InternalError> {
        let hash = self.app.hasher.hash(password).await?;
        Ok(users::set_first_password(self.app.db.pool(), user.id, &hash).await?)
    }
}

/// Usernames to try for a new account, best first: the provider's
/// preferred username (or the email's local part) made valid, then the same
/// with a number.
fn username_candidates(profile: &ExternalProfile) -> impl Iterator<Item = Username> {
    let source = profile
        .preferred_username
        .clone()
        .or_else(|| {
            profile
                .email
                .as_ref()
                .and_then(|e| e.as_str().split('@').next().map(str::to_owned))
        })
        .unwrap_or_default();
    let valid: String = source
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(28)
        .collect();
    let base = if valid.len() < 2 {
        "listener".to_owned()
    } else {
        valid
    };
    std::iter::once(base.clone())
        .chain((2..100).map(move |n| format!("{base}-{n}")))
        .filter_map(|name| Username::parse(&name).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames_are_derived_from_what_the_provider_shares() {
        let names = |preferred: Option<&str>, email: Option<&str>| {
            let profile = ExternalProfile {
                preferred_username: preferred.map(str::to_owned),
                email: email.map(|e| EmailAddress::parse(e).unwrap()),
            };
            username_candidates(&profile)
                .take(2)
                .map(|u| u.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(Some("Clara Schumann"), None),
            ["ClaraSchumann", "ClaraSchumann-2"]
        );
        assert_eq!(
            names(None, Some("clara.s@example.org")),
            ["claras", "claras-2"]
        );
        assert_eq!(names(Some("ü"), None), ["listener", "listener-2"]);
    }
}
