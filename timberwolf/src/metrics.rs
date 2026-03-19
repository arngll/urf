//! OpenTelemetry metrics for the daemon.
//!
//! When enabled, registers counters, gauges, and histograms that are
//! pushed to an OTLP collector.  Exporter configuration comes from
//! standard OTel environment variables (OTEL_EXPORTER_OTLP_ENDPOINT, etc.).

use std::sync::OnceLock;

use anyhow::{Context, Result};
use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Gauge, Histogram, Meter};

/// Global metrics handle, initialized once at startup.
static METRICS: OnceLock<Metrics> = OnceLock::new();

/// All daemon metrics instruments.
#[allow(dead_code)]
pub struct Metrics {
    pub frames_decoded: Counter<u64>,
    pub frames_failed: Counter<u64>,
    pub rs_corrections: Counter<u64>,
    pub snr_db: Gauge<f64>,
    pub occupancy: Gauge<f64>,
    pub inter_frame_time: Histogram<f64>,
    pub collisions: Counter<u64>,
}

/// Initialize the OTel metrics pipeline with an OTLP exporter.
///
/// Call once at startup.  After this, `record_*` functions are available.
/// Returns the `SdkMeterProvider` which must be kept alive for the
/// lifetime of the program (dropping it shuts down the pipeline).
pub fn init() -> Result<opentelemetry_sdk::metrics::SdkMeterProvider> {
    use opentelemetry_sdk::metrics::SdkMeterProvider;

    let exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_tonic()
        .build()
        .context("building OTLP metric exporter")?;

    let reader = opentelemetry_sdk::metrics::PeriodicReader::builder(exporter).build();

    let provider = SdkMeterProvider::builder().with_reader(reader).build();

    opentelemetry::global::set_meter_provider(provider.clone());

    let meter = opentelemetry::global::meter("timberwolf");
    let metrics = create_instruments(&meter);
    let _ = METRICS.set(metrics);

    Ok(provider)
}

fn create_instruments(meter: &Meter) -> Metrics {
    Metrics {
        frames_decoded: meter
            .u64_counter("timberwolf.frames.decoded")
            .with_description("Total frames successfully decoded")
            .build(),
        frames_failed: meter
            .u64_counter("timberwolf.frames.failed")
            .with_description("Total frame decode failures")
            .build(),
        rs_corrections: meter
            .u64_counter("timberwolf.rs.corrections")
            .with_description("Total Reed-Solomon symbol corrections")
            .build(),
        snr_db: meter
            .f64_gauge("timberwolf.snr.db")
            .with_description("Estimated SNR in dB")
            .build(),
        occupancy: meter
            .f64_gauge("timberwolf.channel.occupancy")
            .with_description("Channel duty cycle (0.0-1.0)")
            .build(),
        inter_frame_time: meter
            .f64_histogram("timberwolf.inter_frame_time.seconds")
            .with_description("Inter-frame arrival time")
            .build(),
        collisions: meter
            .u64_counter("timberwolf.collisions")
            .with_description("Detected frame collisions")
            .build(),
    }
}

/// Record a decoded frame.
pub fn record_decoded(channel: &str, framing: &str, modulation: &str) {
    if let Some(m) = METRICS.get() {
        m.frames_decoded.add(
            1,
            &[
                KeyValue::new("channel", channel.to_string()),
                KeyValue::new("framing", framing.to_string()),
                KeyValue::new("modulation", modulation.to_string()),
            ],
        );
    }
}

/// Record a failed frame.
#[allow(dead_code)] // wired once collision/RS tracking added
pub fn record_failed(channel: &str, framing: &str, modulation: &str) {
    if let Some(m) = METRICS.get() {
        m.frames_failed.add(
            1,
            &[
                KeyValue::new("channel", channel.to_string()),
                KeyValue::new("framing", framing.to_string()),
                KeyValue::new("modulation", modulation.to_string()),
            ],
        );
    }
}

/// Record RS corrections.
#[allow(dead_code)]
pub fn record_rs_corrections(channel: &str, count: u64) {
    if let Some(m) = METRICS.get() {
        m.rs_corrections
            .add(count, &[KeyValue::new("channel", channel.to_string())]);
    }
}

/// Record current SNR.
pub fn record_snr(channel: &str, snr: f64) {
    if let Some(m) = METRICS.get() {
        m.snr_db
            .record(snr, &[KeyValue::new("channel", channel.to_string())]);
    }
}

/// Record channel occupancy.
pub fn record_occupancy(channel: &str, occ: f64) {
    if let Some(m) = METRICS.get() {
        m.occupancy
            .record(occ, &[KeyValue::new("channel", channel.to_string())]);
    }
}

/// Record an inter-frame arrival time in seconds.
pub fn record_inter_frame_time(channel: &str, seconds: f64) {
    if let Some(m) = METRICS.get() {
        m.inter_frame_time
            .record(seconds, &[KeyValue::new("channel", channel.to_string())]);
    }
}

/// Record a collision.
#[allow(dead_code)]
pub fn record_collision(channel: &str) {
    if let Some(m) = METRICS.get() {
        m.collisions
            .add(1, &[KeyValue::new("channel", channel.to_string())]);
    }
}
