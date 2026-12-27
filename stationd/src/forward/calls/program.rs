// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt};
use tokio_util::sync::CancellationToken;

use stationd::supervisor::STOP;
use stationd_session::child::terminate;
use stationd_session::command::{self, Process};
use stationd_session::station_socket::Directory;
use urf::packetd::Protocol;
use urf::station;
use urf::stationd::variables;
use urf::telemetry::TelemetryConfig;
use urf_config::MailConfig;

use super::{Ended, Program};

pub(crate) const LONGEST: Duration = Duration::from_secs(6 * 60 * 60);

pub(crate) struct Settings<'a> {
    pub(crate) path: PathBuf,
    pub(crate) station: station::Id,
    pub(crate) mail: &'a MailConfig,
    pub(crate) directory: Directory,
    pub(crate) packet: Arc<Protocol>,
    pub(crate) telemetry: &'a TelemetryConfig,
    pub(crate) longest: Duration,
}

pub(crate) struct Rfmsgsfwd {
    path: PathBuf,
    station: station::Id,
    stanzas: HashMap<station::Id, String>,
    directory: Directory,
    packet: Arc<Protocol>,
    environment: command::Environment,
    longest: Duration,
}

impl Rfmsgsfwd {
    pub(crate) fn new(settings: Settings<'_>) -> Self {
        let Settings { path, station, mail, directory, packet, telemetry, longest } = settings;
        let stanzas = mail
            .forward_remotes
            .iter()
            .map(|partner| (partner.id, mail.rfmsgsfwd_stanza(partner)))
            .collect();
        let environment = command::environment(telemetry, |name| std::env::var_os(name).is_some());
        Self { path, station, stanzas, directory, packet, environment, longest }
    }

    fn launch(&self, partner: &station::Id) -> io::Result<Process> {
        let stanza = self
            .stanzas
            .get(partner)
            .ok_or_else(|| io::Error::other(format!("{partner} is not configured")))?;
        let mut command = command::new(&self.path, &self.environment);
        command
            .arg(partner.to_string())
            .stdin(Stdio::null())
            .env(variables::STATION, self.station.to_string())
            .env(variables::STANZA, stanza);
        if let Some(client) = self.packet.client() {
            command.env(variables::PACKETD_CLIENT, hex::encode(client));
        }
        command::spawn(command, &self.directory)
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
