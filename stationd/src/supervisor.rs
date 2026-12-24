// SPDX-License-Identifier: ISC

use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use station_api::v1::lookup_server::LookupServer;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio::time::Instant;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::lookup::Directory;
use urf::dial::Address;
use urf::retry::Backoff;
use urf::station::lookup::Service;
use urf::telemetry::TelemetryConfig;

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const SETTLED: Duration = Duration::from_secs(60);
const STOP: Duration = Duration::from_secs(5);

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub service: Service,
    pub path: PathBuf,
    pub stanza: String,
}

struct Listening {
    program: Program,
    listener: UnixListener,
    address: Address,
}

impl Listening {
    fn bind(sockets: &Path, program: Program) -> std::io::Result<Self> {
        let path = sockets.join(format!("{}.sock", program.service));
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        Ok(Self { program, listener, address: Address::Unix(path) })
    }
}

pub struct Supervisor {
    directory: Directory,
    services: Vec<Running>,
}

struct Running {
    stopping: CancellationToken,
    supervised: tokio::task::JoinHandle<()>,
}

impl Supervisor {
    pub fn start(
        sockets: &Path,
        programs: Vec<Program>,
        elsewhere: impl IntoIterator<Item = (Service, Address)>,
        telemetry: &TelemetryConfig,
    ) -> std::io::Result<Self> {
        let sockets = std::path::absolute(sockets)?;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&sockets)?;
        let listening = programs
            .into_iter()
            .map(|program| Listening::bind(&sockets, program))
            .collect::<std::io::Result<Vec<_>>>()?;
        let directory: Directory = listening
            .iter()
            .map(|listening| (listening.program.service, listening.address.clone()))
            .chain(elsewhere)
            .collect();
        let environment = environment(telemetry, |name| std::env::var_os(name).is_some());
        let services = listening
            .into_iter()
            .map(|Listening { program, listener, .. }| {
                Supervised {
                    program,
                    listener,
                    directory: directory.clone(),
                    environment: environment.clone(),
                }
                .start()
            })
            .collect();
        Ok(Self { directory, services })
    }

    pub fn directory(&self) -> &Directory {
        &self.directory
    }

    pub async fn stop(self) {
        for Running { stopping, supervised } in self.services.into_iter().rev() {
            stopping.cancel();
            let _ = supervised.await;
        }
    }
}

type Environment = Vec<(&'static str, String)>;

fn environment(telemetry: &TelemetryConfig, set: impl Fn(&str) -> bool) -> Environment {
    [
        ("RUST_LOG", Some(&telemetry.log_filter)),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", telemetry.otlp_endpoint.as_ref()),
    ]
    .into_iter()
    .filter(|(name, _)| !set(name))
    .filter_map(|(name, value)| Some((name, value?.clone())))
    .collect()
}

struct Supervised {
    program: Program,
    listener: UnixListener,
    directory: Directory,
    environment: Environment,
}

struct Process {
    child: Child,
    since: Instant,
    _station: DropGuard,
}

impl Supervised {
    fn start(self) -> Running {
        let stopping = CancellationToken::new();
        let first = self.launch();
        let supervised = tokio::spawn(self.supervise(first, stopping.clone()));
        Running { stopping, supervised }
    }

    async fn supervise(self, first: std::io::Result<Process>, stopping: CancellationToken) {
        let mut restarts = Restarts::default();
        let mut launched = first;
        loop {
            let up = match launched {
                Ok(process) => self.until_ended(process, &stopping).await,
                Err(e) => {
                    let Program { service, path, .. } = &self.program;
                    log::error!("{service}: cannot run {}: {e}", path.display());
                    Duration::ZERO
                }
            };
            let Some(wait) = restarts.after(up, stopping.is_cancelled()) else { return };
            log::info!("{}: starting again in {} s", self.program.service, wait.as_secs());
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = stopping.cancelled() => return,
            }
            launched = self.launch();
        }
    }

    fn launch(&self) -> std::io::Result<Process> {
        let (station, theirs) = UnixStream::pair()?;
        let mut command = Command::new(&self.program.path);
        command
            .stdin(Stdio::piped())
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .env_remove("OTEL_SERVICE_NAME")
            .process_group(0)
            .kill_on_drop(true);
        let listener = self.listener.try_clone()?;
        urf::service::pass(theirs.into(), listener.into(), command.as_std_mut())?;
        let mut child = command.spawn()?;
        let pid = child.id().unwrap_or_default();
        log::info!("{} ({}): pid {pid}", self.program.service, self.program.path.display());
        if let Some(mut stdin) = child.stdin.take() {
            let stanza = self.program.stanza.clone();
            tokio::spawn(async move { stdin.write_all(stanza.as_bytes()).await });
        }
        let ended = CancellationToken::new();
        let router = tonic::transport::Server::builder()
            .add_service(LookupServer::new(self.directory.clone()));
        crate::station_socket::serve(router, station, ended.clone())?;
        Ok(Process { child, since: Instant::now(), _station: ended.drop_guard() })
    }

    async fn until_ended(&self, mut process: Process, stopping: &CancellationToken) -> Duration {
        let service = self.program.service;
        let ended = tokio::select! {
            ended = process.child.wait() => ended,
            () = stopping.cancelled() => terminate(&mut process.child, STOP).await,
        };
        match ended {
            Ok(status) if stopping.is_cancelled() => log::info!("{service} stopped: {status}"),
            Ok(status) => log::warn!("{service} ended: {status}"),
            Err(e) => log::warn!("{service}: cannot learn how it ended: {e}"),
        }
        process.since.elapsed()
    }
}

pub async fn terminate(child: &mut Child, grace: Duration) -> std::io::Result<ExitStatus> {
    if let Some(pid) =
        child.id().and_then(|pid| rustix::process::Pid::from_raw(i32::try_from(pid).ok()?))
    {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
    if let Ok(ended) = tokio::time::timeout(grace, child.wait()).await {
        return ended;
    }
    child.start_kill()?;
    child.wait().await
}

#[cfg(test)]
mod tests;
