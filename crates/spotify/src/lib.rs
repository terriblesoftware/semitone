//! A small, typed client for the parts of the Spotify Web API Semitone uses:
//! OAuth (authorization code flow with PKCE), the current user, and what is
//! playing right now.
//!
//! Responses are parsed into domain types at this boundary. Items that can't
//! be represented, such as local files or tracks without an id, come back as
//! [`Playback::Untracked`] and never reach the rest of the system half-valid.

mod client;
mod error;
mod history;
mod model;
mod oauth;
mod wire;

pub use client::{ClientId, ClientSecret, Endpoints, InvalidEndpoint, Spotify};
pub use error::SpotifyError;
pub use history::{HistoryEntry, InvalidHistory, parse_history};
pub use model::{
    AccessToken, CurrentTrack, Playback, RecentPlay, RefreshToken, SpotifyAlbum, SpotifyArtist,
    SpotifyTrack, SpotifyUser, TokenGrant, UntrackedReason,
};
pub use oauth::{AuthorizationCode, OAuthState, PkceVerifier, SCOPES};
