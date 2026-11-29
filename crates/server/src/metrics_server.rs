//! Prometheus metrics, served on their own listener (`metrics_bind`) so
//! they never appear on the public site.

use std::{net::SocketAddr, time::Duration};

use anyhow::Context as _;
use axum::{Router, http::header, response::IntoResponse, routing::get};
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};
use tokio::{net::TcpListener, task::JoinHandle};

/// How often histograms are compacted.
const UPKEEP_INTERVAL: Duration = Duration::from_secs(5);
/// Request latency buckets, in seconds.
const LATENCY_BUCKETS: [f64; 10] = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 10.0];

/// Installs the recorder and serves `/metrics` on `bind`.
pub(crate) async fn serve(bind: SocketAddr) -> anyhow::Result<[JoinHandle<()>; 2]> {
    let handle = PrometheusBuilder::new()
        .set_buckets_for_metric(
            Matcher::Full("semitone_http_request_duration_seconds".into()),
            &LATENCY_BUCKETS,
        )
        .context("invalid metric buckets")?
        .install_recorder()
        .context("could not install the metrics recorder")?;
    describe();

    let upkeep = handle.clone();
    let upkeep = tokio::spawn(async move {
        let mut interval = tokio::time::interval(UPKEEP_INTERVAL);
        loop {
            interval.tick().await;
            upkeep.run_upkeep();
        }
    });

    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("could not listen on {bind} for metrics"))?;
    tracing::info!(address = %listener.local_addr()?, "serving metrics at /metrics");
    let router = Router::new().route("/metrics", get(move || std::future::ready(render(&handle))));
    let server = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, router).await {
            tracing::error!(error = %err, "metrics server stopped");
        }
    });
    Ok([upkeep, server])
}

fn render(handle: &PrometheusHandle) -> impl IntoResponse + use<> {
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        handle.render(),
    )
}

fn describe() {
    metrics::describe_counter!(
        "semitone_http_requests_total",
        "HTTP requests, by method, route template and status."
    );
    metrics::describe_histogram!(
        "semitone_http_request_duration_seconds",
        metrics::Unit::Seconds,
        "HTTP request latency, by method and route template."
    );
    metrics::describe_counter!(
        "semitone_listens_recorded_total",
        "Listens recorded, by origin."
    );
    metrics::describe_counter!(
        "semitone_jobs_total",
        "Background job runs, by kind and outcome."
    );
    metrics::describe_counter!(
        "semitone_polls_total",
        "Provider polls, by provider and outcome."
    );
}
