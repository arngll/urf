//! OpenTelemetry metrics for the daemon.
//!
//! When enabled, registers counters that are pushed to an OTLP
//! collector.  Exporter configuration comes from standard OTel
//! environment variables (OTEL_EXPORTER_OTLP_ENDPOINT, etc.).
//!
//! Mirrors the pattern used by timberwolf's metrics module.

use std::sync::OnceLock;

use anyhow::{Context, Result};
use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Meter};

/// Global metrics handle, initialized once at startup.
static METRICS: OnceLock<Metrics> = OnceLock::new();

/// All daemon metrics instruments.
struct Metrics {
    frames_received: Counter<u64>,
    frames_transmitted: Counter<u64>,
    frames_dropped: Counter<u64>,
    links_created: Counter<u64>,
    links_torn_down: Counter<u64>,
    timer_fires: Counter<u64>,
    grpc_errors: Counter<u64>,
}

/// Initialize the OTel metrics pipeline with an OTLP exporter.
///
/// Call once at startup.  Returns the `SdkMeterProvider` which must
/// be kept alive for the lifetime of the program (dropping it shuts
/// down the pipeline).
pub fn init() -> Result<opentelemetry_sdk::metrics::SdkMeterProvider> {
    if METRICS.get().is_some() {
        anyhow::bail!("metrics already initialized");
    }
    use opentelemetry_sdk::metrics::SdkMeterProvider;

    let exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_tonic()
        .build()
        .context("building OTLP metric exporter")?;

    let reader = opentelemetry_sdk::metrics::PeriodicReader::builder(exporter).build();

    let provider = SdkMeterProvider::builder().with_reader(reader).build();

    opentelemetry::global::set_meter_provider(provider.clone());

    let meter = opentelemetry::global::meter("ukza");
    let metrics = create_instruments(&meter);
    let _ = METRICS.set(metrics);

    Ok(provider)
}

fn create_instruments(meter: &Meter) -> Metrics {
    Metrics {
        frames_received: meter
            .u64_counter("ukza.frames.received")
            .with_description("Total frames received from modem")
            .build(),
        frames_transmitted: meter
            .u64_counter("ukza.frames.transmitted")
            .with_description("Total frames transmitted to modem")
            .build(),
        frames_dropped: meter
            .u64_counter("ukza.frames.dropped")
            .with_description("Frames dropped due to backpressure or unknown channel")
            .build(),
        links_created: meter
            .u64_counter("ukza.links.created")
            .with_description("AX.25 links created (transitioned out of Disconnected)")
            .build(),
        links_torn_down: meter
            .u64_counter("ukza.links.torn_down")
            .with_description("AX.25 links torn down (terminal indication)")
            .build(),
        timer_fires: meter
            .u64_counter("ukza.timer.fires")
            .with_description("Timer expiration events")
            .build(),
        grpc_errors: meter
            .u64_counter("ukza.grpc.errors")
            .with_description("gRPC communication errors")
            .build(),
    }
}

// ---------------------------------------------------------------------------
// Recording functions — no-ops when metrics are not initialized
// ---------------------------------------------------------------------------

/// Record a received frame.
pub fn record_frame_received(port: &str) {
    if let Some(m) = METRICS.get() {
        m.frames_received
            .add(1, &[KeyValue::new("port", port.to_string())]);
    }
}

/// Record a transmitted frame.
pub fn record_frame_transmitted(port: &str) {
    if let Some(m) = METRICS.get() {
        m.frames_transmitted
            .add(1, &[KeyValue::new("port", port.to_string())]);
    }
}

/// Record a dropped frame (backpressure or unknown channel).
pub fn record_frame_dropped(reason: &str) {
    if let Some(m) = METRICS.get() {
        m.frames_dropped
            .add(1, &[KeyValue::new("reason", reason.to_string())]);
    }
}

/// Record a new link creation.
pub fn record_link_created(port: &str) {
    if let Some(m) = METRICS.get() {
        m.links_created
            .add(1, &[KeyValue::new("port", port.to_string())]);
    }
}

/// Record a link teardown.
pub fn record_link_torn_down(port: &str) {
    if let Some(m) = METRICS.get() {
        m.links_torn_down
            .add(1, &[KeyValue::new("port", port.to_string())]);
    }
}

/// Record a timer fire.
pub fn record_timer_fire(port: &str, timer: &str) {
    if let Some(m) = METRICS.get() {
        m.timer_fires.add(
            1,
            &[
                KeyValue::new("port", port.to_string()),
                KeyValue::new("timer", timer.to_string()),
            ],
        );
    }
}

/// Record a gRPC error.
pub fn record_grpc_error(operation: &str) {
    if let Some(m) = METRICS.get() {
        m.grpc_errors
            .add(1, &[KeyValue::new("operation", operation.to_string())]);
    }
}
