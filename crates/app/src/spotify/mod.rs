//! The Spotify integration: connecting accounts, and polling playback.

mod connect;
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
pub use poller::SpotifyPoller;

use crate::{
    InternalError,
    crypto::{Purpose, Sealer, SealingKey},
};

/// Everything needed to enable the Spotify integration.
#[derive(Debug, Clone)]
pub struct SpotifySettings {
    pub client_id: ClientId,
    pub client_secret: ClientSecret,
    /// The OAuth callback: `{public_url}/connections/spotify/callback`.
    pub redirect_uri: Url,
    pub endpoints: Endpoints,
    /// Seals tokens at rest.
    pub sealing_key: SealingKey,
}

/// A configured integration, shared by the connect flow and the poller.
#[derive(Debug, Clone)]
pub(crate) struct SpotifyIntegration {
    client: Spotify,
    sealer: Sealer,
}

impl SpotifyIntegration {
    pub(crate) fn new(settings: SpotifySettings) -> Result<Self, InternalError> {
        let client = Spotify::new(
            settings.client_id,
            settings.client_secret,
            settings.redirect_uri,
            settings.endpoints,
        )
        .map_err(|e| InternalError::Startup(format!("cannot build the Spotify client: {e}")))?;
        Ok(Self {
            client,
            sealer: Sealer::new(&settings.sealing_key),
        })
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
