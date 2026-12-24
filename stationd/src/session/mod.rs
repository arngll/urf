// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

use stationd::lookup::Directory;
use urf::circuit::Circuit;
use urf::circuit::tty::Terminal;
use urf::config::services::Attach;
use urf::transport::Address;
use urf::transport::Protocol;
use urf::types::{port, station};
use userd_client::sessions::{self, Number, Opening, Sessions};

pub(crate) mod call;
mod discipline;
mod forward;
mod listing;
mod relay;
mod socket;

pub(crate) use socket::Conferencing;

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
    calls: call::Calls,
    conferencing: socket::Conferencing,
    forward: Option<urf::mail::forward::Handle>,
    grace: Duration,
}

enum Attached {
    Socket(std::os::unix::net::UnixStream),
    Pty(OwnedFd),
}

fn attachment(attach: Attach) -> std::io::Result<(Attached, OwnedFd)> {
    match attach {
        Attach::Tty | Attach::Socket => {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
            Ok((Attached::Socket(ours), theirs.into()))
        }
        Attach::Pty { signals } => {
            let (master, slave) = relay::pty(signals)?;
            Ok((Attached::Pty(master), slave))
        }
    }
}

fn stdio(fd: &OwnedFd) -> std::io::Result<Stdio> {
    Ok(Stdio::from(fd.try_clone()?))
}

impl Manager {
    pub(crate) fn new(
        config: PathBuf,
        sessions: Sessions,
        directory: Directory,
        calls: call::Calls,
        conferencing: socket::Conferencing,
        forward: Option<urf::mail::forward::Handle>,
        grace: Duration,
    ) -> Self {
        Self { config, sessions, directory, calls, conferencing, forward, grace }
    }

