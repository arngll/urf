// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio::time::Instant;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::sockets::Locked;
use crate::station_socket::{self, Station};
use internet_utils::station_socket::Directory;
use urf::child::terminate;
use urf::dial::Address;
use urf::retry::Backoff;
use urf::service::{Inherited, passing};
use urf::stationd::lookup::Service;
use urf::telemetry::TelemetryConfig;

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const SETTLED: Duration = Duration::from_secs(60);
pub(crate) const STOP: Duration = Duration::from_secs(5);
const MODEM_STOP: Duration = Duration::from_secs(25);

#[derive(Debug)]
struct Restarts(Backoff);

impl Default for Restarts {
    fn default() -> Self {
        Self(Backoff::doubling(FIRST_WAIT, LONGEST_WAIT))
    }
}

impl Restarts {
    fn after(&mut self, up: Duration, stopping: bool) -> Option<Duration> {
        if stopping {
            return None;
        }
        if up >= SETTLED {
            self.0.reset();
        }
        Some(self.0.wait())
    }
}

pub struct Program {
    name: String,
    path: PathBuf,
    given: Given,
    stop_limit: Duration,
}

enum Given {
    Arguments(Vec<OsString>),
    Attached(Attached),
}

impl Program {
    pub fn with_arguments(
        name: impl Into<String>,
        path: PathBuf,
        arguments: Vec<OsString>,
    ) -> Self {
        let name = name.into();
        let stop_limit = if name == "modem" { MODEM_STOP } else { STOP };
        Self { name, path, given: Given::Arguments(arguments), stop_limit }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceProgram {
    pub service: Service,
    pub path: PathBuf,
    pub stanza: String,
    pub config: Option<PathBuf>,
    pub takes_descriptors: bool,
}

#[derive(Clone, Default)]
pub struct Passer(Arc<Mutex<Option<passing::Passer>>>);

impl From<passing::Passer> for Passer {
    fn from(running: passing::Passer) -> Self {
        Self(Arc::new(Mutex::new(Some(running))))
    }
}

impl Passer {
    pub fn is_connected(&self) -> bool {
        self.running().is_some()
    }

    pub fn pass(&self, number: u64, connection: BorrowedFd<'_>) -> std::io::Result<()> {
        match self.running().as_ref() {
            Some(running) => running.pass(number, connection),
            None => Err(std::io::ErrorKind::NotConnected.into()),
        }
    }

    fn running(&self) -> MutexGuard<'_, Option<passing::Passer>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open(&self) -> std::io::Result<(Passing, OwnedFd)> {
        let (passer, passed) = passing::pair()?;
        *self.running() = Some(passer);
        Ok((Passing(self.clone()), passed))
    }
}

struct Passing(Passer);

impl Drop for Passing {
    fn drop(&mut self) {
        *self.0.running() = None;
    }
}

struct Listening {
    program: ServiceProgram,
    listener: UnixListener,
    address: Address,
}

impl Listening {
    fn bind(sockets: &Path, program: ServiceProgram) -> std::io::Result<Self> {
        let path = sockets.join(format!("{}.sock", program.service));
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        Ok(Self { program, listener, address: Address::Unix(path) })
    }
}

pub struct Services {
    pub directory: Directory,
    pub programs: Vec<Program>,
    passers: BTreeMap<Service, Passer>,
    environment: Environment,
    station: Station,
}

impl Services {
    pub fn bind(
        sockets: &Locked,
        programs: Vec<ServiceProgram>,
        elsewhere: impl IntoIterator<Item = (Service, Address)>,
        telemetry: &TelemetryConfig,
        station: Station,
    ) -> std::io::Result<Self> {
        let listening = programs
            .into_iter()
            .map(|program| Listening::bind(sockets.path(), program))
            .collect::<std::io::Result<Vec<_>>>()?;
        let directory: Directory = listening
            .iter()
            .map(|listening| (listening.program.service, listening.address.clone()))
            .chain(elsewhere)
            .collect();
        let passers: BTreeMap<_, _> = listening
            .iter()
            .filter(|listening| listening.program.takes_descriptors)
            .map(|listening| (listening.program.service, Passer::default()))
            .collect();
        let environment = environment(telemetry, |name| std::env::var_os(name).is_some());
        let programs = listening
            .into_iter()
            .map(|Listening { program, listener, .. }| {
                let ServiceProgram { service, path, stanza, config, .. } = program;
                let given = Given::Attached(Attached {
                    answering: Some(Answering { service, listener }),
                    stanza,
                    config,
                    passer: passers.get(&service).cloned(),
                    directory: directory.clone(),
                    environment: environment.clone(),
                    station,
                });
                Program { name: service.to_string(), path, given, stop_limit: STOP }
            })
            .collect();
        Ok(Self { directory, programs, passers, environment, station })
    }

    pub fn client(&self, name: impl Into<String>, path: PathBuf, stanza: String) -> Program {
        let given = Given::Attached(Attached {
            answering: None,
            stanza,
            config: None,
            passer: None,
            directory: self.directory.clone(),
            environment: self.environment.clone(),
            station: self.station,
        });
        Program { name: name.into(), path, given, stop_limit: STOP }
    }

