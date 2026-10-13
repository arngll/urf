// SPDX-License-Identifier: ISC

//! Prometheus metrics endpoint for the sessiond station.
//!
//! Exposes a `/metrics` handler that snapshots live session-server
//! state at scrape time and encodes the registry in the OpenMetrics
//! text format.  Engine-side metrics (ports, links, routing) return
//! with the protocol engine's gRPC surface — they are absent here,
//! never fabricated.

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use axum::extract::{Extension, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use prometheus_client::encoding::text;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::registry::Registry;

/// Session-server metrics registry.
pub struct Metrics {
    registry: Registry,
    uptime: Gauge<f64, AtomicU64>,
    sessions: Gauge,
}

impl Metrics {
    /// Build the registry and register all gauges.
    pub fn new() -> Self {
        let mut registry = Registry::default();

        let uptime = Gauge::default();
        registry.register("ubbnode_uptime_seconds", "Station uptime in seconds", uptime.clone());

        let sessions = Gauge::default();
        registry.register("ubbnode_sessions", "Number of active sessions", sessions.clone());

        Self { registry, uptime, sessions }
    }

    pub(crate) fn record(&self, uptime: Duration, sessions: usize) {
        self.uptime.set(uptime.as_secs_f64());
        self.sessions.set(i64::try_from(sessions).unwrap_or(i64::MAX));
    }

    /// Encode the registry in OpenMetrics text format.
    pub(crate) fn encode(&self) -> String {
        let mut buf = String::new();
        text::encode(&mut buf, &self.registry).expect("encoding to String never fails");
        buf
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

/// Axum handler for `GET /metrics`.
pub(crate) async fn handle_metrics(
    State(state): State<super::HttpState>,
    Extension(metrics): Extension<Arc<Metrics>>,
) -> impl IntoResponse {
    metrics.record(state.uptime(state.clock.now()), state.engine.sessions.view().len());

    let body = metrics.encode();

    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/openmetrics-text; version=1.0.0; charset=utf-8")],
        body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn uptime_is_exported_in_fractional_seconds_beside_the_session_count() {
        let metrics = Metrics::new();
        metrics.record(Duration::from_millis(90_500), 3);
        assert_eq!(
            metrics.encode(),
            "# HELP ubbnode_uptime_seconds Station uptime in seconds.\n\
             # TYPE ubbnode_uptime_seconds gauge\n\
             ubbnode_uptime_seconds 90.5\n\
             # HELP ubbnode_sessions Number of active sessions.\n\
             # TYPE ubbnode_sessions gauge\n\
             ubbnode_sessions 3\n\
             # EOF\n"
        );
    }
}
