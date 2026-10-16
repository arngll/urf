// SPDX-License-Identifier: ISC

//! Telemetry initialization, shared by the stationd and ubbnode binaries.
//!
//! Sets up a `tracing` subscriber pipeline that replaces `env_logger`.
//! A [`tracing_log::LogTracer`] bridges existing `log` macro call sites
//! into the tracing ecosystem, so library crates need no migration.
//!
//! Configuration is read from [`TelemetryConfig`] (parsed from the KDL
//! config file).  Environment variables override config file values:
//!
//! - `OTEL_EXPORTER_OTLP_ENDPOINT` overrides [`TelemetryConfig::otlp_endpoint`]
//! - `OTEL_SERVICE_NAME` overrides [`TelemetryConfig::service_name`]
//! - `RUST_LOG` overrides [`TelemetryConfig::log_filter`] when it
//!   parses; an invalid value is reported on stderr and skipped, and
//!   an invalid `log_filter` falls back to `info` the same way —
//!   never silently.
//!
//! When an OTLP endpoint is configured (via config or env var), trace
//! spans and log records are exported via OTLP/gRPC.  Otherwise only
//! formatted console output is produced.
//!
//! The returned [`TelemetryGuard`] performs RAII shutdown of the
//! OpenTelemetry providers when dropped.

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig as _;
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::metrics::{PeriodicReader, SdkMeterProvider};
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt as _;

/// OpenTelemetry and logging configuration.
///
/// Environment variables override config file values per the OTel specification:
/// - `OTEL_EXPORTER_OTLP_ENDPOINT` overrides [`otlp_endpoint`](Self::otlp_endpoint)
/// - `OTEL_SERVICE_NAME` overrides [`service_name`](Self::service_name)
/// - `RUST_LOG` overrides [`log_filter`](Self::log_filter)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryConfig {
    /// OTLP exporter endpoint (e.g. `"http://localhost:4317"`).
    ///
    /// When set, traces and logs are exported via OTLP/gRPC.
    /// Override: `OTEL_EXPORTER_OTLP_ENDPOINT`.
    pub otlp_endpoint: Option<String>,
    /// OpenTelemetry service name; the binary's own name when unset.
    ///
    /// Override: `OTEL_SERVICE_NAME`.
    pub service_name: Option<String>,
    /// Tracing filter directive (e.g. `"info"`, `"stationd=debug,tower=warn"`).
    ///
    /// Override: `RUST_LOG`.
    pub log_filter: String,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self { otlp_endpoint: None, service_name: None, log_filter: "info".into() }
    }
}

/// RAII guard that shuts down OpenTelemetry providers on drop.
///
/// Hold this in `main()` until the process exits.
pub struct TelemetryGuard {
    tracer_provider: Option<SdkTracerProvider>,
    logger_provider: Option<SdkLoggerProvider>,
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        if let Some(tp) = self.tracer_provider.take()
            && let Err(e) = tp.shutdown()
        {
            eprintln!("OpenTelemetry tracer shutdown error: {e}");
        }
        if let Some(lp) = self.logger_provider.take()
            && let Err(e) = lp.shutdown()
        {
            eprintln!("OpenTelemetry logger shutdown error: {e}");
        }
    }
}