    pub fn passer(&self, service: Service) -> Option<Passer> {
        self.passers.get(&service).cloned()
    }
}

#[derive(Default)]
pub struct Supervisor {
    running: Vec<Running>,
}

struct Running {
    service: Option<Service>,
    stopping: CancellationToken,
    supervised: tokio::task::JoinHandle<()>,
}

impl Supervisor {
    pub fn start(&mut self, programs: Vec<Program>) {
        self.running.extend(programs.into_iter().map(Program::start));
    }

    pub fn start_when(
        &mut self,
        ready: impl Future<Output = ()> + Send + 'static,
        programs: Vec<Program>,
    ) {
        let stopping = CancellationToken::new();
        let stopped = stopping.clone();
        let supervised = tokio::spawn(async move {
            if stopped.run_until_cancelled(ready).await.is_none() {
                return;
            }
            let mut started = Self::default();
            started.start(programs);
            stopped.cancelled().await;
            started.stop().await;
        });
        self.running.push(Running { service: None, stopping, supervised });
    }

    pub async fn stop_service(&mut self, service: Service) {
        let Some(at) = self.running.iter().position(|running| running.service == Some(service))
        else {
            return;
        };
        let running = &mut self.running[at];
        running.stopping.cancel();
        let _ = (&mut running.supervised).await;
        self.running.remove(at);
    }

    pub async fn stop(self) {
        for Running { stopping, supervised, .. } in self.running.into_iter().rev() {
            stopping.cancel();
            let _ = supervised.await;
        }
    }
}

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

struct Answering {
    service: Service,
    listener: UnixListener,
}

struct Attached {
    answering: Option<Answering>,
    stanza: String,
    config: Option<PathBuf>,
    passer: Option<Passer>,
    directory: Directory,
    environment: Environment,
    station: Station,
}

struct Connected {
    _station: DropGuard,
    _passing: Option<Passing>,
}

impl Attached {
    fn spawn(&self, command: &mut Command) -> std::io::Result<(Child, Connected)> {
        let (station, ended) = station_socket::service(&self.directory, self.station)?;
        let (passing, passed) = self.passer.as_ref().map(Passer::open).transpose()?.unzip();
        let listener = self.answering.as_ref().map(|a| a.listener.try_clone()).transpose()?;
        let inherited =
            Inherited { station: station.into(), listener: listener.map(Into::into), passed };
        command
            .stdin(Stdio::piped())
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .env_remove("URF_CONFIG")
            .envs(self.config.iter().map(|path| ("URF_CONFIG", path)));
        urf::service::pass(inherited, command.as_std_mut())?;
        let mut child = command.spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            let stanza = self.stanza.clone();
            tokio::spawn(async move { stdin.write_all(stanza.as_bytes()).await });
        }
        Ok((child, Connected { _station: ended, _passing: passing }))
    }
}

struct Process {
    child: Child,
    since: Instant,
    _connected: Option<Connected>,
}

impl Program {
    fn start(self) -> Running {
        let service = match &self.given {
            Given::Arguments(_) => None,
            Given::Attached(attached) => attached.answering.as_ref().map(|a| a.service),
        };
        let stopping = CancellationToken::new();
        let first = self.launch();
        let supervised = tokio::spawn(self.supervise(first, stopping.clone()));
        Running { service, stopping, supervised }
    }

    async fn supervise(self, first: std::io::Result<Process>, stopping: CancellationToken) {
        let mut restarts = Restarts::default();
        let mut launched = first;
        loop {
            let up = match launched {
                Ok(process) => self.until_ended(process, &stopping).await,
                Err(e) => {
                    let Self { name, path, .. } = &self;
                    log::error!("{name}: cannot run {}: {e}", path.display());
                    Duration::ZERO
                }
            };
            let Some(wait) = restarts.after(up, stopping.is_cancelled()) else { return };
            log::info!("{}: starting again in {} s", self.name, wait.as_secs());
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = stopping.cancelled() => return,
            }
            launched = self.launch();
        }
    }

    fn launch(&self) -> std::io::Result<Process> {
        let Self { name, path, given, .. } = self;
        let mut command = Command::new(path);
        command.env_remove("OTEL_SERVICE_NAME").process_group(0).kill_on_drop(true);
        let (child, connected) = match given {
            Given::Arguments(arguments) => {
                (command.args(arguments).stdin(Stdio::null()).spawn()?, None)
            }
            Given::Attached(attached) => {
                let (child, connected) = attached.spawn(&mut command)?;
                (child, Some(connected))
            }
        };
        let pid = child.id().unwrap_or_default();
        log::info!("{name} ({}): pid {pid}", path.display());
        Ok(Process { child, since: Instant::now(), _connected: connected })
    }

    async fn until_ended(&self, mut process: Process, stopping: &CancellationToken) -> Duration {
        let name = &self.name;
        let ended = tokio::select! {
            ended = process.child.wait() => ended,
            () = stopping.cancelled() => terminate(&mut process.child, self.stop_limit).await,
        };
        match ended {
            Ok(status) if stopping.is_cancelled() => log::info!("{name} stopped: {status}"),
            Ok(status) => log::warn!("{name} ended: {status}"),
            Err(e) => log::warn!("{name}: cannot learn how it ended: {e}"),
        }
        process.since.elapsed()
    }
}

#[cfg(test)]
mod tests;
