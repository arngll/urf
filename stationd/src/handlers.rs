// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use internet_utils::handler::{Given, Protocol, Tls};
use internet_utils::serve;
use stationd_session::child::terminate;
use stationd_session::command::{self, Process};
use stationd_session::station_socket::Directory;
use urf::port_file::Listeners;
use urf::station;
use urf::telemetry::TelemetryConfig;
use urf_config::destinations::{Destinations, Listening, Service};
use urf_config::listener::{self, Serves};
use urf_config::programs::Helpers;
use urf_config::services::{Bindings, Destination, ServicesConfig, TcpBinding, TlsConfig};
use urf_config::{Config, Transmit};

use crate::host_key;
use crate::listening::{Error, load};

const ENDS_WITHIN: Duration = Duration::from_secs(12);
const DESCRIPTORS_OF_THE_STATION_SOCKET: usize = 1;
const DESCRIPTORS_OF_THE_PROCESS: usize = 1;
const DESCRIPTORS_OF_A_HANDLER: usize =
    DESCRIPTORS_OF_THE_STATION_SOCKET + DESCRIPTORS_OF_THE_PROCESS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub name: String,
    pub protocol: Protocol,
    pub program: PathBuf,
    pub addr: SocketAddr,
    pub stanza: String,
    pub tls: Option<Tls>,
}

pub fn listeners<T: Clone>(
    config: &Config,
    destinations: &Destinations<T>,
    helpers: &Helpers,
    certificate: Option<&TlsConfig>,
) -> Result<Vec<Listener>, Error> {
    let host_key = host_key::at(config)?;
    let mut served = telnet(config, destinations);
    served.extend(ssh(config, &host_key));
    served.extend(config.services.iter().flat_map(internet));
    served.into_iter().map(|served| Listener::new(served, helpers, certificate)).collect()
}

struct Served {
    name: String,
    protocol: Protocol,
    binding: TcpBinding,
    stanza: String,
}

fn telnet<T: Clone>(config: &Config, destinations: &Destinations<T>) -> Vec<Served> {
    let srp = config.mail().is_some_and(|mail| mail.srp);
    let on = |name: String, destination, binding: &TcpBinding, transmit: Transmit| Served {
        name,
        protocol: Protocol::Telnet,
        binding: binding.clone(),
        stanza: listener::Telnet {
            destination,
            srp,
            unproved_may_transmit: transmit.allows(&binding.addr),
        }
        .stanza(),
    };
    let own = config.services.iter().filter_map(|services| services.telnet.as_ref());
    let own = own.flat_map(|telnet| {
        telnet
            .tcp
            .iter()
            .map(|binding| on("telnet".to_owned(), Destination::Node, binding, telnet.transmit))
    });
    let services = destinations.listening().map(|Listening { service, binding }| {
        on(published(service), service.destination(), binding, Transmit::Local)
    });
    own.chain(services).collect()
}

fn published<T>(service: &Service<T>) -> String {
    match service {
        Service::Node => "node".to_owned(),
        Service::Bbs => "bbs".to_owned(),
        Service::Chat => "chat".to_owned(),
        Service::Convers => "convers".to_owned(),
        Service::Abtp => "abtp".to_owned(),
        Service::Spawn(spawn) => format!("spawn.{}", spawn.name),
        Service::Gateway(gateway) => format!("gateway.{}", gateway.name),
        Service::TtyLink(_) => "ttylink".to_owned(),
    }
}

fn ssh(config: &Config, host_key: &Path) -> Vec<Served> {
    let on = |name: &str, addr, serves| Served {
        name: name.to_owned(),
        protocol: Protocol::Ssh,
        binding: TcpBinding { addr, tls: None },
        stanza: listener::Ssh { host_key: host_key.to_owned(), serves }.stanza(),
    };
    let own = config.services.iter().filter_map(|services| services.ssh.as_ref());
    let own = own
        .flat_map(|ssh| ssh.tcp.iter())
        .map(|binding| on("ssh", binding.addr, Serves::Destination(Destination::Node)));
    let operator = config.ttylink.iter().map(|ttylink| {
        let operator = &ttylink.operator;
        on("ttylink.operator", operator.address, Serves::Operator(operator.callsign))
    });
    own.chain(operator).collect()
}

fn internet(services: &ServicesConfig) -> Vec<Served> {
    let on = |protocol: Protocol, bindings: &Bindings, stanza: String| -> Vec<Served> {
        let served = |binding: &TcpBinding| Served {
            name: protocol.to_string(),
            protocol,
            binding: binding.clone(),
            stanza: stanza.clone(),
        };
        bindings.iter().map(served).collect()
    };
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
    .flatten()
    .collect()
}

impl Listener {
    fn new(
        Served { name, protocol, binding, stanza }: Served,
        helpers: &Helpers,
        certificate: Option<&TlsConfig>,
    ) -> Result<Self, Error> {
        let files = internet_utils::tls::presented(&binding, certificate)?;
        Ok(Self {
            name,
            protocol,
            program: helpers.path(&protocol.to_string()),
            addr: binding.addr,
            stanza,
            tls: files.map(|files| Tls { starts: protocol.tls_starts(), files: files.clone() }),
        })
    }

    fn presentable(&self) -> Result<(), Error> {
        if let Some(Tls { files, .. }) = &self.tls {
            load(self.addr, files)?;
        }
        Ok(())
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
        let environment = command::environment(telemetry, |name| std::env::var_os(name).is_some());
        let launcher = Arc::new(Launcher { station, directory, environment });
        Self { launcher, arriving, stopping: CancellationToken::new(), accepting: Vec::new() }
    }

    pub async fn start(
        &mut self,
        listeners: Vec<Listener>,
        published: &mut Listeners,
    ) -> Result<(), Error> {
        let most = serve::most_connections(
            "each Internet listener",
            DESCRIPTORS_OF_A_HANDLER * listeners.len(),
        );
        for listener in listeners {
            listener.presentable()?;
            let (name, protocol) = (listener.name.clone(), listener.protocol);
            let addr = listener.addr;
            match self.accept(listener, most).await {
                Ok(local) => published.add(name, local),
                Err(e) => log::error!("{protocol} server on {addr} failed to start: {e}"),
            }
        }
        Ok(())
    }

    async fn accept(&mut self, listener: Listener, most: usize) -> std::io::Result<SocketAddr> {
        let binding =
            serve::Binding { addr: listener.addr, cancel: self.arriving.clone(), tls: None };
        let bound = serve::bind(binding, &listener.protocol.to_string()).await?;
        let local = bound.local;
        let (socket, arriving) = bound.into_listener();
        let stopping = self.stopping.clone();
        let launcher = self.launcher.clone();
        let listener = Arc::new(listener);
        self.accepting.push(tokio::spawn(async move {
            let name = format!("{} on {local}", listener.protocol);
            let running = serve::run_handlers(most, socket, &name, &arriving, |stream, remote| {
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
    environment: command::Environment,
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
        let mut command = command::new(&listener.program, &self.environment);
        command
            .stdin(Stdio::from(connection.try_clone()?))
            .stdout(Stdio::from(connection))
            .envs(given.variables());
        command::spawn(command, &self.directory)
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
        () = stopping.cancelled() => terminate(&mut process.child, ENDS_WITHIN).await,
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
