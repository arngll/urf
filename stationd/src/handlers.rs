// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

use internet_utils::handler::{Given, Protocol, Tls};
use internet_utils::serve;
use internet_utils::station_socket::Directory;
use urf::child::terminate;
use urf::config::Config;
use urf::config::services::{self, Bindings, ServicesConfig, TcpBinding, TlsConfig};
use urf::port_file::Listeners;
use urf::telemetry::TelemetryConfig;
use urf::types::station;

use crate::listening::Error;
use crate::supervisor::{self, STOP};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub protocol: Protocol,
    pub program: PathBuf,
    pub addr: SocketAddr,
    pub stanza: String,
    pub tls: Option<Tls>,
}

pub fn listeners(
    config: &Config,
    programs: &Path,
    certificate: Option<&TlsConfig>,
) -> Result<Vec<Listener>, Error> {
    let Some(services) = &config.services else { return Ok(Vec::new()) };
    served(services)
        .into_iter()
        .flat_map(|Served { protocol, bindings, stanza }| {
            bindings.iter().map(move |binding| {
                Listener::new(protocol, binding, stanza.clone(), programs, certificate)
            })
        })
        .collect()
}

struct Served<'a> {
    protocol: Protocol,
    bindings: &'a Bindings,
    stanza: String,
}

fn served(services: &ServicesConfig) -> Vec<Served<'_>> {
    let on = |protocol, bindings, stanza| Served { protocol, bindings, stanza };
    let mail = services.bbs.as_ref().map(|bbs| &bbs.listeners);
    let smtp = mail.and_then(|mail| mail.smtp.as_ref());
    let pop3 = mail.and_then(|mail| mail.pop3.as_ref());
    let nntp = mail.and_then(|mail| mail.nntp.as_ref());
    let imap = mail.and_then(|mail| mail.imap.as_ref());
    let ftp = mail.and_then(|mail| mail.ftp.as_ref());
    [
        smtp.map(|smtp| on(Protocol::Smtp, &smtp.tcp, smtp.stanza())),
        pop3.map(|pop3| on(Protocol::Pop3, &pop3.tcp, pop3.stanza())),
        nntp.map(|nntp| on(Protocol::Nntp, &nntp.tcp, nntp.stanza())),
        imap.map(|imap| on(Protocol::Imap, &imap.tcp, imap.stanza())),
        ftp.map(|ftp| on(Protocol::Ftp, &ftp.tcp, ftp.stanza())),
        services.relay.as_ref().map(|relay| on(Protocol::Relay, &relay.tcp, relay.stanza())),
        services.finger.as_ref().map(|finger| on(Protocol::Finger, &finger.tcp, finger.stanza())),
    ]
    .into_iter()
    .flatten()
    .collect()
}

impl Listener {
    fn new(
        protocol: Protocol,
        binding: &TcpBinding,
        stanza: String,
        programs: &Path,
        certificate: Option<&TlsConfig>,
    ) -> Result<Self, Error> {
        let files = match &binding.tls {
            None => None,
            Some(services::Tls::Own(own)) => Some(own),
            Some(services::Tls::Station) => {
                Some(certificate.ok_or(Error::NoStationCertificate(binding.addr))?)
            }
        };
        Ok(Self {
            protocol,
            program: programs.join(protocol.to_string()),
            addr: binding.addr,
            stanza,
            tls: files.map(|files| Tls { starts: protocol.tls_starts(), files: files.clone() }),
        })
    }

    fn presentable(&self) -> Result<(), Error> {
        let Some(Tls { files, .. }) = &self.tls else { return Ok(()) };
        internet_utils::tls::load_from_pem(&files.cert, &files.key)
            .map(|_| ())
            .map_err(|e| Error::Tls { addr: self.addr, why: e.to_string() })
    }
}

#[derive(Debug, Clone)]
pub struct Station {
    pub id: station::Id,
    pub config: PathBuf,
}

impl Station {
    fn gives(&self, listener: &Listener, remote: SocketAddr, local: SocketAddr) -> Given {
        Given {
            protocol: listener.protocol,
            station: self.id,
            remote: unmapped(remote),
            local: unmapped(local),
            config: self.config.clone(),
            stanza: listener.stanza.clone(),
            tls: listener.tls.clone(),
        }
    }
}

fn unmapped(address: SocketAddr) -> SocketAddr {
    let SocketAddr::V6(v6) = address else { return address };
    match v6.ip().to_ipv4_mapped() {
        Some(v4) => SocketAddr::from((v4, v6.port())),
        None => address,
    }
}