    async fn listed(&self, program: &Program, caller: &Caller) -> Option<Listing> {
        let opening = Opening {
            number: None,
            caller: caller.id,
            protocol: caller.protocol,
            service: program.service.clone(),
            pid: None,
            since: jiff::Timestamp::now(),
            remote: caller.remote.clone(),
            port: caller.port.clone(),
            terminal: match program.attach {
                Attach::Tty => sessions::Terminal::Holder,
                Attach::Socket | Attach::Pty { .. } => sessions::Terminal::Absent,
            },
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
        child_end: &OwnedFd,
        station: OwnedFd,
    ) -> std::io::Result<Child> {
        let mut command = self.command(program, caller, number);
        command.stdin(stdio(child_end)?).stdout(stdio(child_end)?).stderr(stdio(child_end)?);
        urf::station::pass(station, command.as_std_mut())?;
        if matches!(program.attach, Attach::Pty { .. }) {
            // SAFETY: `take_terminal` runs in the child between `fork` and
            // `exec`, so it may make only calls that are safe in a signal
            // handler. It makes system calls through rustix and allocates
            // nothing.
            unsafe {
                command.pre_exec(take_terminal);
            }
        }
        command.spawn()
    }

    pub(crate) async fn run(
        &self,
        program: Program,
        caller: Caller,
        terminal: Terminal,
        circuit: Circuit,
    ) {
        let listing = self.listed(&program, &caller).await;
        let number = listing.as_ref().map(Listing::number);
        let started = attachment(program.attach).and_then(|(ours, theirs)| {
            let (station, station_child) = std::os::unix::net::UnixStream::pair()?;
            let child = self.spawn(&program, &caller, number, &theirs, station_child.into())?;
            Ok((ours, station, child))
        });
        let (ours, station, mut child) = match started {
            Ok(started) => started,
            Err(e) => {
                log::warn!("{}: cannot run {}: {e}", program.service, program.path.display());
                circuit.disconnect();
                abandon(listing).await;
                return;
            }
        };
        let pid = child.id().unwrap_or_default();
        log::info!(
            "{} ({}) for {} by {}: pid {pid}",
            program.service,
            program.path.display(),
            caller.id,
            caller.protocol
        );
        let ended = CancellationToken::new();
        let bridged = match bridge(ours, program.attach, terminal, circuit) {
            Ok(bridged) => bridged,
            Err(e) => {
                log::warn!("{}: cannot attach to pid {pid}: {e}", program.service);
                let _ = child.start_kill();
                let _ = child.wait().await;
                abandon(listing).await;
                return;
            }
        };
        let seat = match listing {
            Some(listing) => {
                Some(listing.started(pid, bridged.discipline.clone(), ended.clone()).await)
            }
            None => None,
        };
        let services = socket::Services {
            discipline: bridged.discipline,
            directory: self.directory.clone(),
            call: call::Call {
                calls: self.calls.clone(),
                caller: caller.clone(),
                seat: seat.clone(),
            },
            conferences: socket::Conferences {
                conferencing: self.conferencing.clone(),
                caller: caller.id,
                seats: tokio::sync::Mutex::default(),
            },
            forward: self.forward.clone().map(|handle| forward::Forward { handle }),
        };
        if let Err(e) = socket::serve(station, services, ended.clone()) {
            log::warn!("{}: no station socket for pid {pid}: {e}", program.service);
        }
        self.supervise(&mut child, bridged.hung_up, bridged.done).await;
        ended.cancel();
        if let Some(seat) = seat {
            listing::hang_up(&seat).await;
        }
        log::info!("{} for {}: pid {pid} ended", program.service, caller.id);
    }

    async fn supervise(
        &self,
        child: &mut Child,
        hung_up: CancellationToken,
        mut done: tokio::task::JoinHandle<()>,
    ) {
        tokio::select! {
            _ = child.wait() => {}
            () = hung_up.cancelled() => self.end(child).await,
        }
        if tokio::time::timeout(self.grace, &mut done).await.is_err() {
            done.abort();
        }
    }

    async fn end(&self, child: &mut Child) {
        if tokio::time::timeout(self.grace, child.wait()).await.is_ok() {
            return;
        }
        let _ = stationd::supervisor::terminate(child, self.grace).await;
    }
}

async fn abandon(listing: Option<Listing>) {
    if let Some(listing) = listing {
        listing.abandon().await;
    }
}

fn take_terminal() -> std::io::Result<()> {
    rustix::process::setsid()?;
    // SAFETY: Descriptor 0 is open. `spawn` gives the command a standard
    // input, and that is in place before `take_terminal` runs. The borrow ends
    // with this statement.
    rustix::process::ioctl_tiocsctty(unsafe { rustix::fd::BorrowedFd::borrow_raw(0) })?;
    Ok(())
}

struct Bridged {
    discipline: Option<discipline::Discipline>,
    hung_up: CancellationToken,
    done: tokio::task::JoinHandle<()>,
}

fn bridge(
    ours: Attached,
    attach: Attach,
    terminal: Terminal,
    circuit: Circuit,
) -> std::io::Result<Bridged> {
    match (ours, attach) {
        (Attached::Socket(socket), Attach::Tty) => {
            socket.set_nonblocking(true)?;
            let bridged = discipline::start(circuit, UnixStream::from_std(socket)?, terminal);
            Ok(Bridged {
                discipline: Some(bridged.discipline),
                hung_up: bridged.hung_up,
                done: bridged.done,
            })
        }
        (Attached::Socket(socket), _) => {
            socket.set_nonblocking(true)?;
            let urf::circuit::Pumped { hung_up, done } =
                urf::circuit::pump(circuit, UnixStream::from_std(socket)?);
            Ok(Bridged { discipline: None, hung_up, done })
        }
        (Attached::Pty(master), _) => {
            let urf::circuit::Pumped { hung_up, done } =
                urf::circuit::pump(circuit, relay::Master::new(master)?);
            Ok(Bridged { discipline: None, hung_up, done })
        }
    }
}

#[cfg(test)]
mod tests;
