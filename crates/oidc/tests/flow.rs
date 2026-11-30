//! The sign-in flow against a fake OpenID provider with a real signing key.

use openidconnect::{
    Audience, EmptyAdditionalClaims, EndUserEmail, EndUserUsername, IssuerUrl, JsonWebKeyId, Nonce,
    PrivateSigningKey as _, StandardClaims, SubjectIdentifier,
    core::{CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey},
};
use semitone_oidc::{Oidc, OidcError, OidcSettings};
use serde_json::json;
use url::Url;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, method, path},
};

struct Provider {
    server: MockServer,
    key: CoreRsaPrivateSigningKey,
}

impl Provider {
    async fn start() -> Self {
        let server = MockServer::start().await;
        let key = CoreRsaPrivateSigningKey::from_pem(
            include_str!("test-key.pem"),
            Some(JsonWebKeyId::new("k1".into())),
        )
        .unwrap();
        let issuer = server.uri();
        Mock::given(method("GET"))
            .and(path("/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": format!("{issuer}/token"),
                "jwks_uri": format!("{issuer}/jwks"),
                "response_types_supported": ["code"],
                "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["RS256"]
            })))
            .mount(&server)
            .await;
        Self::remount(&server, &key).await;
        Self { server, key }
    }

    async fn oidc(&self) -> Oidc {
        Oidc::discover(OidcSettings {
            issuer: Url::parse(&self.server.uri()).unwrap(),
            client_id: "semitone".into(),
            client_secret: "secret".into(),
            redirect: Url::parse("https://music.example.org/login/oidc/callback").unwrap(),
        })
        .await
        .unwrap()
    }

    /// Answers the code exchange with an ID token for `nonce`.
    async fn issue(&self, nonce: &str, email_verified: bool) {
        let now = chrono::Utc::now();
        let claims = CoreIdTokenClaims::new(
            IssuerUrl::new(self.server.uri()).unwrap(),
            vec![Audience::new("semitone".into())],
            now + chrono::Duration::hours(1),
            now,
            StandardClaims::new(SubjectIdentifier::new("user-123".into()))
                .set_preferred_username(Some(EndUserUsername::new("clara".into())))
                .set_email(Some(EndUserEmail::new("clara@example.org".into())))
                .set_email_verified(Some(email_verified)),
            EmptyAdditionalClaims {},
        )
        .set_nonce(Some(Nonce::new(nonce.into())));
        let id_token = CoreIdToken::new(
            claims,
            &self.key,
            CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
            None,
            None,
        )
        .unwrap();
        // Only the keys and this token matter from here on.
        self.server.reset().await;
        Self::remount(&self.server, &self.key).await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(body_string_contains("code=the-code"))
            .and(body_string_contains("code_verifier="))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "a", "token_type": "Bearer", "expires_in": 3600, "id_token": id_token.to_string()
            })))
            .mount(&self.server)
            .await;
    }

    /// Serves the provider's signing keys.
    async fn remount(server: &MockServer, key: &CoreRsaPrivateSigningKey) {
        Mock::given(method("GET"))
            .and(path("/jwks"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "keys": [key.as_verification_key()] })),
            )
            .mount(server)
            .await;
    }
}

fn query(url: &Url, name: &str) -> String {
    url.query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
        .unwrap()
}

#[tokio::test]
async fn a_verified_sign_in_yields_the_identity() {
    let provider = Provider::start().await;
    let oidc = provider.oidc().await;
    let (url, pending) = oidc.begin().unwrap();
    assert!(
        url.as_str()
            .starts_with(&format!("{}/authorize?", provider.server.uri()))
    );
    assert_eq!(query(&url, "code_challenge_method"), "S256");
    assert!(query(&url, "scope").contains("openid"));
    provider.issue(&query(&url, "nonce"), true).await;

    let identity = oidc
        .complete(pending, "the-code", &query(&url, "state"))
        .await
        .unwrap();
    assert_eq!(identity.issuer, provider.server.uri());
    assert_eq!(identity.subject, "user-123");
    assert_eq!(identity.preferred_username.as_deref(), Some("clara"));
    assert_eq!(identity.email.as_deref(), Some("clara@example.org"));
}

#[tokio::test]
async fn forged_states_nonces_and_unverified_emails_are_not_trusted() {
    let provider = Provider::start().await;
    let oidc = provider.oidc().await;

    let (url, pending) = oidc.begin().unwrap();
    provider.issue(&query(&url, "nonce"), true).await;
    assert!(matches!(
        oidc.complete(pending, "the-code", "forged").await,
        Err(OidcError::StateMismatch)
    ));

    let (url, pending) = oidc.begin().unwrap();
    provider.issue("someone-elses-nonce", true).await;
    assert!(matches!(
        oidc.complete(pending, "the-code", &query(&url, "state"))
            .await,
        Err(OidcError::InvalidToken(_))
    ));

    let (url, pending) = oidc.begin().unwrap();
    provider.issue(&query(&url, "nonce"), false).await;
    let identity = oidc
        .complete(pending, "the-code", &query(&url, "state"))
        .await
        .unwrap();
    assert_eq!(identity.email, None, "an unverified email is not used");
}