pub struct Handlers {
    launcher: Arc<Launcher>,
    arriving: CancellationToken,
    stopping: CancellationToken,
    accepting: Vec<JoinHandle<()>>,
}

impl Handlers {
    pub fn new(
        station: Station,
        directory: Directory,
        telemetry: &TelemetryConfig,
        arriving: CancellationToken,
    ) -> Self {
        let environment =
            supervisor::environment(telemetry, |name| std::env::var_os(name).is_some());
        let launcher = Arc::new(Launcher { station, directory, environment });
        Self { launcher, arriving, stopping: CancellationToken::new(), accepting: Vec::new() }
    }

    pub async fn start(
        &mut self,
        listeners: Vec<Listener>,
        published: &mut Listeners,
    ) -> Result<(), Error> {
        for listener in listeners {
            listener.presentable()?;
            let protocol = listener.protocol;
            let addr = listener.addr;
            match self.accept(listener).await {
                Ok(local) => published.add(protocol.to_string(), local),
                Err(e) => log::error!("{protocol} server on {addr} failed to start: {e}"),
            }
        }
        Ok(())
    }

    async fn accept(&mut self, listener: Listener) -> std::io::Result<SocketAddr> {
        let binding = serve::Binding {
            addr: listener.addr,
            cancel: self.arriving.clone(),
            closing: self.stopping.clone(),
            tls: None,
        };
        let bound = serve::bind(binding, &listener.protocol.to_string()).await?;
        let local = bound.local;
        let (socket, arriving, _) = bound.into_listener();
        let stopping = self.stopping.clone();
        let launcher = self.launcher.clone();
        let listener = Arc::new(listener);
        self.accepting.push(tokio::spawn(async move {
            let name = format!("{} on {local}", listener.protocol);
            let running = serve::accept(socket, &name, &arriving, |stream, remote| {
                run(launcher.clone(), listener.clone(), stopping.clone(), stream, remote)
            })
            .await;
            running.close();
            running.wait().await;
        }));
        Ok(local)
    }

    pub async fn stop(self) {
        self.arriving.cancel();
        self.stopping.cancel();
        for accepting in self.accepting {
            let _ = accepting.await;
        }
    }
}

struct Launcher {
    station: Station,
    directory: Directory,
    environment: supervisor::Environment,
}

struct Process {
    child: Child,
    _station: DropGuard,
}

impl Launcher {
    fn launch(
        &self,
        listener: &Listener,
        stream: TcpStream,
        remote: SocketAddr,
    ) -> std::io::Result<Process> {
        let given = self.station.gives(listener, remote, stream.local_addr()?);
        let stream = stream.into_std()?;
        stream.set_nonblocking(false)?;
        let connection = OwnedFd::from(stream);
        let (station, ended) = crate::station_socket::lookup(&self.directory)?;
        let mut command = Command::new(&listener.program);
        for (name, _) in std::env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"URF_") {
                command.env_remove(name);
            }
        }
        command
            .stdin(Stdio::from(connection.try_clone()?))
            .stdout(Stdio::from(connection))
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .env_remove("OTEL_SERVICE_NAME")
            .envs(given.variables())
            .process_group(0)
            .kill_on_drop(true);
        urf::station::pass(station.into(), command.as_std_mut())?;
        Ok(Process { child: command.spawn()?, _station: ended })
    }
}

async fn run(
    launcher: Arc<Launcher>,
    listener: Arc<Listener>,
    stopping: CancellationToken,
    stream: TcpStream,
    remote: SocketAddr,
) {
    let Listener { protocol, program, .. } = &*listener;
    let mut process = match launcher.launch(&listener, stream, remote) {
        Ok(process) => process,
        Err(e) => {
            log::error!("{protocol} for {remote}: cannot run {}: {e}", program.display());
            return;
        }
    };
    let pid = process.child.id().unwrap_or_default();
    log::info!("{protocol} ({}) for {remote}: pid {pid}", program.display());
    let ended = tokio::select! {
        ended = process.child.wait() => ended,
        () = stopping.cancelled() => terminate(&mut process.child, STOP).await,
    };
    match ended {
        Ok(status) if status.success() || stopping.is_cancelled() => {
            log::info!("{protocol} for {remote}: pid {pid} ended: {status}");
        }
        Ok(status) => log::warn!("{protocol} for {remote}: pid {pid} ended: {status}"),
        Err(e) => log::warn!("{protocol} for {remote}: cannot learn how pid {pid} ended: {e}"),
    }
}

#[cfg(test)]
mod tests;
