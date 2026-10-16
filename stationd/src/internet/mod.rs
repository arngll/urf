// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

use urf::auth::AuthService;
use urf::circuit::Circuit;
use urf::config;
use urf::types::station;

mod ssh;
mod telnet;

const CIRCUIT_QUEUE: usize = 32;
const BACKLOG: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Channel {
    Shell,
    Sftp,
    Operator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Login {
    Telnet { authenticated: bool, local_echo: bool },
    Ssh(Channel),
}

impl Login {
    fn named(self) -> &'static str {
        match self {
            Self::Telnet { .. } => "telnet",
            Self::Ssh(Channel::Shell) => "SSH",
            Self::Ssh(Channel::Sftp) => "SFTP",
            Self::Ssh(Channel::Operator) => "TTY-Link operator",
        }
    }
}

pub(crate) struct Offer {
    pub(crate) login: Login,
    pub(crate) service: config::services::Name,
    pub(crate) remote: SocketAddr,
    pub(crate) local: SocketAddr,
    pub(crate) user: station::Id,
    pub(crate) circuit: Circuit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tls {
    Files { cert: PathBuf, key: PathBuf },
    SelfSigned,
}

impl Tls {
    fn presented(tls: &config::services::Tls, station: Option<&Self>) -> Option<Self> {
        match tls {
            config::services::Tls::Own(own) => {
                Some(Self::Files { cert: absolute(&own.cert), key: absolute(&own.key) })
            }
            config::services::Tls::Station => station.cloned(),
        }
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Listen {
    Telnet {
        service: config::services::Name,
        address: SocketAddr,
        tls: Option<Tls>,
        srp: bool,
    },
    Ssh {
        service: config::services::Name,
        address: SocketAddr,
        host_key: Option<PathBuf>,
        operator: Option<station::Callsign>,
    },
}

impl std::fmt::Display for Listen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Telnet { address, .. } => write!(f, "telnet on {address}"),
            Self::Ssh { address, operator: None, .. } => write!(f, "SSH on {address}"),
            Self::Ssh { address, operator: Some(operator), .. } => {
                write!(f, "the TTY-Link operator {operator} on {address}")
            }
        }
    }
}

fn station_tls(config: &config::Config) -> Option<Tls> {
    match &config.tls {
        Some(config::Tls::Pem { cert, key }) => {
            Some(Tls::Files { cert: absolute(cert), key: absolute(key) })
        }
        Some(config::Tls::SelfSigned) => Some(Tls::SelfSigned),
        None => None,
    }
}

fn telnet_listens(config: &config::Config) -> Vec<Listen> {
    let station = station_tls(config);
    let srp = config.mail().is_some_and(|mail| mail.srp);
    let on =
        |service: config::services::Name, binding: &config::services::TcpBinding| Listen::Telnet {
            service,
            address: binding.addr,
            tls: binding.tls.as_ref().and_then(|tls| Tls::presented(tls, station.as_ref())),
            srp,
        };
    let telnet = config
        .services
        .as_ref()
        .and_then(|s| s.telnet.as_ref())
        .into_iter()
        .flat_map(|t| t.tcp.iter())
        .map(|binding| on(config::services::Name::given("telnet"), binding));
    let answered = answered(config).map(|(name, binding)| on(name, binding));
    telnet.chain(answered).collect()
}

fn answered(
    config: &config::Config,
) -> impl Iterator<Item = (config::services::Name, &config::services::TcpBinding)> {
    let spawned =
        config.services.iter().flat_map(|s| s.spawn.iter()).flat_map(|spawn| {
            spawn.address.iter().map(move |address| (spawn.name.clone(), address))
        });
    let ttylink = config
        .ttylink
        .iter()
        .flat_map(|port| port.addresses.iter())
        .map(|address| (config::services::Name::given("ttylink"), address));
    spawned.chain(ttylink).filter_map(|(name, address)| match address {
        config::services::Address::Tcp(binding) => Some((name, binding)),
        config::services::Address::Ax25 { .. } | config::services::Address::Netrom { .. } => None,
    })
}