/// Telemetry initialization errors.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    #[error("failed to initialize tracing subscriber: {0}")]
    Subscriber(#[from] tracing::subscriber::SetGlobalDefaultError),

    #[error("failed to create OTLP exporter: {0}")]
    Exporter(#[from] opentelemetry_otlp::ExporterBuildError),

    #[error("cannot open the log: {0}")]
    Log(#[from] std::io::Error),
}

/// Choose the tracing filter directives: `RUST_LOG` wins when it
/// parses, then the config file's `log_filter`, then `info`.  Invalid
/// sources produce a warning instead of being silently skipped.
fn choose_filter(rust_log: Option<&str>, config_filter: &str) -> (String, Vec<String>) {
    let mut warnings = Vec::new();
    if let Some(env) = rust_log {
        if EnvFilter::try_new(env).is_ok() {
            return (env.to_string(), warnings);
        }
        warnings.push(format!("RUST_LOG {env:?} is not a valid filter; ignoring it"));
    }
    if EnvFilter::try_new(config_filter).is_ok() {
        return (config_filter.to_string(), warnings);
    }
    warnings.push(format!(
        "config log_filter {config_filter:?} is not a valid filter; defaulting to \"info\""
    ));
    ("info".to_string(), warnings)
}

/// Initialize the telemetry pipeline.
///
/// Reads settings from `config`, with environment variable overrides:
/// - `RUST_LOG` overrides `config.log_filter` (when it parses; an
///   invalid value is reported on stderr and skipped)
/// - `OTEL_EXPORTER_OTLP_ENDPOINT` overrides `config.otlp_endpoint`
/// - `OTEL_SERVICE_NAME` overrides `config.service_name`
pub fn init(binary: &str, config: &TelemetryConfig) -> Result<TelemetryGuard, TelemetryError> {
    init_writing(
        binary,
        config,
        tracing_subscriber::fmt::writer::BoxMakeWriter::new(std::io::stdout),
    )
}

pub fn init_appending(
    binary: &str,
    config: &TelemetryConfig,
    log: &std::path::Path,
) -> Result<TelemetryGuard, TelemetryError> {
    let file = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
    let writer = tracing_subscriber::fmt::writer::BoxMakeWriter::new(std::sync::Mutex::new(file));
    init_writing(binary, config, writer)
}

fn init_writing(
    binary: &str,
    config: &TelemetryConfig,
    writer: tracing_subscriber::fmt::writer::BoxMakeWriter,
) -> Result<TelemetryGuard, TelemetryError> {
    // Best-effort: if a global logger is already set, the bridge is
    // unavailable but tracing itself still works fine.
    let _ = tracing_log::LogTracer::init();

    let (directives, warnings) =
        choose_filter(std::env::var("RUST_LOG").ok().as_deref(), &config.log_filter);
    let filter = EnvFilter::new(directives);

    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_target(true)
        .with_thread_ids(false)
        .with_writer(writer);

    // Env var overrides config file for OTLP endpoint.
    let otlp_endpoint =
        std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok().or_else(|| config.otlp_endpoint.clone());

    if let Some(endpoint) = otlp_endpoint {
        // Env var overrides config file for service name.
        let service_name = std::env::var("OTEL_SERVICE_NAME")
            .ok()
            .or_else(|| config.service_name.clone())
            .unwrap_or_else(|| binary.to_owned());
        let service_version = env!("CARGO_PKG_VERSION");

        let resource = opentelemetry_sdk::Resource::builder()
            .with_service_name(service_name)
            .with_attribute(opentelemetry::KeyValue::new("service.version", service_version))
            .build();

        // Trace exporter via OTLP/gRPC
        let span_exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_tonic()
            .with_endpoint(&endpoint)
            .build()?;

        let tracer_provider = SdkTracerProvider::builder()
            .with_resource(resource.clone())
            .with_batch_exporter(span_exporter)
            .build();

        let tracer = tracer_provider.tracer(binary.to_owned());
        let otel_trace_layer = tracing_opentelemetry::layer().with_tracer(tracer);

        // Log exporter via OTLP/gRPC
        let log_exporter = opentelemetry_otlp::LogExporter::builder()
            .with_tonic()
            .with_endpoint(&endpoint)
            .build()?;

        let logger_provider = SdkLoggerProvider::builder()
            .with_resource(resource)
            .with_batch_exporter(log_exporter)
            .build();

        let otel_log_layer = opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new(
            &logger_provider,
        );

        // Not `try_init`: the log bridge is installed above, by hand,
        // and with tracing-subscriber's `tracing-log` feature unified in
        // from elsewhere in the workspace, `try_init` would install
        // another and fail.
        tracing::subscriber::set_global_default(
            tracing_subscriber::registry()
                .with(filter)
                .with(fmt_layer)
                .with(otel_trace_layer)
                .with(otel_log_layer),
        )?;

        for warning in &warnings {
            log::warn!("telemetry: {warning}");
        }
        log::info!("OpenTelemetry export enabled to {endpoint}");

        Ok(TelemetryGuard {
            tracer_provider: Some(tracer_provider),
            logger_provider: Some(logger_provider),
        })
    } else {
        tracing::subscriber::set_global_default(
            tracing_subscriber::registry().with(filter).with(fmt_layer),
        )?;
        for warning in &warnings {
            log::warn!("telemetry: {warning}");
        }

        Ok(TelemetryGuard { tracer_provider: None, logger_provider: None })
    }
}

/// Initialize the OTel metrics pipeline with an OTLP exporter.
///
/// Call once at startup.  Returns the `SdkMeterProvider` which must
/// be kept alive for the lifetime of the program (dropping it shuts
/// down the pipeline).
pub fn meter_provider() -> Result<SdkMeterProvider, TelemetryError> {
    let exporter = opentelemetry_otlp::MetricExporter::builder().with_tonic().build()?;
    let reader = PeriodicReader::builder(exporter).build();
    let provider = SdkMeterProvider::builder().with_reader(reader).build();
    opentelemetry::global::set_meter_provider(provider.clone());
    Ok(provider)
}

#[cfg(test)]
mod tests {
    use super::{choose_filter, meter_provider};

    #[tokio::test]
    async fn a_meter_provider_builds_and_shuts_down() {
        let provider = meter_provider().expect("a meter provider");
        assert!(matches!(provider.shutdown(), Ok(())));
    }

    #[test]
    fn valid_rust_log_wins() {
        let (directives, warnings) = choose_filter(Some("debug,hyper=warn"), "info");
        assert_eq!(directives, "debug,hyper=warn");
        assert_eq!(warnings, Vec::<String>::new());
    }

    #[test]
    fn invalid_rust_log_warns_and_falls_back_to_config() {
        let (directives, warnings) = choose_filter(Some("no%such=filter=x"), "stationd=debug");
        assert_eq!(directives, "stationd=debug");
        assert_eq!(
            warnings,
            vec!["RUST_LOG \"no%such=filter=x\" is not a valid filter; ignoring it".to_string()]
        );
    }

    #[test]
    fn unset_rust_log_uses_config() {
        let (directives, warnings) = choose_filter(None, "warn");
        assert_eq!(directives, "warn");
        assert_eq!(warnings, Vec::<String>::new());
    }

    #[test]
    fn both_invalid_warns_twice_and_defaults_to_info() {
        let (directives, warnings) = choose_filter(Some("=bad="), "=also=bad=");
        assert_eq!(directives, "info");
        assert_eq!(
            warnings,
            vec![
                "RUST_LOG \"=bad=\" is not a valid filter; ignoring it".to_string(),
                "config log_filter \"=also=bad=\" is not a valid filter; defaulting to \"info\""
                    .to_string(),
            ]
        );
    }
}
