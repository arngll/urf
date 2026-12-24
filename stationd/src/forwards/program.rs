// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt};
use tokio::process::{Child, Command};
use tokio_util::sync::{CancellationToken, DropGuard};

use internet_utils::station_socket::Directory;
use urf::child::terminate;
use urf::config::MailConfig;
use urf::packetd::Protocol;
use urf::telemetry::TelemetryConfig;
use urf::types::station;

use super::{Ended, Program};
use crate::supervisor::{self, STOP};

pub const LONGEST: Duration = Duration::from_secs(6 * 60 * 60);

pub struct Settings<'a> {
    pub path: PathBuf,
    pub station: station::Id,
    pub mail: &'a MailConfig,
    pub directory: Directory,
    pub packet: Arc<Protocol>,
    pub telemetry: &'a TelemetryConfig,
    pub longest: Duration,
}

pub struct Rfmsgsfwd {
    path: PathBuf,
    station: station::Id,
    stanzas: HashMap<station::Id, String>,
    directory: Directory,
    packet: Arc<Protocol>,
    environment: supervisor::Environment,
    longest: Duration,
}

struct Process {
    child: Child,
    _station: DropGuard,
}

impl Rfmsgsfwd {
    pub fn new(settings: Settings<'_>) -> Self {
        let Settings { path, station, mail, directory, packet, telemetry, longest } = settings;
        let stanzas = mail
            .forward_remotes
            .iter()
            .map(|partner| (partner.id, mail.rfmsgsfwd_stanza(partner)))
            .collect();
        let environment =
            supervisor::environment(telemetry, |name| std::env::var_os(name).is_some());
        Self { path, station, stanzas, directory, packet, environment, longest }
    }

    fn launch(&self, partner: &station::Id) -> io::Result<Process> {
        let stanza = self
            .stanzas
            .get(partner)
            .ok_or_else(|| io::Error::other(format!("{partner} is not configured")))?;
        let (station, ended) = crate::station_socket::lookup(&self.directory)?;
        let mut command = Command::new(&self.path);
        for (name, _) in std::env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"URF_") {
                command.env_remove(name);
            }
        }
        command
            .arg(partner.to_string())
            .stdin(Stdio::null())
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .env_remove("OTEL_SERVICE_NAME")
            .env("URF_STATION", self.station.to_string())
            .env("URF_STANZA", stanza)
            .process_group(0)
            .kill_on_drop(true);
        if let Some(client) = self.packet.client() {
            command.env("URF_PACKETD_CLIENT", hex::encode(client));
        }
        urf::station::pass(station.into(), command.as_std_mut())?;
        Ok(Process { child: command.spawn()?, _station: ended })
    }
}

impl Program for Rfmsgsfwd {
    fn start(
        &self,
        partner: &station::Id,
        stopping: CancellationToken,
    ) -> io::Result<BoxFuture<'static, Ended>> {
        let process = self.launch(partner).map_err(|e| {
            io::Error::new(e.kind(), format!("cannot run {}: {e}", self.path.display()))
        })?;
        let pid = process.child.id().unwrap_or_default();
        log::info!("rfmsgsfwd ({}): pid {pid} for {partner}", self.path.display());
        Ok(run(process, *partner, self.longest, stopping).boxed())
    }
}

async fn run(
    mut process: Process,
    partner: station::Id,
    longest: Duration,
    stopping: CancellationToken,
) -> Ended {
    let ended = tokio::select! {
        ended = process.child.wait() => ended,
        () = stopping.cancelled() => terminate(&mut process.child, STOP).await,
        () = tokio::time::sleep(longest) => {
            log::warn!("rfmsgsfwd for {partner} has run for {} s; ending it", longest.as_secs());
            terminate(&mut process.child, STOP).await
        }
    };
    match ended {
        Ok(status) if status.success() => {
            log::info!("rfmsgsfwd for {partner} ended: {status}");
            Ended::OutcomeTold
        }
        Ok(status) => {
            log::warn!("rfmsgsfwd for {partner} ended: {status}");
            Ended::OutcomeUntold
        }
        Err(e) => {
            log::warn!("rfmsgsfwd for {partner}: cannot learn how it ended: {e}");
            Ended::OutcomeUntold
        }
    }
}