fn host_key(config: &config::Config) -> Option<PathBuf> {
    match config.services.as_ref().and_then(|s| s.ssh.as_ref()).and_then(|s| s.host_key.as_ref()) {
        Some(path) => Some(absolute(path)),
        None if config.storage.in_memory() => None,
        None => Some(absolute(&config.storage.sqlite_data_dir.join("ssh_host_key"))),
    }
}

fn ssh_listens(config: &config::Config) -> Vec<Listen> {
    let Some(ssh) = config.services.as_ref().and_then(|s| s.ssh.as_ref()) else {
        return Vec::new();
    };
    let host_key = host_key(config);
    ssh.tcp
        .iter()
        .map(|binding| Listen::Ssh {
            service: config::services::Name::given("ssh"),
            address: binding.addr,
            host_key: host_key.clone(),
            operator: None,
        })
        .collect()
}

fn operator_listen(config: &config::Config) -> Option<Listen> {
    let operator = &config.ttylink.as_ref()?.operator;
    Some(Listen::Ssh {
        service: config::services::Name::given("ttylink"),
        address: operator.address,
        host_key: host_key(config),
        operator: Some(operator.callsign),
    })
}

pub(crate) fn listens(config: &config::Config) -> Vec<Listen> {
    let mut listens = telnet_listens(config);
    listens.extend(ssh_listens(config));
    listens.extend(operator_listen(config));
    listens
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("cannot listen on {address}: {source}")]
    Bind { address: SocketAddr, source: std::io::Error },
    #[error("TLS for {address}: {why}")]
    Tls { address: SocketAddr, why: String },
    #[error("SSH host key for {address}: {source}")]
    HostKey { address: SocketAddr, source: ssh::HostKeyError },
}

fn presented(tls: &Tls, node: &station::Id) -> Result<urf::tls::TlsState, String> {
    match tls {
        Tls::SelfSigned => urf::tls::generate_self_signed(&node.to_string()),
        Tls::Files { cert, key } => urf::tls::load_from_pem(cert, key),
    }
    .map_err(|e| e.to_string())
}

pub(crate) fn start(
    listens: &[Listen],
    auth: &AuthService,
    stop: &CancellationToken,
) -> Result<async_channel::Receiver<Offer>, Error> {
    let (offers, receiver) = async_channel::bounded(BACKLOG);
    for listen in listens {
        let (Listen::Telnet { address, .. } | Listen::Ssh { address, .. }) = listen;
        let address = *address;
        let bound = std::net::TcpListener::bind(address)
            .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
            .and_then(tokio::net::TcpListener::from_std)
            .map_err(|source| Error::Bind { address, source })?;
        let local = bound.local_addr().unwrap_or(address);
        match listen {
            Listen::Telnet { service, tls, srp, .. } => {
                let tls = tls
                    .as_ref()
                    .map(|tls| presented(tls, auth.node_id()))
                    .transpose()
                    .map_err(|why| Error::Tls { address, why })?;
                let listener = telnet::Listener {
                    service: service.clone(),
                    local,
                    srp: *srp,
                    auth: auth.clone(),
                    offers: offers.clone(),
                };
                telnet::run(bound, listener, tls, stop.child_token());
            }
            Listen::Ssh { service, host_key, operator, .. } => {
                let key = ssh::host_key(host_key.as_deref())
                    .map_err(|source| Error::HostKey { address, source })?;
                let listener = ssh::Listener {
                    service: service.clone(),
                    local,
                    operator: *operator,
                    auth: auth.clone(),
                    offers: offers.clone(),
                };
                ssh::run(bound, listener, key, stop.child_token());
            }
        }
        log::info!("listening for {listen}");
    }
    Ok(receiver)
}
