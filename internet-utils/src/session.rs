// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::handler;
use crate::station_socket::Directory;
use urf::circuit::program::{Attached, Attachment, End};
use urf::circuit::pty;
use urf::circuit::tty::Terminal;
use urf::circuit::{Circuit, Pumped};
use urf::config::services::Attach;
use urf::port;
use urf::session::Ringing;
use urf::station;
use urf::stationd::variables;
use urf::transport::Address;
use urf::transport::Protocol;
use userd_client::sessions::{self, Number, Opening, Seat, Sessions};

mod discipline;
mod listing;
mod refusal;
mod runs;
mod socket;

use listing::Listing;
pub use refusal::Refusal;
pub use runs::{Runs, internet_terminal, node};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub path: PathBuf,
    pub args: Vec<OsString>,
    pub attach: Attach,
    pub service: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub id: station::Id,
    pub protocol: Protocol,
    pub authenticated: bool,
    pub may_transmit: bool,
    pub remote: Option<Address>,
    pub port: Option<port::Name>,
}

#[derive(Clone)]
pub struct Manager {
    config: PathBuf,
    sessions: Sessions,
    directory: Directory,
    grace: Duration,
    ending: CancellationToken,
    running: TaskTracker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("The station is shutting down.")]
struct ShuttingDown;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Errors {
    ToTheCaller,
    Logged,
}

struct Ran {
    listing: Option<Listing>,
    terminal: Terminal,
    errors: Errors,
}

fn attachment(attach: Attach) -> std::io::Result<Attachment> {
    match attach {
        Attach::Tty | Attach::Socket => Attachment::socket(),
        Attach::Pty { signals } => Attachment::terminal(pty::Settings { signals, echo: true }),
    }
}

impl Manager {
    pub fn new(config: PathBuf, sessions: Sessions, directory: Directory, grace: Duration) -> Self {
        let (ending, running) = (CancellationToken::new(), TaskTracker::new());
        Self { config, sessions, directory, grace, ending, running }
    }

    pub async fn end_callers(&self) {
        self.ending.cancel();
        self.running.close();
        self.running.wait().await;
    }

    async fn listed(
        &self,
        program: &Program,
        caller: &Caller,
        terminal: sessions::Terminal,
    ) -> Result<Option<Listing>, ShuttingDown> {
        if self.ending.is_cancelled() {
            return Err(ShuttingDown);
        }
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
        match Listing::open(&self.sessions, opening).await {
            Ok(listing) => Ok(Some(listing)),
            Err(sessions::Error::ShuttingDown) => {
                log::info!("{} for {}: refused; shutting down", program.service, caller.id);
                Err(ShuttingDown)
            }
            Err(e) => {
                log::warn!("{} for {}: not listed: {e}", program.service, caller.id);
                Ok(None)
            }
        }
    }

    fn command(&self, program: &Program, caller: &Caller, number: Option<Number>) -> Command {
        let mut command = Command::new(&program.path);
        command
            .args(&program.args)
            .env(variables::REMOTE_USER, caller.id.to_string())
            .env(variables::PROTOCOL, caller.protocol.env_word())
            .env(variables::CONFIG, &self.config)
            .env_remove(variables::SESSION)
            .env_remove(variables::HANDED)
            .env_remove(variables::AUTHENTICATED)
            .env_remove(variables::MAY_TRANSMIT);
        for name in handler::OF_THE_CONNECTION {
            command.env_remove(name);
        }
        if let Some(number) = number {
            command.env(variables::SESSION, number.to_string());
        }
        if caller.authenticated {
            command.env(variables::AUTHENTICATED, "true");
        }
        if caller.may_transmit {
            command.env(variables::MAY_TRANSMIT, "true");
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
        errors: Errors,
    ) -> std::io::Result<Child> {
        let mut command = self.command(program, caller, number);
        end.attach(&mut command)?;
        if errors == Errors::Logged {
            command.stderr(Stdio::inherit());
        }
        urf::stationd::pass(station, command.as_std_mut())?;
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
        command.env(variables::HANDED, "true").stdin(Stdio::from(connection));
        urf::stationd::pass(station, command.as_std_mut())?;
        command.spawn()
    }

    pub async fn hand(&self, program: Program, caller: Caller, call: Box<dyn Ringing>) {
        let _running = self.running.token();
        let terminal = match program.attach {
            Attach::Tty => sessions::Terminal::Program,
            Attach::Socket | Attach::Pty { .. } => sessions::Terminal::Absent,
        };
        let Ok(listing) = self.listed(&program, &caller, terminal).await else { return };
        let connection = match call.hand().await {
            Ok(connection) => connection,
            Err(e) => {
                log::warn!("{} for {}: packetd kept the call: {e}", program.service, caller.id);
                abandon(listing).await;
                return;
            }
        };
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
        let ended = tokio::select! {
            ended = child.wait() => ended,
            () = self.ending.cancelled() => urf::child::terminate(&mut child, self.grace).await,
        };
        if let Err(e) = ended {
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
        let services = socket::Services { discipline, directory: self.directory.clone() };
        if let Err(e) = socket::serve(station, services, over.clone()) {
            log::warn!("{}: no station socket for pid {pid}: {e}", program.service);
        }
        Running { pid, over, seat }
    }

    pub async fn run(
        &self,
        program: Program,
        caller: Caller,
        terminal: Terminal,
        circuit: Circuit,
    ) {
        let _running = self.running.token();
        let shown = match program.attach {
            Attach::Tty => sessions::Terminal::Holder,
            Attach::Socket | Attach::Pty { .. } => sessions::Terminal::Absent,
        };
        let listing = match self.listed(&program, &caller, shown).await {
            Ok(listing) => listing,
            Err(why) => {
                let mut line = why.to_string().into_bytes();
                line.extend_from_slice(terminal.config.line_ending.as_bytes());
                let _ = circuit.send(line.into()).await;
                circuit.disconnect();
                return;
            }
        };
        let ran = Ran { listing, terminal, errors: Errors::ToTheCaller };
        self.carry(program, caller, ran, circuit).await;
    }

    pub async fn run_aside(&self, program: Program, caller: Caller, circuit: Circuit) {
        let _running = self.running.token();
        if self.ending.is_cancelled() {
            circuit.disconnect();
            return;
        }
        let ran = Ran { listing: None, terminal: internet_terminal(true), errors: Errors::Logged };
        self.carry(program, caller, ran, circuit).await;
    }

    async fn carry(&self, program: Program, caller: Caller, ran: Ran, circuit: Circuit) {
        let Ran { listing, terminal, errors } = ran;
        let number = listing.as_ref().map(Listing::number);
        let started = attachment(program.attach).and_then(|Attachment { ours, program: end }| {
            let (station, station_child) = std::os::unix::net::UnixStream::pair()?;
            if let Some(size) = terminal.size {
                ours.resize(size)?;
            }
            let child = self.spawn(&program, &caller, number, end, station_child.into(), errors)?;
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
            () = self.ending.cancelled() => {
                let _ = urf::child::terminate(child, self.grace).await;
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
