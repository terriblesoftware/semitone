//! Semitone's HTTP interface: server-rendered HTML, progressively enhanced
//! with htmx.
//!
//! Handlers are thin: they parse requests into domain values, call one use
//! case on [`App`], and render the outcome. All policy lives below this crate.
//!
//! Cross-cutting protections, applied once for every route:
//! - **CSRF**: Fetch-Metadata/Origin verification (no token state), plus
//!   `SameSite=Lax` session cookies.
//! - **Sessions**: server-side, stored in Postgres; the cookie holds only an
//!   opaque id. Session ids are cycled on sign-in.
//! - **Headers**: a strict Content-Security-Policy and related hardening.

mod api;
mod art;
mod assets;
mod auth;
mod edit_form;
mod error;
mod extract;
mod flash;
mod form;
mod format;
mod htmx;
mod page;
mod public_url;
mod redirect;
mod request_metrics;
mod routes;

pub use public_url::{PublicUrl, PublicUrlError};

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    extract::FromRef,
    http::{HeaderName, HeaderValue, StatusCode, header},
};
use semitone_app::App;
use thiserror::Error;
use tower::ServiceBuilder;
use tower_http::{
    compression::CompressionLayer, csrf::CsrfLayer, set_header::SetResponseHeaderLayer,
    timeout::TimeoutLayer, trace::TraceLayer,
};
use tower_sessions::{ExpiredDeletion, Expiry, SessionManagerLayer, cookie::SameSite};
use tower_sessions_sqlx_store::PostgresStore;

/// How the web interface is exposed to the world.
#[derive(Debug, Clone)]
pub struct WebConfig {
    /// Determines cookie security, the trusted CSRF origin, and absolute
    /// links (such as invite links).
    pub public_url: PublicUrl,
    /// Signing in through an OpenID provider, if configured.
    pub oidc: Option<Arc<SingleSignOn>>,
}

/// An OpenID provider people can sign in with.
#[derive(Debug)]
pub struct SingleSignOn {
    /// What the sign-in button calls it, e.g. "Authelia".
    pub label: String,
    pub settings: semitone_oidc::OidcSettings,
    /// Discovered on first use (and retried until it works), so a provider
    /// that is down at startup does not stop Semitone.
    discovered: tokio::sync::OnceCell<semitone_oidc::Oidc>,
}

impl SingleSignOn {
    #[must_use]
    pub fn new(label: String, settings: semitone_oidc::OidcSettings) -> Self {
        Self {
            label,
            settings,
            discovered: tokio::sync::OnceCell::new(),
        }
    }

    /// The provider, discovering it if needed.
    pub(crate) async fn provider(&self) -> Result<&semitone_oidc::Oidc, semitone_oidc::OidcError> {
        self.discovered
            .get_or_try_init(|| semitone_oidc::Oidc::discover(self.settings.clone()))
            .await
    }
}

/// Where the OpenID provider sends people back.
pub const OIDC_CALLBACK_PATH: &str = "/login/oidc/callback";

#[derive(Debug, Error)]
pub enum SetupError {
    #[error("could not prepare the session store")]
    Sessions(#[source] tower_sessions_sqlx_store::sqlx::Error),
    #[error("the public URL cannot be used as a trusted origin: {0}")]
    TrustedOrigin(String),
}

/// State shared by every handler.
#[derive(Debug, Clone)]
pub(crate) struct WebState {
    pub(crate) app: App,
    pub(crate) config: Arc<WebConfig>,
}

impl FromRef<WebState> for App {
    fn from_ref(state: &WebState) -> Self {
        state.app.clone()
    }
}

/// The assembled web interface.
#[derive(Debug)]
pub struct Web {
    pub router: Router,
    pub session_janitor: SessionJanitor,
}

/// How long a session survives without activity.
const SESSION_INACTIVITY_LIMIT: time::Duration = time::Duration::days(30);
/// Requests running longer than this are aborted.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

impl Web {
    pub async fn new(app: App, config: WebConfig) -> Result<Self, SetupError> {
        let store = PostgresStore::new(app.database().pool().clone());
        store.migrate().await.map_err(SetupError::Sessions)?;

        let sessions = SessionManagerLayer::new(store.clone())
            .with_name("semitone_session")
            .with_secure(config.public_url.is_https())
            .with_http_only(true)
            .with_same_site(SameSite::Lax)
            .with_expiry(Expiry::OnInactivity(SESSION_INACTIVITY_LIMIT));

        let csrf = CsrfLayer::new()
            .add_trusted_origin(config.public_url.origin())
            .map_err(|e| SetupError::TrustedOrigin(format!("{e:?}")))?;

        let router = routes::router()
            // Per matched route, where the route template is known.
            .route_layer(axum::middleware::from_fn(request_metrics::track))
            .layer(
                ServiceBuilder::new()
                    .layer(TraceLayer::new_for_http())
                    .layer(TimeoutLayer::with_status_code(
                        StatusCode::SERVICE_UNAVAILABLE,
                        REQUEST_TIMEOUT,
                    ))
                    .layer(CompressionLayer::new())
                    .layer(security_header(
                        header::CONTENT_SECURITY_POLICY,
                        "default-src 'self'; img-src 'self' https: data:; style-src 'self'; \
                         script-src 'self'; object-src 'none'; base-uri 'none'; \
                         form-action 'self'; frame-ancestors 'none'",
                    ))
                    .layer(security_header(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
                    .layer(security_header(header::REFERRER_POLICY, "same-origin"))
                    .layer(security_header(header::X_FRAME_OPTIONS, "DENY"))
                    .layer(csrf)
                    .layer(sessions),
            )
            .with_state(WebState {
                app,
                config: Arc::new(config),
            });

        Ok(Self {
            router,
            session_janitor: SessionJanitor(store),
        })
    }
}

fn security_header(name: HeaderName, value: &'static str) -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::if_not_present(name, HeaderValue::from_static(value))
}

/// Periodically deletes expired sessions from the store.
#[derive(Debug)]
pub struct SessionJanitor(PostgresStore);

impl SessionJanitor {
    /// Runs forever, sweeping every `period`. Failures are logged and retried
    /// on the next sweep rather than ending the task.
    pub async fn run(self, period: Duration) {
        let mut interval = tokio::time::interval(period);
        loop {
            interval.tick().await;
            if let Err(err) = self.0.delete_expired().await {
                tracing::warn!(error = %err, "failed to delete expired sessions");
            }
        }
    }
}
