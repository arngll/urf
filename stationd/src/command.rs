// SPDX-License-Identifier: ISC

use std::path::Path;

use tokio::process::{Child, Command};
use tokio_util::sync::DropGuard;

use internet_utils::station_socket::Directory;
use urf::telemetry::TelemetryConfig;

use crate::station_socket;

pub(crate) type Environment = Vec<(&'static str, String)>;

pub(crate) fn environment(telemetry: &TelemetryConfig, set: impl Fn(&str) -> bool) -> Environment {
    [
        ("RUST_LOG", Some(&telemetry.log_filter)),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", telemetry.otlp_endpoint.as_ref()),
    ]
    .into_iter()
    .filter(|(name, _)| !set(name))
    .filter_map(|(name, value)| Some((name, value?.clone())))
    .collect()
}

pub(crate) fn new(program: &Path, environment: &[(&'static str, String)]) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"URF_") {
            command.env_remove(name);
        }
    }
    command
        .envs(environment.iter().map(|(name, value)| (name, value)))
        .env_remove("OTEL_SERVICE_NAME")
        .process_group(0)
        .kill_on_drop(true);
    command
}

pub(crate) struct Process {
    pub(crate) child: Child,
    _station: DropGuard,
}

pub(crate) fn spawn(mut command: Command, directory: &Directory) -> std::io::Result<Process> {
    let (station, ended) = station_socket::lookup(directory)?;
    urf::stationd::pass(station.into(), command.as_std_mut())?;
    Ok(Process { child: command.spawn()?, _station: ended })
}

#[cfg(test)]
mod tests;
