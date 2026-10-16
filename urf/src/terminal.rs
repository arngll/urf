// SPDX-License-Identifier: ISC

mod session;
pub mod wire;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use terminal_api::v1;
use terminal_api::v1::terminal_client::TerminalClient;
use tokio::task::JoinSet;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::config;
use crate::retry::Backoff;
use crate::transport::Router;

const FIRST_RETRY: Duration = Duration::from_millis(100);
const LONGEST_RETRY: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);
const KEEPALIVE: Duration = Duration::from_secs(20);
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(10);
const WINDOW: u32 = 16 * 1024;

type Client = TerminalClient<tonic::transport::Channel>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tls {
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

fn absolute(path: &std::path::Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listen {
    Telnet { service: config::services::Name, address: SocketAddr, tls: Option<Tls>, srp: bool },
    Ssh { service: config::services::Name, address: SocketAddr, host_key: Option<PathBuf> },
}

impl Listen {
    pub fn service(&self) -> &config::services::Name {
        match self {
            Self::Telnet { service, .. } | Self::Ssh { service, .. } => service,
        }
    }
}

impl std::fmt::Display for Listen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Telnet { address, .. } => write!(f, "telnet on {address}"),
            Self::Ssh { address, .. } => write!(f, "SSH on {address}"),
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

fn telnet(config: &config::Config) -> Vec<Listen> {
    let station = station_tls(config);
    let srp = config.mail().is_some_and(|mail| mail.srp);
    let on =
        |service: config::services::Name, binding: &config::services::TcpBinding| Listen::Telnet {
            service,
            address: binding.addr,
            tls: binding.tls.as_ref().and_then(|tls| Tls::presented(tls, station.as_ref())),
            srp,
        };
    let services = config.services.as_ref();
    let telnet = services
        .and_then(|s| s.telnet.as_ref())
        .into_iter()
        .flat_map(|t| t.tcp.iter())
        .map(|binding| on(config::services::Name::given("telnet"), binding));
    let spawned = services
        .into_iter()
        .flat_map(|s| s.spawn.iter())
        .flat_map(|spawn| spawn.address.iter().map(move |address| (&spawn.name, address)))
        .filter_map(|(name, address)| match address {
            config::services::Address::Tcp(binding) => Some(on(name.clone(), binding)),
            config::services::Address::Ax25 { .. } | config::services::Address::Netrom { .. } => {
                None
            }
        });
    telnet.chain(spawned).collect()
}

fn ssh(config: &config::Config) -> Vec<Listen> {
    let Some(ssh) = config.services.as_ref().and_then(|s| s.ssh.as_ref()) else {
        return Vec::new();
    };
    let host_key = match &ssh.host_key {
        Some(path) => Some(absolute(path)),
        None if config.storage.in_memory() => None,
        None => Some(absolute(&config.storage.sqlite_data_dir.join("ssh_host_key"))),
    };
    ssh.tcp
        .iter()
        .map(|binding| Listen::Ssh {
            service: config::services::Name::given("ssh"),
            address: binding.addr,
            host_key: host_key.clone(),
        })
        .collect()
}

pub fn listens(config: &config::Config) -> Vec<Listen> {
    let mut listens = telnet(config);
    listens.extend(ssh(config));
    listens
}

fn channel(address: &config::tnc::Address) -> tonic::transport::Channel {
    let tuned = |endpoint: tonic::transport::Endpoint| {
        endpoint
            .connect_timeout(CONNECT_TIMEOUT)
            .initial_stream_window_size(WINDOW)
            .http2_keep_alive_interval(KEEPALIVE)
            .keep_alive_timeout(KEEPALIVE_TIMEOUT)
            .keep_alive_while_idle(true)
    };
    match address {
        config::tnc::Address::Tcp { scheme, authority } => tuned(tonic::transport::Endpoint::from(
            config::tnc::Address::tcp_uri(scheme, authority),
        ))
        .connect_lazy(),
        config::tnc::Address::Unix(path) => {
            crate::dial::unix_lazy(tuned(crate::dial::unix_endpoint()), path.clone())
        }
    }
}

pub struct Handle {
    _stop: DropGuard,
}

impl Handle {
    pub fn spawn(
        address: &config::tnc::Address,
        listens: Vec<Listen>,
        router: Arc<dyn Router>,
    ) -> Self {
        let stop = CancellationToken::new();
        let client = TerminalClient::new(channel(address));
        tokio::spawn(stop.clone().run_until_cancelled_owned(run(client, listens, router)));
        Self { _stop: stop.drop_guard() }
    }
}

async fn run(client: Client, listens: Vec<Listen>, router: Arc<dyn Router>) {
    let mut backoff = Backoff::doubling(FIRST_RETRY, LONGEST_RETRY);
    loop {
        let status = attach(client.clone(), &listens, &router, &mut backoff).await;
        log::warn!("stationd is out of reach: {}", status.message());
        tokio::time::sleep(backoff.wait()).await;
    }
}

async fn attach(
    mut client: Client,
    listens: &[Listen],
    router: &Arc<dyn Router>,
    backoff: &mut Backoff,
) -> tonic::Status {
    let mut held = Vec::new();
    let mut calls = JoinSet::new();
    for listen in listens {
        match client.listen(wire::listen_request(listen)).await {
            Ok(reply) => {
                backoff.reset();
                let reply = reply.into_inner();
                let Some(listener) = reply.listener else {
                    close(&mut client, held).await;
                    return tonic::Status::internal("stationd named no listener");
                };
                log::info!("stationd listens for {listen} (listener {})", reply.number);
                held.push(listener.clone());
                let service = listen.service().clone();
                calls.spawn(session::answer(client.clone(), listener, service, router.clone()));
            }
            Err(status) if status.code() == tonic::Code::InvalidArgument => {
                log::warn!("stationd will not listen for {listen}: {}", status.message());
            }
            Err(status) => {
                close(&mut client, held).await;
                return status;
            }
        }
    }
    let status = match calls.join_next().await {
        Some(Ok(status)) => status,
        Some(Err(panicked)) => tonic::Status::internal(panicked.to_string()),
        None => std::future::pending().await,
    };
    calls.abort_all();
    close(&mut client, held).await;
    status
}

async fn close(client: &mut Client, held: Vec<v1::Listener>) {
    let closing = async {
        for listener in held {
            let _ = client.close(v1::CloseRequest { listener: Some(listener) }).await;
        }
    };
    let _ = tokio::time::timeout(CLEANUP_TIMEOUT, closing).await;
}

#[cfg(test)]
mod tests;
