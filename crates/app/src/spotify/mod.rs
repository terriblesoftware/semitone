//! The Spotify integration: connecting accounts, and polling playback.

mod connect;
mod gap_fill;
mod history;
mod poller;

use semitone_domain::{UserId, connection::SealedSecret};
use semitone_spotify::{
    AccessToken, ClientId, ClientSecret, Endpoints, RefreshToken, Spotify, TokenGrant,
};
use time::OffsetDateTime;
use url::Url;

pub use connect::{
    AuthorizationRedirect, ConnectSpotifyError, PendingAuthorization, SpotifyConnection,
};
pub use history::ImportError;
pub use poller::SpotifyPoller;

use crate::{
    InternalError,
    crypto::{Purpose, Sealer},
};

/// Everything needed to enable the Spotify integration.
#[derive(Debug, Clone)]
pub struct SpotifySettings {
    pub client_id: ClientId,
    pub client_secret: ClientSecret,
    /// The OAuth callback: `{public_url}/connections/spotify/callback`.
    pub redirect_uri: Url,
    pub endpoints: Endpoints,
}

/// A configured integration, shared by the connect flow and the poller.
#[derive(Debug, Clone)]
pub(crate) struct SpotifyIntegration {
    client: Spotify,
    sealer: Sealer,
}

impl SpotifyIntegration {
    pub(crate) fn new(settings: SpotifySettings, sealer: Sealer) -> Result<Self, InternalError> {
        let client = Spotify::new(
            settings.client_id,
            settings.client_secret,
            settings.redirect_uri,
            settings.endpoints,
        )
        .map_err(|e| InternalError::Startup(format!("cannot build the Spotify client: {e}")))?;
        Ok(Self { client, sealer })
    }
}

/// Refresh access tokens this long before they expire.
const REFRESH_MARGIN: time::Duration = time::Duration::seconds(60);

/// Why no usable access token could be obtained.
#[derive(Debug)]
pub(crate) enum TokenError {
    Spotify(semitone_spotify::SpotifyError),
    Internal(InternalError),
}

impl From<semitone_spotify::SpotifyError> for TokenError {
    fn from(err: semitone_spotify::SpotifyError) -> Self {
        Self::Spotify(err)
    }
}

impl<E: Into<InternalError>> From<E> for TokenError {
    fn from(err: E) -> Self {
        Self::Internal(err.into())
    }
}

impl SpotifyIntegration {
    /// A valid access token for `account`, refreshing (and storing) it if it
    /// is about to expire.
    pub(crate) async fn access_token(
        &self,
        db: &semitone_db::Database,
        account: &semitone_db::spotify_accounts::SpotifyAccount,
        now: OffsetDateTime,
    ) -> Result<AccessToken, TokenError> {
        if account.access_expires_at <= now + REFRESH_MARGIN {
            self.refreshed_token(db, account, now).await
        } else {
            Ok(self.open_access(account.user_id, &account.access_token)?)
        }
    }

    /// A newly refreshed access token for `account`, stored for later use.
    pub(crate) async fn refreshed_token(
        &self,
        db: &semitone_db::Database,
        account: &semitone_db::spotify_accounts::SpotifyAccount,
        now: OffsetDateTime,
    ) -> Result<AccessToken, TokenError> {
        let refresh = self.open_refresh(account.user_id, &account.refresh_token)?;
        let grant = self.client.refresh(&refresh).await?;
        let sealed = self.seal_grant(account.user_id, &grant, Some(&refresh), now)?;
        semitone_db::spotify_accounts::store_tokens(
            db.pool(),
            account.user_id,
            &sealed.access,
            &sealed.refresh,
            sealed.access_expires_at,
        )
        .await?;
        Ok(grant.access)
    }
}

/// A token grant, sealed for storage.
struct SealedTokens {
    access: SealedSecret,
    refresh: SealedSecret,
    access_expires_at: OffsetDateTime,
}

impl SpotifyIntegration {
    /// Seals a fresh grant. Spotify may omit the refresh token on refresh
    /// (meaning "keep using the old one"), hence `previous_refresh`.
    fn seal_grant(
        &self,
        user: UserId,
        grant: &TokenGrant,
        previous_refresh: Option<&RefreshToken>,
        now: OffsetDateTime,
    ) -> Result<SealedTokens, InternalError> {
        let refresh = grant
            .refresh
            .as_ref()
            .or(previous_refresh)
            .ok_or_else(|| InternalError::Sealing("Spotify granted no refresh token".into()))?;
        Ok(SealedTokens {
            access: self
                .sealer
                .seal_str(Purpose::SpotifyAccessToken(user), grant.access.expose())?,
            refresh: self
                .sealer
                .seal_str(Purpose::SpotifyRefreshToken(user), refresh.expose())?,
            access_expires_at: now + grant.expires_in,
        })
    }

    fn open_access(
        &self,
        user: UserId,
        sealed: &SealedSecret,
    ) -> Result<AccessToken, InternalError> {
        Ok(AccessToken::new(
            self.sealer
                .open_str(Purpose::SpotifyAccessToken(user), sealed)?,
        ))
    }

    fn open_refresh(
        &self,
        user: UserId,
        sealed: &SealedSecret,
    ) -> Result<RefreshToken, InternalError> {
        Ok(RefreshToken::new(
            self.sealer
                .open_str(Purpose::SpotifyRefreshToken(user), sealed)?,
        ))
    }
}
