//! OpenTelemetry metrics for the daemon.
//!
//! When enabled, registers counters that are pushed to an OTLP
//! collector.  Exporter configuration comes from standard OTel
//! environment variables (OTEL_EXPORTER_OTLP_ENDPOINT, etc.).
//!
//! Mirrors the pattern used by timberwolf's metrics module.

use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result};
use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Gauge, Meter, UpDownCounter};
use protocol::ax25::state::TimerId;

use crate::port::Name;

/// Global metrics handle, initialized once at startup.
static METRICS: OnceLock<Metrics> = OnceLock::new();

/// All daemon metrics instruments.
struct Metrics {
    frames_received: Counter<u64>,
    frames_transmitted: Counter<u64>,
    frames_dropped: Counter<u64>,
    acks_not_awaited: Counter<u64>,
    links_created: Counter<u64>,
    links_torn_down: Counter<u64>,
    timer_fires: Counter<u64>,
    grpc_errors: Counter<u64>,
    links_active: UpDownCounter<i64>,
    modem_connected: Gauge<u64>,
    port_queue_depth: Gauge<u64>,
}

/// Initialize the OTel metrics pipeline with an OTLP exporter.
///
/// Call once at startup.  Returns the `SdkMeterProvider` which must
/// be kept alive for the lifetime of the program (dropping it shuts
/// down the pipeline).
pub(crate) fn init() -> Result<opentelemetry_sdk::metrics::SdkMeterProvider> {
    let provider = urf::telemetry::meter_provider().context("building OTLP metric exporter")?;

    let meter = opentelemetry::global::meter("packetd");
    let metrics = create_instruments(&meter);
    METRICS.set(metrics).map_err(|_| anyhow::anyhow!("metrics already initialized"))?;

    Ok(provider)
}

fn create_instruments(meter: &Meter) -> Metrics {
    Metrics {
        frames_received: meter
            .u64_counter("packetd.frames.received")
            .with_description("Total frames received from modem")
            .build(),
        frames_transmitted: meter
            .u64_counter("packetd.frames.transmitted")
            .with_description("Total frames transmitted to modem")
            .build(),
        frames_dropped: meter
            .u64_counter("packetd.frames.dropped")
            .with_description("Frames dropped due to backpressure or unknown channel")
            .build(),
        acks_not_awaited: meter
            .u64_counter("packetd.arngll.acks_not_awaited")
            .with_description("ARNGLL frames that asked for an Ack and went once for want of room")
            .build(),
        links_created: meter
            .u64_counter("packetd.links.created")
            .with_description("AX.25 links created (transitioned out of Disconnected)")
            .build(),
        links_torn_down: meter
            .u64_counter("packetd.links.torn_down")
            .with_description("AX.25 links torn down (terminal indication)")
            .build(),
        timer_fires: meter
            .u64_counter("packetd.timer.fires")
            .with_description("Timer expiration events")
            .build(),
        grpc_errors: meter
            .u64_counter("packetd.grpc.errors")
            .with_description("gRPC communication errors")
            .build(),
        links_active: meter
            .i64_up_down_counter("packetd.links.active")
            .with_description("Links up right now, by port")
            .build(),
        modem_connected: meter
            .u64_gauge("packetd.modem.connected")
            .with_description("1 while the modem's receive stream is up, else 0")
            .build(),
        port_queue_depth: meter
            .u64_gauge("packetd.port.queue_depth")
            .with_description("Frames waiting for the port thread, by channel")
            .build(),
    }
}

// ---------------------------------------------------------------------------
// Recording functions — no-ops when metrics are not initialized
// ---------------------------------------------------------------------------

/// Increment a counter with a single attribute, if metrics are active.
fn count(counter: &Counter<u64>, attrs: &[KeyValue]) {
    counter.add(1, attrs);
}

/// The port a frame or a link is counted under: a reference to the
/// name, not a copy of it.
fn labeled(port: &Name) -> KeyValue {
    KeyValue::new("port", port.shared())
}

/// Record a received frame.
pub(crate) fn record_frame_received(port: &Name) {
    if let Some(m) = METRICS.get() {
        count(&m.frames_received, &[labeled(port)]);
    }
}

/// Record a transmitted frame.
pub(crate) fn record_frame_transmitted(port: &Name) {
    if let Some(m) = METRICS.get() {
        count(&m.frames_transmitted, &[labeled(port)]);
    }
}

pub(crate) fn record_ack_not_awaited() {
    if let Some(m) = METRICS.get() {
        count(&m.acks_not_awaited, &[]);
    }
}

/// Record a dropped frame (backpressure or unknown channel).
pub(crate) fn record_frame_dropped(reason: &'static str) {
    if let Some(m) = METRICS.get() {
        count(&m.frames_dropped, &[KeyValue::new("reason", reason)]);
    }
}

/// Record a new link creation.
pub(crate) fn record_link_created(port: &Name) {
    if let Some(m) = METRICS.get() {
        let attrs = [labeled(port)];
        count(&m.links_created, &attrs);
        m.links_active.add(1, &attrs);
    }
}

/// Record a link teardown.
pub(crate) fn record_link_torn_down(port: &Name) {
    if let Some(m) = METRICS.get() {
        let attrs = [labeled(port)];
        count(&m.links_torn_down, &attrs);
        m.links_active.add(-1, &attrs);
    }
}

/// Record whether a modem's receive stream is up: a gauge, so an
/// operator reads the state rather than differencing reconnects.
pub(crate) fn record_modem_connected(modem: &str, up: bool) {
    if let Some(m) = METRICS.get() {
        m.modem_connected.record(u64::from(up), &[KeyValue::new("modem", modem.to_string())]);
    }
}

/// Record how many frames wait for a port's thread on `channel`.
pub(crate) fn record_port_queue_depth(channel: &Arc<str>, depth: usize) {
    if let Some(m) = METRICS.get() {
        m.port_queue_depth.record(depth as u64, &[KeyValue::new("channel", Arc::clone(channel))]);
    }
}

/// Record a timer fire.
pub(crate) fn record_timer_fire(port: &Name, timer: TimerId) {
    if let Some(m) = METRICS.get() {
        count(&m.timer_fires, &[labeled(port), KeyValue::new("timer", timer.name())]);
    }
}

/// Record a gRPC error.
pub(crate) fn record_grpc_error(operation: &'static str) {
    if let Some(m) = METRICS.get() {
        count(&m.grpc_errors, &[KeyValue::new("operation", operation)]);
    }
}
