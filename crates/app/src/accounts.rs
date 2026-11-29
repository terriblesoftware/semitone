//! Registration, signing in, and self-service account management.

use semitone_db::{Lock, invites, users};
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
    pub password: NewPassword,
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
    #[error(transparent)]
    Internal(InternalError),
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

internal_error_conversions!(RegisterError, SignInError, ChangePasswordError);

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
            password,
            invite,
        } = registration;

        // Hash before opening the transaction: it is slow, and must not be
        // done while holding the registration lock.
        let password_hash = self.app.hasher.hash(password).await?;

        let mut tx = self.app.db.begin().await?;
        // Serialise registrations so exactly one account can be the founder.
        tx.lock(Lock::Registration).await?;

        let community = users::community(&mut *tx).await?;
        let admission = self.app.registration.admit(community, invite)?;

        let new = users::NewUser {
            username: &username,
            email: email.as_ref(),
            password_hash: &password_hash,
            role: admission.role(),
        };
        let user = users::insert(&mut *tx, &new)
            .await
            .map_err(|err| match err {
                users::InsertUserError::UsernameTaken => RegisterError::UsernameTaken,
                users::InsertUserError::EmailTaken => RegisterError::EmailTaken,
                users::InsertUserError::Db(db) => db.into(),
            })?;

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
        if !self.app.hasher.verify(attempt, hash).await? {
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
}
