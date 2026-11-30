//! OpenID Connect sign-in for Semitone, as a relying party using the
//! authorization code flow with PKCE, a `state` bound to the session, and a
//! `nonce` bound to the ID token. The ID token's signature, issuer,
//! audience, expiry and nonce are all verified (by `openidconnect`) before
//! any identity is trusted.
//!
//! HTTP goes through the workspace's `reqwest` client, with redirects
//! disabled as the OAuth security best practice recommends.

use std::time::Duration;

use openidconnect::{
    AuthenticationFlow, AuthorizationCode, ClientId, ClientSecret, CsrfToken, HttpRequest,
    HttpResponse, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope,
    TokenResponse as _,
    core::{CoreClient, CoreProviderMetadata, CoreResponseType},
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// How to reach an OpenID provider, and who this instance is to it.
#[derive(Debug, Clone)]
pub struct OidcSettings {
    pub issuer: Url,
    pub client_id: String,
    pub client_secret: String,
    /// Where the provider sends people back (`…/login/oidc/callback`).
    pub redirect: Url,
}

#[derive(Debug, Error)]
pub enum OidcError {
    #[error("the OpenID provider could not be reached or described itself incorrectly: {0}")]
    Discovery(String),
    #[error("the sign-in response did not match the request (state)")]
    StateMismatch,
    #[error("the OpenID provider refused the sign-in: {0}")]
    Exchange(String),
    #[error("the provider returned no valid ID token: {0}")]
    InvalidToken(String),
}

/// Who signed in, as their provider vouches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The provider's issuer identifier.
    pub issuer: String,
    /// The account's stable identifier at that provider.
    pub subject: String,
    /// The username they prefer, if the provider shares it.
    pub preferred_username: Option<String>,
    /// Their email address, only if the provider has verified it.
    pub email: Option<String>,
}

/// What must survive between sending someone to the provider and their
/// return: kept in their session, never shown to anyone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pending {
    state: String,
    nonce: String,
    verifier: String,
}

/// A discovered provider. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Oidc {
    metadata: CoreProviderMetadata,
    settings: OidcSettings,
    http: reqwest::Client,
}

#[derive(Debug, Error)]
enum HttpError {
    #[error(transparent)]
    Request(#[from] reqwest::Error),
    #[error(transparent)]
    Response(#[from] http::Error),
}

/// Performs one request for `openidconnect` through `reqwest`.
async fn send(http: reqwest::Client, request: HttpRequest) -> Result<HttpResponse, HttpError> {
    let (parts, body) = request.into_parts();
    let response = http
        .request(parts.method, parts.uri.to_string())
        .headers(parts.headers)
        .body(body)
        .send()
        .await?;
    let mut builder = http::Response::builder().status(response.status());
    for (name, value) in response.headers() {
        builder = builder.header(name, value);
    }
    let body = response.bytes().await?.to_vec();
    Ok(builder.body(body)?)
}

impl Oidc {
    /// Reads the provider's discovery document.
    pub async fn discover(settings: OidcSettings) -> Result<Self, OidcError> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| OidcError::Discovery(e.to_string()))?;
        let issuer = IssuerUrl::new(settings.issuer.as_str().trim_end_matches('/').to_owned())
            .map_err(|e| OidcError::Discovery(e.to_string()))?;
        let client = http.clone();
        let metadata =
            CoreProviderMetadata::discover_async(issuer, &|request| send(client.clone(), request))
                .await
                .map_err(|e| OidcError::Discovery(e.to_string()))?;
        Ok(Self {
            metadata,
            settings,
            http,
        })
    }

    fn client(
        &self,
    ) -> Result<
        CoreClient<
            openidconnect::EndpointSet,
            openidconnect::EndpointNotSet,
            openidconnect::EndpointNotSet,
            openidconnect::EndpointNotSet,
            openidconnect::EndpointMaybeSet,
            openidconnect::EndpointMaybeSet,
        >,
        OidcError,
    > {
        let redirect = RedirectUrl::new(self.settings.redirect.to_string())
            .map_err(|e| OidcError::Discovery(e.to_string()))?;
        Ok(CoreClient::from_provider_metadata(
            self.metadata.clone(),
            ClientId::new(self.settings.client_id.clone()),
            Some(ClientSecret::new(self.settings.client_secret.clone())),
        )
        .set_redirect_uri(redirect))
    }

    /// Where to send someone to sign in, and what to remember until they
    /// return.
    pub fn begin(&self) -> Result<(Url, Pending), OidcError> {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = self
            .client()?
            .authorize_url(
                AuthenticationFlow::<CoreResponseType>::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .add_scope(Scope::new("openid".into()))
            .add_scope(Scope::new("profile".into()))
            .add_scope(Scope::new("email".into()))
            .set_pkce_challenge(challenge)
            .url();
        let pending = Pending {
            state: state.secret().clone(),
            nonce: nonce.secret().clone(),
            verifier: verifier.secret().clone(),
        };
        Ok((url, pending))
    }

    /// Completes a sign-in: checks `state`, redeems `code`, and verifies the
    /// ID token.
    pub async fn complete(
        &self,
        pending: Pending,
        code: &str,
        state: &str,
    ) -> Result<Identity, OidcError> {
        // Constant-time comparison is unnecessary: the state is single-use
        // and bound to the session that started the flow.
        if pending.state != state {
            return Err(OidcError::StateMismatch);
        }
        let client = self.client()?;
        let http = self.http.clone();
        let token = client
            .exchange_code(AuthorizationCode::new(code.to_owned()))
            .map_err(|e| OidcError::Exchange(e.to_string()))?
            .set_pkce_verifier(PkceCodeVerifier::new(pending.verifier))
            .request_async(&|request| send(http.clone(), request))
            .await
            .map_err(|e| OidcError::Exchange(e.to_string()))?;
        let id_token = token
            .id_token()
            .ok_or_else(|| OidcError::InvalidToken("none returned".into()))?;
        let claims = id_token
            .claims(&client.id_token_verifier(), &Nonce::new(pending.nonce))
            .map_err(|e| OidcError::InvalidToken(e.to_string()))?;
        Ok(Identity {
            issuer: claims.issuer().as_str().to_owned(),
            subject: claims.subject().as_str().to_owned(),
            preferred_username: claims.preferred_username().map(|u| u.as_str().to_owned()),
            email: claims
                .email()
                .filter(|_| claims.email_verified() == Some(true))
                .map(|e| e.as_str().to_owned()),
        })
    }
}
