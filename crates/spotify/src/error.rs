use reqwest::StatusCode;
use thiserror::Error;
use time::Duration;

/// Everything that can go wrong talking to Spotify, classified by what the
/// caller should do about it.
#[derive(Debug, Error)]
pub enum SpotifyError {
    /// The authorization code or refresh token is no longer valid (expired,
    /// already used, or the user revoked access). Reconnect required.
    #[error("Spotify rejected the grant: {0}")]
    InvalidGrant(String),
    /// The access token was rejected; refresh it and retry.
    #[error("Spotify rejected the access token")]
    Unauthorized,
    /// The request was refused, e.g. because the user is not on a
    /// development-mode app's allowlist.
    #[error("Spotify refused the request: {0}")]
    Forbidden(String),
    #[error("Spotify rate limit reached")]
    RateLimited { retry_after: Option<Duration> },
    /// Spotify is having trouble; retry later.
    #[error("Spotify is unavailable ({0})")]
    Unavailable(StatusCode),
    /// The request never completed (network, TLS, timeout).
    #[error("could not reach Spotify")]
    Transport(#[from] reqwest::Error),
    /// Spotify answered in a way this client does not understand.
    #[error("unexpected response from Spotify ({status}): {detail}")]
    Unexpected { status: StatusCode, detail: String },
}

impl SpotifyError {
    /// Whether the failure is worth retrying later as-is.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Unavailable(_) | Self::Transport(_)
        )
    }
}
