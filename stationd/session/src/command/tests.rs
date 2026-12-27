// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn a_service_logs_as_the_station_is_configured_to_where_the_environment_does_not_say() {
    let telemetry = TelemetryConfig {
        otlp_endpoint: Some("http://localhost:4317".to_owned()),
        service_name: Some("n7lem".to_owned()),
        log_filter: "debug".to_owned(),
    };
    assert_eq!(
        environment(&telemetry, |_| false),
        [
            ("RUST_LOG", "debug".to_owned()),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4317".to_owned()),
        ]
    );
    assert_eq!(
        environment(&telemetry, |name| name == "RUST_LOG"),
        [("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4317".to_owned())]
    );
    assert_eq!(
        environment(&TelemetryConfig::default(), |_| false),
        [("RUST_LOG", "info".to_owned())]
    );
}
