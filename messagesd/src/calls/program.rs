// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt};
use tokio_util::sync::CancellationToken;

use stationd_session::child::terminate;
use stationd_session::command::{self, Process};
use stationd_session::station_socket::Directory;
use urf::calls;
use urf::station;
use urf::stationd::{Socket, variables};
use urf_config::MailConfig;

use super::{Ended, Program};
use crate::ANSWER_WITHIN;

pub const LONGEST: Duration = Duration::from_secs(6 * 60 * 60);
const STOP: Duration = Duration::from_secs(5);

pub struct Settings<'a> {
    pub path: PathBuf,
    pub station: station::Id,
    pub mail: &'a MailConfig,
    pub directory: Directory,
    pub stationd: Socket,
    pub longest: Duration,
}

pub struct Rfmsgsfwd {
    path: PathBuf,
    station: station::Id,
    stanzas: HashMap<station::Id, String>,
    directory: Directory,
    stationd: Socket,
    longest: Duration,
}

impl Rfmsgsfwd {
    pub fn new(settings: Settings<'_>) -> Self {
        let Settings { path, station, mail, directory, stationd, longest } = settings;
        let stanzas = mail
            .forward_remotes
            .iter()
            .map(|partner| (partner.id, mail.rfmsgsfwd_stanza(partner)))
            .collect();
        Self { path, station, stanzas, directory, stationd, longest }
    }

    async fn launch(&self, partner: &station::Id) -> io::Result<Process> {
        let stanza = self
            .stanzas
            .get(partner)
            .ok_or_else(|| io::Error::other(format!("{partner} is not configured")))?;
        let asked = tokio::time::timeout(ANSWER_WITHIN, self.stationd.packetd_client());
        let client = asked
            .await
            .unwrap_or_else(|_| Err(calls::Error::NoReply(ANSWER_WITHIN).into()))
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("stationd is not registered with packetd"))?;
        let mut command = command::new(&self.path, &[]);
        command
            .arg(partner.to_string())
            .stdin(Stdio::null())
            .env(variables::STATION, self.station.to_string())
            .env(variables::STANZA, stanza)
            .env(variables::PACKETD_CLIENT, hex::encode(client));
        command::spawn(command, &self.directory).map_err(|e| {
            io::Error::new(e.kind(), format!("cannot run {}: {e}", self.path.display()))
        })
    }
}

#[tonic::async_trait]
impl Program for Rfmsgsfwd {
    async fn start(
        &self,
        partner: &station::Id,
        stopping: CancellationToken,
    ) -> io::Result<BoxFuture<'static, Ended>> {
        let process = self.launch(partner).await?;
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
