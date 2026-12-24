// SPDX-License-Identifier: ISC

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use urf::circuit::Circuit;
use urf::config;
use urf::types::station;

mod ssh;
mod telnet;

const CIRCUIT_QUEUE: usize = 32;
pub(crate) const BACKLOG: usize = 16;

#[derive(Clone)]
pub(crate) enum Channel {
    Shell,
    Sftp,
    Operator(crate::ttylink::Port),
}

#[derive(Clone)]
pub(crate) enum Login {
    Telnet { authenticated: bool, local_echo: bool },
    Ssh(Channel),
    Web,
}

impl Login {
    fn named(&self) -> &'static str {
        match self {
            Self::Telnet { .. } => "telnet",
            Self::Ssh(Channel::Shell) => "SSH",
            Self::Ssh(Channel::Sftp) => "SFTP",
            Self::Ssh(Channel::Operator(_)) => "TTY-Link operator",
            Self::Web => "web terminal",
        }
    }
}

pub(crate) struct Offer {
    pub(crate) login: Login,
    pub(crate) service: config::services::Name,
    pub(crate) local: SocketAddr,
    pub(crate) remote: Option<SocketAddr>,
    pub(crate) user: station::Id,
    pub(crate) circuit: Circuit,
    pub(crate) answered: Option<tokio::sync::oneshot::Sender<()>>,
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

#[derive(Clone)]
pub(crate) enum Listen {
    Telnet {
        service: config::services::Name,
        binding: config::services::TcpBinding,
        srp: bool,
    },
    Ssh {
        service: config::services::Name,
        address: SocketAddr,
        host_key: Option<PathBuf>,
        operator: Option<crate::ttylink::Port>,
    },
}

impl std::fmt::Display for Listen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Telnet { .. } => write!(f, "telnet"),
            Self::Ssh { operator: None, .. } => write!(f, "SSH"),
            Self::Ssh { operator: Some(port), .. } => {
                write!(f, "the TTY-Link operator {}", port.operator())
            }
        }
    }
}

fn telnet_listens(config: &config::Config) -> Vec<Listen> {
    let srp = config.mail().is_some_and(|mail| mail.srp);
    let on = |service: config::services::Name, binding: &config::services::TcpBinding| {
        Listen::Telnet { service, binding: binding.clone(), srp }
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

fn operator_listen(config: &config::Config, port: &crate::ttylink::Port) -> Listen {
    Listen::Ssh {
        service: config::services::Name::given("ttylink"),
        address: port.address(),
        host_key: host_key(config),
        operator: Some(port.clone()),
    }
}

pub(crate) fn listens(
    config: &config::Config,
    ttylink: Option<&crate::ttylink::Port>,
) -> Vec<Listen> {
    let mut listens = telnet_listens(config);
    listens.extend(ssh_listens(config));
    listens.extend(ttylink.map(|port| operator_listen(config, port)));
    listens
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("cannot listen on {address}: {source}")]
    Bind { address: SocketAddr, source: std::io::Error },
    #[error(transparent)]
    Tls(#[from] stationd::servers::Error),
    #[error("SSH host key for {address}: {source}")]
    HostKey { address: SocketAddr, source: ssh::HostKeyError },
}

impl Listen {
    fn service(&self) -> &str {
        match self {
            Self::Telnet { service, .. } | Self::Ssh { service, operator: None, .. } => {
                service.as_str()
            }
            Self::Ssh { operator: Some(_), .. } => "ttylink.operator",
        }
    }

    fn binding(&self) -> config::services::TcpBinding {
        match self {
            Self::Telnet { binding, .. } => binding.clone(),
            Self::Ssh { address, .. } => config::services::TcpBinding { addr: *address, tls: None },
        }
    }
}

pub(crate) async fn start(
    listens: &[Listen],
    servers: &stationd::servers::Servers,
    offers: &async_channel::Sender<Offer>,
    listeners: &mut urf::port_file::Listeners,
) -> Result<(), Error> {
    for listen in listens {
        let binding = servers.binding(&listen.binding())?;
        let address = binding.addr;
        let bound = internet_utils::serve::bind(binding, &listen.to_string())
            .await
            .map_err(|source| Error::Bind { address, source })?;
        listeners.add(listen.service(), bound.local);
        match listen {
            Listen::Telnet { service, srp, .. } => {
                let listener = telnet::Listener {
                    service: service.clone(),
                    local: bound.local,
                    srp: *srp,
                    auth: servers.users.auth.clone(),
                    offers: offers.clone(),
                };
                telnet::run(bound, listener);
            }
            Listen::Ssh { service, host_key, operator, .. } => {
                let key = ssh::host_key(host_key.as_deref())
                    .map_err(|source| Error::HostKey { address, source })?;
                let listener = ssh::Listener {
                    service: service.clone(),
                    local: bound.local,
                    operator: operator.clone(),
                    auth: servers.users.auth.clone(),
                    offers: offers.clone(),
                };
                ssh::run(bound, listener, key);
            }
        }
    }
    Ok(())
}
