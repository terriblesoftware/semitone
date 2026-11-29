//! Connecting a Spotify account (OAuth authorization code flow with PKCE).

use semitone_db::{
    listening,
    spotify_accounts::{self, LinkAccount, LinkError, SpotifyAccount},
};
use semitone_domain::{account::User, catalog::Provider, connection::ConnectionStatus};
use semitone_spotify::{AuthorizationCode, OAuthState, PkceVerifier, SpotifyError};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use time::OffsetDateTime;
use url::Url;

use crate::{InternalError, SpotifyService, entropy, error::internal_error_conversions};

/// The half of an authorization in flight that stays with the browser
/// session until Spotify redirects back. Serialisable for session storage;
/// its parts re-validate themselves when read back.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingAuthorization {
    state: OAuthState,
    verifier: PkceVerifier,
}

/// Where to send the user, and what to remember meanwhile.
#[derive(Debug, Clone)]
pub struct AuthorizationRedirect {
    pub url: Url,
    pub pending: PendingAuthorization,
}

/// A user's linked Spotify account, as shown to them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotifyConnection {
    pub spotify_user_id: String,
    pub display_name: Option<String>,
    pub status: ConnectionStatus,
    pub last_error: Option<String>,
    pub connected_at: OffsetDateTime,
}

impl From<SpotifyAccount> for SpotifyConnection {
    fn from(account: SpotifyAccount) -> Self {
        Self {
            spotify_user_id: account.spotify_user_id.to_string(),
            display_name: account.display_name,
            status: account.status,
            last_error: account.last_error,
            connected_at: account.connected_at,
        }
    }
}

#[derive(Debug, Error)]
pub enum ConnectSpotifyError {
    #[error("Spotify is not configured on this instance")]
    NotConfigured,
    /// The callback does not belong to the authorization this session began
    /// (stale, replayed or forged), or is malformed.
    #[error("the Spotify authorization could not be verified")]
    InvalidCallback,
    /// Spotify refused, e.g. the account is not on the app's allowlist.
    #[error("Spotify refused the connection: {0}")]
    Refused(String),
    #[error("this Spotify account is already linked to another Semitone account")]
    LinkedElsewhere,
    #[error("Spotify could not be reached; please try again")]
    Unreachable,
    #[error(transparent)]
    Internal(InternalError),
}

internal_error_conversions!(ConnectSpotifyError);

impl From<SpotifyError> for ConnectSpotifyError {
    fn from(err: SpotifyError) -> Self {
        match err {
            SpotifyError::InvalidGrant(reason) | SpotifyError::Forbidden(reason) => {
                Self::Refused(reason)
            }
            SpotifyError::Unauthorized => Self::Refused("the access token was rejected".into()),
            other if other.is_transient() => Self::Unreachable,
            other => Self::Refused(other.to_string()),
        }
    }
}

impl SpotifyService<'_> {
    #[must_use]
    pub fn is_enabled(self) -> bool {
        self.app.spotify.is_some()
    }

    /// Starts connecting: where to send the user, plus what the session must
    /// remember until they come back.
    pub fn begin_connection(self) -> Result<AuthorizationRedirect, ConnectSpotifyError> {
        let spotify = self
            .app
            .spotify
            .as_ref()
            .ok_or(ConnectSpotifyError::NotConfigured)?;
        let state = OAuthState::from_entropy(entropy::bytes()?);
        let verifier = PkceVerifier::from_entropy(entropy::bytes()?);
        Ok(AuthorizationRedirect {
            url: spotify.client.authorization_url(&state, &verifier),
            pending: PendingAuthorization { state, verifier },
        })
    }

    /// Finishes connecting once Spotify redirects back with `code`.
    pub async fn complete_connection(
        self,
        user: &User,
        pending: PendingAuthorization,
        returned_state: &str,
        code: &str,
    ) -> Result<SpotifyConnection, ConnectSpotifyError> {
        let spotify = self
            .app
            .spotify
            .as_ref()
            .ok_or(ConnectSpotifyError::NotConfigured)?;
        let PendingAuthorization { state, verifier } = pending;
        if !state.matches(returned_state) {
            return Err(ConnectSpotifyError::InvalidCallback);
        }
        let code = AuthorizationCode::parse(code).ok_or(ConnectSpotifyError::InvalidCallback)?;

        let grant = spotify.client.exchange_code(&code, &verifier).await?;
        let profile = spotify.client.current_user(&grant.access).await?;
        let sealed = spotify.seal_grant(user.id, &grant, None, OffsetDateTime::now_utc())?;

        let account = spotify_accounts::link(
            self.app.db.pool(),
            &LinkAccount {
                user_id: user.id,
                spotify_user_id: &profile.id,
                display_name: profile.display_name.as_deref(),
                access_token: &sealed.access,
                refresh_token: &sealed.refresh,
                access_expires_at: sealed.access_expires_at,
            },
        )
        .await
        .map_err(|err| match err {
            LinkError::LinkedElsewhere => ConnectSpotifyError::LinkedElsewhere,
            LinkError::Db(db) => db.into(),
        })?;

        tracing::info!(user = %user.id, spotify_user = %profile.id, "Spotify account connected");
        Ok(account.into())
    }

    pub async fn connection(self, user: &User) -> Result<Option<SpotifyConnection>, InternalError> {
        Ok(spotify_accounts::find(self.app.db.pool(), user.id)
            .await?
            .map(Into::into))
    }

    /// Unlinks the user's Spotify account. Listening history is kept; only
    /// the in-progress listen (which can no longer be observed) is dropped.
    pub async fn disconnect(self, user: &User) -> Result<(), InternalError> {
        let mut tx = self.app.db.begin().await?;
        spotify_accounts::unlink(&mut *tx, user.id).await?;
        listening::store_session(&mut *tx, user.id, Provider::Spotify, None).await?;
        tx.commit().await?;
        tracing::info!(user = %user.id, "Spotify account disconnected");
        Ok(())
    }
}
