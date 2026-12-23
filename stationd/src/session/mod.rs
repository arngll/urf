// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

use stationd::table::{Entry, Seat, Table, Tell};
use urf::circuit::Circuit;
use urf::config::services::Attach;
use urf::transport::Address;
use urf::transport::Protocol;
use urf::types::{port, station};

pub(crate) mod call;
mod discipline;
mod forward;
mod network;
mod relay;
mod socket;

pub(crate) use socket::Conferencing;

pub(crate) use discipline::{Attachment, Terminal, attach};

const STATION_SOCKET: RawFd = urf::station::DESCRIPTOR;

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
    table: Table,
    calls: call::Calls,
    conferencing: socket::Conferencing,
    forward: Option<urf::mail::forward::Handle>,
    auth: urf::auth::AuthService,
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
        table: Table,
        calls: call::Calls,
        conferencing: socket::Conferencing,
        forward: Option<urf::mail::forward::Handle>,
        auth: urf::auth::AuthService,
        grace: Duration,
    ) -> Self {
        Self { config, table, calls, conferencing, forward, auth, grace }
    }

    fn sysop(&self, caller: &Caller) -> bool {
        caller.authenticated && self.auth.is_sysop(caller.id.operator())
    }

    fn command(&self, program: &Program, caller: &Caller) -> Command {
        let mut command = Command::new(&program.path);
        command
            .args(&program.args)
            .env("URF_REMOTE_USER", caller.id.to_string())
            .env("URF_PROTOCOL", caller.protocol.env_word())
            .env("URF_CONFIG", &self.config)
            .env_remove("URF_AUTHENTICATED");
        if caller.authenticated {
            command.env("URF_AUTHENTICATED", "true");
        }
        command
    }

    fn spawn(
        &self,
        program: &Program,
        caller: &Caller,
        child_end: &OwnedFd,
        station: &OwnedFd,
    ) -> std::io::Result<Child> {
        let mut command = self.command(program, caller);
        command.stdin(stdio(child_end)?).stdout(stdio(child_end)?).stderr(stdio(child_end)?);
        let station = station.as_raw_fd();
        let controlling = matches!(program.attach, Attach::Pty { .. });
        // SAFETY: `inherit` runs in the child between `fork` and `exec`, so it
        // may make only calls that are safe in a signal handler. It makes
        // system calls through rustix and allocates nothing. `station` is open
        // then, because our caller borrows it to us until `spawn` returns.
        unsafe {
            command.pre_exec(move || inherit(station, controlling));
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
        let started = attachment(program.attach).and_then(|(ours, theirs)| {
            let (station, station_child) = std::os::unix::net::UnixStream::pair()?;
            let child = self.spawn(&program, &caller, &theirs, &station_child.into())?;
            Ok((ours, station, child))
        });
        let (ours, station, mut child) = match started {
            Ok(started) => started,
            Err(e) => {
                log::warn!("{}: cannot run {}: {e}", program.service, program.path.display());
                circuit.disconnect();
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
                return;
            }
        };
        let entry = Entry {
            caller: caller.id,
            protocol: caller.protocol,
            service: program.service.clone(),
            pid,
            since: jiff::Timestamp::now(),
            remote: caller.remote.clone(),
            port: caller.port.clone(),
            tell: bridged
                .discipline
                .clone()
                .map(|discipline| Arc::new(discipline) as Arc<dyn Tell>),
        };
        let seat = self.table.enter(entry).await;
        match station.set_nonblocking(true).and_then(|()| UnixStream::from_std(station)) {
            Ok(station) => {
                let services = socket::Services {
                    discipline: bridged.discipline,
                    sessions: socket::Sessions {
                        table: self.table.clone(),
                        number: seat.as_ref().map(Seat::number),
                        sysop: self.sysop(&caller),
                    },
                    call: call::Call {
                        calls: self.calls.clone(),
                        caller: caller.clone(),
                        placed: seat.as_ref().map(|seat| (self.table.clone(), seat.number())),
                    },
                    conferences: socket::Conferences {
                        conferencing: self.conferencing.clone(),
                        caller: caller.id,
                        seats: tokio::sync::Mutex::default(),
                    },
                    forward: self.forward.clone().map(|handle| forward::Forward { handle }),
                };
                socket::serve(station, services, ended.clone());
            }
            Err(e) => log::warn!("{}: no station socket for pid {pid}: {e}", program.service),
        }
        self.supervise(&mut child, bridged.hung_up, bridged.done).await;
        ended.cancel();
        drop(seat);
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
        if let Some(pid) =
            child.id().and_then(|pid| rustix::process::Pid::from_raw(i32::try_from(pid).ok()?))
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        if tokio::time::timeout(self.grace, child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    }
}

fn inherit(station: RawFd, controlling: bool) -> std::io::Result<()> {
    if controlling {
        rustix::process::setsid()?;
        // SAFETY: Descriptor 0 is open. `spawn` gives the command a standard
        // input, and that is in place before `inherit` runs. The borrow ends
        // with this statement.
        rustix::process::ioctl_tiocsctty(unsafe { rustix::fd::BorrowedFd::borrow_raw(0) })?;
    }
    if station == STATION_SOCKET {
        // SAFETY: `station` is the program's end of the station socket, which
        // `spawn` borrows until the child has started, so it is open here.
        let fd = unsafe { rustix::fd::BorrowedFd::borrow_raw(station) };
        return Ok(rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::empty())?);
    }
    // SAFETY: Nothing establishes that descriptor 3 is open or that we own it,
    // which an `OwnedFd` is meant to show. We use it only to name the
    // descriptor that `dup2` replaces, and we forget it below, so it is never
    // closed here.
    let mut three = unsafe { OwnedFd::from_raw_fd(STATION_SOCKET) };
    // SAFETY: `station` is the program's end of the station socket, which
    // `spawn` borrows until the child has started, so it is open here.
    let duplicated =
        rustix::io::dup2(unsafe { rustix::fd::BorrowedFd::borrow_raw(station) }, &mut three);
    std::mem::forget(three);
    Ok(duplicated?)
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
