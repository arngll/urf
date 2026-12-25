// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use bytes::Bytes;
use tokio_util::sync::CancellationToken;

use crate::handler::Given;
use crate::session::{Caller, Manager, Program, Runs, internet_terminal};
use crate::station_socket::Directory;
use crate::ttylink::{self, Attached, Party};
use urf::circuit::Circuit;
use urf::circuit::tty::Terminal;
use urf::config::Config;
use urf::config::services::{Attach, Destination};
use urf::session::Destinations;
use urf::station::lookup::{self, Lookup};
use urf::store::StoreError;
use urf::transport::{Address, Protocol};
use urf::types::circuit::Size;
use urf::types::station;
use urf_term::Mode;
use userd_client::auth::AuthService;
use userd_client::sessions::Sessions;

const GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot find the station's services")]
    Lookup(#[from] urf::station::Error),
    #[error("the station runs no userd")]
    NoUserd,
    #[error("cannot call userd")]
    Userd(#[from] StoreError),
    #[error("cannot read the station's configuration: {0}")]
    Config(String),
    #[error(transparent)]
    Destinations(#[from] urf::session::Error),
    #[error("cannot find the station's programs")]
    Programs(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Visitor {
    pub id: station::Id,
    pub protocol: Protocol,
    pub authenticated: bool,
    pub may_transmit: bool,
    pub local_echo: bool,
    pub size: Option<Size>,
}

#[derive(Clone)]
pub struct Answering {
    remote: SocketAddr,
    destinations: Destinations,
    auth: AuthService,
    directory: Directory,
    manager: Manager,
    programs: PathBuf,
    stop: CancellationToken,
}

fn programs() -> std::io::Result<PathBuf> {
    let me = std::env::current_exe()?;
    me.parent().map(ToOwned::to_owned).ok_or_else(|| std::io::ErrorKind::NotFound.into())
}

impl Answering {
    pub async fn found(
        given: &Given,
        lookup: &Lookup,
        stop: CancellationToken,
    ) -> Result<Self, Error> {
        let config =
            urf::config::load(&given.config).map_err(|e| Error::Config(format!("{e:#}")))?;
        let directory = Directory::found_by(lookup).await?;
        Self::new(&config, given, directory, programs()?, stop)
    }

    fn new(
        config: &Config,
        given: &Given,
        directory: Directory,
        programs: PathBuf,
        stop: CancellationToken,
    ) -> Result<Self, Error> {
        let userd = directory.get(lookup::Service::Userd).ok_or(Error::NoUserd)?;
        let auth = userd_client::Client::at(userd)?.auth;
        let sessions = Sessions::at(userd);
        let manager = Manager::new(given.config.clone(), sessions, directory.clone(), GRACE);
        Ok(Self {
            remote: given.remote,
            destinations: Destinations::from_config(config)?,
            auth,
            directory,
            manager,
            programs,
            stop,
        })
    }

    pub fn auth(&self) -> &AuthService {
        &self.auth
    }

    pub fn runs(&self, destination: &Destination) -> Runs<()> {
        let at = Address::Socket(self.remote);
        let service = self.destinations.service_for(&at, Some(destination));
        Runs::of(&service, &self.programs.join("ubbnode"))
    }

    async fn is_barred(&self, id: &station::Id) -> bool {
        let barred = self.auth.is_disabled(id.operator()).await;
        if barred {
            log::info!("{id} from {}: refused, the station is barred", self.remote);
        }
        barred
    }

    fn caller(&self, visitor: &Visitor) -> Caller {
        Caller {
            id: visitor.id,
            protocol: visitor.protocol,
            authenticated: visitor.authenticated,
            may_transmit: visitor.may_transmit,
            remote: Some(Address::Socket(self.remote)),
            port: None,
        }
    }

    pub async fn answer(&self, destination: &Destination, visitor: Visitor, circuit: Circuit) {
        if self.is_barred(&visitor.id).await {
            let line = format!("{} is not allowed here.\r\n", visitor.id);
            let _ = circuit.send(Bytes::from(line)).await;
            circuit.disconnect();
            return;
        }
        match self.runs(destination) {
            Runs::Program { program, mode } => self.run(program, mode, visitor, circuit).await,
            Runs::TtyLink(()) => self.talk(visitor, circuit).await,
        }
    }

    async fn run(&self, program: Program, mode: Mode, visitor: Visitor, circuit: Circuit) {
        let mut terminal = Terminal { size: visitor.size, ..internet_terminal(visitor.local_echo) };
        terminal.config.mode = mode;
        let running = self.manager.run(program, self.caller(&visitor), terminal, circuit);
        self.until_stopped(running).await;
    }

    async fn until_stopped(&self, running: impl Future<Output = ()>) {
        tokio::pin!(running);
        tokio::select! {
            () = &mut running => {}
            () = self.stop.cancelled() => {
                tokio::join!(running, self.manager.end_callers());
            }
        }
    }

    pub async fn sftp(&self, visitor: Visitor, circuit: Circuit) {
        if self.is_barred(&visitor.id).await {
            circuit.disconnect();
            return;
        }
        let program = Program {
            path: self.programs.join("sftp"),
            args: Vec::new(),
            attach: Attach::Socket,
            service: "sftp".to_owned(),
        };
        let running = self.manager.run_aside(program, self.caller(&visitor), circuit);
        self.until_stopped(running).await;
    }

    async fn talk(&self, visitor: Visitor, circuit: Circuit) {
        let Visitor { id, protocol, local_echo, .. } = visitor;
        let party = Party::Caller { id, protocol, local_echo };
        if let Some(attached) = self.attach(party, circuit).await {
            self.carry(attached).await;
        }
    }

    pub async fn operate(&self, operator: station::Callsign, circuit: Circuit) -> Option<Attached> {
        if self.is_barred(&operator.into()).await {
            circuit.disconnect();
            return None;
        }
        self.attach(Party::Operator(operator), circuit).await
    }

    async fn attach(&self, party: Party, circuit: Circuit) -> Option<Attached> {
        let Some(address) = self.directory.get(lookup::Service::TtyLink) else {
            log::error!("{party:?} from {}: the station serves no TTY-Link", self.remote);
            circuit.disconnect();
            return None;
        };
        let sender = circuit.sender();
        match ttylink::attach(address, party, circuit).await {
            Ok(attached) => {
                log::info!("{party:?} from {}: on TTY-Link", self.remote);
                Some(attached)
            }
            Err(e) => {
                log::error!("{party:?} from {}: cannot reach TTY-Link: {e}", self.remote);
                sender.disconnect();
                None
            }
        }
    }

    pub async fn carry(&self, attached: Attached) {
        self.stop.run_until_cancelled(attached.carry()).await;
    }
}

#[cfg(test)]
mod tests;
