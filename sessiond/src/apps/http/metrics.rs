// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Prometheus metrics endpoint for the usrv station.
//!
//! Exposes a `/metrics` handler that snapshots live session-server
//! state at scrape time and encodes the registry in the OpenMetrics
//! text format.  Engine-side metrics (ports, links, routing) return
//! with the protocol engine's gRPC surface — they are absent here,
//! never fabricated.

use std::sync::Arc;

use axum::extract::{Extension, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use prometheus_client::encoding::text;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::registry::Registry;

/// Session-server metrics registry.
pub struct Metrics {
    registry: Registry,
    uptime: Gauge,
    sessions: Gauge,
    streams: Gauge,
}

impl Metrics {
    /// Build the registry and register all gauges.
    pub fn new() -> Self {
        let mut registry = Registry::default();

        let uptime = Gauge::default();
        registry.register("usrv_node_uptime_seconds", "Station uptime in seconds", uptime.clone());

        let sessions = Gauge::default();
        registry.register("usrv_node_sessions", "Number of active sessions", sessions.clone());

        let streams = Gauge::default();
        registry.register("usrv_node_streams", "Number of active event streams", streams.clone());

        Self { registry, uptime, sessions, streams }
    }

    /// Encode the registry in OpenMetrics text format.
    pub fn encode(&self) -> String {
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
pub async fn handle_metrics(
    State(state): State<super::HttpState>,
    Extension(metrics): Extension<Arc<Metrics>>,
) -> impl IntoResponse {
    let counts = state.engine.sessions.view().counts();
    metrics.uptime.set(state.uptime().as_secs());
    metrics.sessions.set(counts.sessions as i64);
    metrics.streams.set(counts.streams as i64);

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
    use super::*;

    #[test]
    fn metrics_registry_encodes() {
        let metrics = Metrics::new();
        let encoded = metrics.encode();
        assert!(encoded.contains("usrv_node_uptime_seconds"));
        assert!(encoded.contains("usrv_node_sessions"));
        assert!(encoded.contains("usrv_node_streams"));
    }

    #[test]
    fn gauges_update() {
        let metrics = Metrics::new();
        metrics.uptime.set(120);
        metrics.sessions.set(3);
        let encoded = metrics.encode();
        assert!(encoded.contains("usrv_node_uptime_seconds 120"));
        assert!(encoded.contains("usrv_node_sessions 3"));
    }
}
