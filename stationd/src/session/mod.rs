// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

use stationd::lookup::Directory;
use urf::circuit::program::{Attached, Attachment, End};
use urf::circuit::pty;
use urf::circuit::tty::Terminal;
use urf::circuit::{Circuit, Pumped};
use urf::config::services::Attach;
use urf::session::Ringing;
use urf::transport::Address;
use urf::transport::Protocol;
use urf::types::{port, station};
use userd_client::sessions::{self, Number, Opening, Seat, Sessions};

mod discipline;
mod forward;
mod listing;
mod socket;

use listing::Listing;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Program {
    pub(crate) path: PathBuf,
    pub(crate) args: Vec<OsString>,
    pub(crate) attach: Attach,
    pub(crate) service: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Caller {
    pub(crate) id: station::Id,
    pub(crate) protocol: Protocol,
    pub(crate) authenticated: bool,
    pub(crate) may_transmit: bool,
    pub(crate) remote: Option<Address>,
    pub(crate) port: Option<port::Name>,
}

#[derive(Clone)]
pub(crate) struct Manager {
    config: PathBuf,
    sessions: Sessions,
    directory: Directory,
    forward: Option<messagesd_client::forward::Handle>,
    grace: Duration,
}

fn attachment(attach: Attach) -> std::io::Result<Attachment> {
    match attach {
        Attach::Tty | Attach::Socket => Attachment::socket(),
        Attach::Pty { signals } => Attachment::terminal(pty::Settings { signals, echo: true }),
    }
}

impl Manager {
    pub(crate) fn new(
        config: PathBuf,
        sessions: Sessions,
        directory: Directory,
        forward: Option<messagesd_client::forward::Handle>,
        grace: Duration,
    ) -> Self {
        Self { config, sessions, directory, forward, grace }
    }

    async fn listed(
        &self,
        program: &Program,
        caller: &Caller,
        terminal: sessions::Terminal,
    ) -> Option<Listing> {
        let opening = Opening {
            number: None,
            caller: caller.id,
            protocol: caller.protocol,
            service: program.service.clone(),
            pid: None,
            since: jiff::Timestamp::now(),
            remote: caller.remote.clone(),
            port: caller.port.clone(),
            terminal,
        };
        Listing::open(&self.sessions, opening)
            .await
            .inspect_err(|e| log::warn!("{} for {}: not listed: {e}", program.service, caller.id))
            .ok()
    }

    fn command(&self, program: &Program, caller: &Caller, number: Option<Number>) -> Command {
        let mut command = Command::new(&program.path);
        command
            .args(&program.args)
            .env("URF_REMOTE_USER", caller.id.to_string())
            .env("URF_PROTOCOL", caller.protocol.env_word())
            .env("URF_CONFIG", &self.config)
            .env_remove("URF_SESSION")
            .env_remove("URF_HANDED")
            .env_remove("URF_AUTHENTICATED")
            .env_remove("URF_MAY_TRANSMIT");
        if let Some(number) = number {
            command.env("URF_SESSION", number.to_string());
        }
        if caller.authenticated {
            command.env("URF_AUTHENTICATED", "true");
        }
        if caller.may_transmit {
            command.env("URF_MAY_TRANSMIT", "true");
        }
        command
    }

    fn spawn(
        &self,
        program: &Program,
        caller: &Caller,
        number: Option<Number>,
        end: End,
        station: OwnedFd,
    ) -> std::io::Result<Child> {
        let mut command = self.command(program, caller, number);
        end.attach(&mut command)?;
        urf::station::pass(station, command.as_std_mut())?;
        command.spawn()
    }

    fn spawn_handed(
        &self,
        program: &Program,
        caller: &Caller,
        number: Option<Number>,
        connection: OwnedFd,
        station: OwnedFd,
    ) -> std::io::Result<Child> {
        let mut command = self.command(program, caller, number);
        command.env("URF_HANDED", "true").stdin(Stdio::from(connection));
        urf::station::pass(station, command.as_std_mut())?;
        command.spawn()
    }

    pub(crate) async fn hand(&self, program: Program, caller: Caller, call: Box<dyn Ringing>) {
        let connection = match call.hand().await {
            Ok(connection) => connection,
            Err(e) => {
                log::warn!("{} for {}: packetd kept the call: {e}", program.service, caller.id);
                return;
            }
        };
        let terminal = match program.attach {
            Attach::Tty => sessions::Terminal::Program,
            Attach::Socket | Attach::Pty { .. } => sessions::Terminal::Absent,
        };
        let listing = self.listed(&program, &caller, terminal).await;
        let number = listing.as_ref().map(Listing::number);
        let started =
            std::os::unix::net::UnixStream::pair().and_then(|(station, station_child)| {
                let station_child = station_child.into();
                let child =
                    self.spawn_handed(&program, &caller, number, connection, station_child)?;
                Ok((station, child))
            });
        let (station, mut child) = match started {
            Ok(started) => started,
            Err(e) => {
                cannot_run(&program, &e);
                abandon(listing).await;
                return;
            }
        };
        let running = self.running(&program, &caller, &child, listing, None, station).await;
        if let Err(e) = child.wait().await {
            log::warn!("{}: waiting for pid {}: {e}", program.service, running.pid);
        }
        running.ended(&program, &caller).await;
    }

    async fn running(
        &self,
        program: &Program,
        caller: &Caller,
        child: &Child,
        listing: Option<Listing>,
        discipline: Option<discipline::Discipline>,
        station: std::os::unix::net::UnixStream,
    ) -> Running {
        let pid = child.id().unwrap_or_default();
        log::info!(
            "{} ({}) for {} by {}: pid {pid}",
            program.service,
            program.path.display(),
            caller.id,
            caller.protocol
        );
        let over = CancellationToken::new();
        let seat = match listing {
            Some(listing) => Some(listing.started(pid, discipline.clone(), over.clone()).await),
            None => None,
        };
        let services = socket::Services {
            discipline,
            directory: self.directory.clone(),
            forward: self.forward.clone().map(|handle| forward::Forward { handle }),
        };
        if let Err(e) = socket::serve(station, services, over.clone()) {
            log::warn!("{}: no station socket for pid {pid}: {e}", program.service);
        }
        Running { pid, over, seat }
    }

    pub(crate) async fn run(
        &self,
        program: Program,
        caller: Caller,
        terminal: Terminal,
        circuit: Circuit,
    ) {
        let shown = match program.attach {
            Attach::Tty => sessions::Terminal::Holder,
            Attach::Socket | Attach::Pty { .. } => sessions::Terminal::Absent,
        };
        let listing = self.listed(&program, &caller, shown).await;
        let number = listing.as_ref().map(Listing::number);
        let started = attachment(program.attach).and_then(|Attachment { ours, program: end }| {
            let (station, station_child) = std::os::unix::net::UnixStream::pair()?;
            let child = self.spawn(&program, &caller, number, end, station_child.into())?;
            Ok((ours, station, child))
        });
        let (ours, station, mut child) = match started {
            Ok(started) => started,
            Err(e) => {
                cannot_run(&program, &e);
                circuit.disconnect();
                abandon(listing).await;
                return;
            }
        };
        let bridged = bridge(ours, program.attach, terminal, circuit);
        let running =
            self.running(&program, &caller, &child, listing, bridged.discipline, station).await;
        self.supervise(&mut child, bridged.hung_up, bridged.done).await;
        running.ended(&program, &caller).await;
    }

    async fn supervise(
        &self,
        child: &mut Child,
        hung_up: CancellationToken,
        mut done: tokio::task::JoinHandle<()>,
    ) {
        tokio::select! {
            _ = child.wait() => {}
            () = hung_up.cancelled() => {
                let _ = urf::child::wait_then_terminate(child, self.grace).await;
            }
        }
        if tokio::time::timeout(self.grace, &mut done).await.is_err() {
            done.abort();
        }
    }
}

struct Running {
    pid: u32,
    over: CancellationToken,
    seat: Option<Seat>,
}

impl Running {
    async fn ended(self, program: &Program, caller: &Caller) {
        self.over.cancel();
        if let Some(seat) = &self.seat {
            listing::hang_up(seat).await;
        }
        log::info!("{} for {}: pid {} ended", program.service, caller.id, self.pid);
    }
}

fn cannot_run(program: &Program, why: &std::io::Error) {
    log::warn!("{}: cannot run {}: {why}", program.service, program.path.display());
}

async fn abandon(listing: Option<Listing>) {
    if let Some(listing) = listing {
        listing.abandon().await;
    }
}

struct Bridged {
    discipline: Option<discipline::Discipline>,
    hung_up: CancellationToken,
    done: tokio::task::JoinHandle<()>,
}

fn bridge(ours: Attached, attach: Attach, terminal: Terminal, circuit: Circuit) -> Bridged {
    match (ours, attach) {
        (Attached::Socket(socket), Attach::Tty) => {
            let bridged = discipline::start(circuit, socket, terminal);
            Bridged {
                discipline: Some(bridged.discipline),
                hung_up: bridged.hung_up,
                done: bridged.done,
            }
        }
        (ours, _) => {
            let Pumped { hung_up, done, .. } = ours.pump(circuit);
            Bridged { discipline: None, hung_up, done }
        }
    }
}

#[cfg(test)]
mod tests;
