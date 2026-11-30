//! The Semitone server: loads configuration, wires the layers together,
//! and runs until asked to stop.

mod config;
mod metrics_server;

use std::{process::ExitCode, time::Duration};

use anyhow::Context as _;
use semitone_app::{App, Settings};
use semitone_db::Database;
use semitone_web::{SingleSignOn, Web, WebConfig};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use crate::config::Config;

/// Log filter used when `RUST_LOG` is unset. Postgres `NOTICE`s (such as
/// "relation already exists, skipping" from idempotent migrations) are noise.
const DEFAULT_LOG_FILTER: &str = "info,sqlx::postgres::notice=warn";

/// How often expired sessions are swept from the database.
const SESSION_SWEEP_INTERVAL: Duration = Duration::from_secs(15 * 60);

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_FILTER)),
        )
        .init();

    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!("{err:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<()> {
    let config = Config::load().context("invalid configuration")?;

    let db = Database::connect(
        config.database.url.expose(),
        config.database.max_connections.get(),
    )
    .await
    .context("could not connect to the database")?;
    db.migrate()
        .await
        .context("could not migrate the database")?;

    // Installed before anything records, so no early metric is lost.
    let metrics = match config.metrics_bind {
        Some(bind) => Some(metrics_server::serve(bind).await?),
        None => None,
    };
    let app = App::new(
        db,
        Settings {
            registration: config.registration,
            sealing_key: config.sealing_key.clone(),
            spotify: config.spotify.clone(),
            musicbrainz: config.musicbrainz.clone(),
            lastfm: config.lastfm.clone(),
        },
    )
    .context("could not initialise the application")?;
    let poller = app.spotify().poller();
    let jobs = app.clone();
    let jellyfin = app.jellyfin().poller();
    let web = Web::new(
        app,
        WebConfig {
            public_url: config.public_url.clone(),
            oidc: config
                .oidc
                .clone()
                .map(|(name, settings)| std::sync::Arc::new(SingleSignOn::new(name, settings))),
        },
    )
    .await
    .context("could not initialise the web interface")?;

    let janitor = tokio::spawn(web.session_janitor.run(SESSION_SWEEP_INTERVAL));
    if poller.is_none() {
        tracing::info!("Spotify is not configured; listening will not be tracked");
    }
    let poller = poller.map(|poller| tokio::spawn(poller.run()));
    let jellyfin = jellyfin.map(|poller| tokio::spawn(poller.run()));
    let worker = tokio::spawn(async move { jobs.jobs().run().await });

    let listener = TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("could not listen on {}", config.bind))?;
    tracing::info!(
        address = %listener.local_addr()?,
        public_url = %config.public_url,
        registration = ?config.registration,
        "semitone is listening"
    );

    axum::serve(listener, web.router)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("server error")?;

    janitor.abort();
    for task in metrics.into_iter().flatten() {
        task.abort();
    }
    // Safe to stop mid-job: claims expire and every job is idempotent.
    worker.abort();
    if let Some(jellyfin) = jellyfin {
        jellyfin.abort();
    }
    if let Some(poller) = poller {
        // Safe to stop mid-poll: claims expire and engine state is transactional.
        poller.abort();
    }
    tracing::info!("semitone stopped");
    Ok(())
}

/// Resolves on Ctrl-C or SIGTERM (as sent by systemd on stop).
async fn shutdown_signal() {
    let interrupt = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %err, "cannot listen for Ctrl-C");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::error!(error = %err, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = interrupt => {},
        () = terminate => {},
    }
    tracing::info!("shutting down");
}
