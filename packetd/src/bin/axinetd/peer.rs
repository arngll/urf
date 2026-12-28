// SPDX-License-Identifier: ISC

use std::convert::Infallible;
use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

pub(crate) const LOOK_UP_EVERY: Duration = Duration::from_secs(5 * 60);

const LONGEST_NAME: usize = 253;
const LONGEST_LABEL: usize = 63;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Address {
    Ip(SocketAddr),
    Name { host: HostName, port: u16 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Host {
    Ip(IpAddr),
    Name(HostName),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostName(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Families {
    V4,
    V6,
    Both,
}

impl Families {
    pub(crate) fn have(self, ip: IpAddr) -> bool {
        match self {
            Self::V4 => ip.is_ipv4(),
            Self::V6 => ip.is_ipv6(),
            Self::Both => true,
        }
    }

    pub(crate) fn missing(self) -> Option<&'static str> {
        match self {
            Self::V4 => Some("IPv6"),
            Self::V6 => Some("IPv4"),
            Self::Both => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Malformed {
    #[error("it has no port")]
    NoPort,
    #[error("the port is not a number from 0 to 65535")]
    Port,
    #[error("it has no host")]
    NoHost,
    #[error("the host is not an IP address or a DNS name")]
    Host,
}

impl FromStr for Address {
    type Err = Malformed;

    fn from_str(text: &str) -> Result<Self, Malformed> {
        if let Ok(ip) = text.parse() {
            return Ok(Self::Ip(ip));
        }
        let (host, port) = text.rsplit_once(':').ok_or(Malformed::NoPort)?;
        let host = host.parse()?;
        let port = port.parse().map_err(|_| Malformed::Port)?;
        Ok(Self::Name { host, port })
    }
}

impl FromStr for Host {
    type Err = Malformed;

    fn from_str(text: &str) -> Result<Self, Malformed> {
        match text.parse() {
            Ok(ip) => Ok(Self::Ip(ip)),
            Err(_) => Ok(Self::Name(text.parse()?)),
        }
    }
}

impl FromStr for HostName {
    type Err = Malformed;

    fn from_str(text: &str) -> Result<Self, Malformed> {
        if text.is_empty() {
            return Err(Malformed::NoHost);
        }
        let is_label = |label: &str| {
            (1..=LONGEST_LABEL).contains(&label.len())
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        let name = text.strip_suffix('.').unwrap_or(text);
        let last = name.rsplit('.').next().unwrap_or(name);
        let is_number = last.bytes().all(|b| b.is_ascii_digit());
        if name.len() > LONGEST_NAME || !name.split('.').all(is_label) || is_number {
            return Err(Malformed::Host);
        }
        Ok(Self(text.to_ascii_lowercase()))
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ip(ip) => ip.fmt(f),
            Self::Name { host, port } => write!(f, "{host}:{port}"),
        }
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ip(ip) => ip.fmt(f),
            Self::Name(name) => name.fmt(f),
        }
    }
}

impl fmt::Display for HostName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[tonic::async_trait]
pub(crate) trait NameLookup: Send + Sync {
    async fn look_up(&self, host: &HostName) -> io::Result<Vec<IpAddr>>;
}

pub(crate) struct SystemResolver;

#[tonic::async_trait]
impl NameLookup for SystemResolver {
    async fn look_up(&self, host: &HostName) -> io::Result<Vec<IpAddr>> {
        let found = tokio::net::lookup_host((host.0.as_str(), 0)).await?;
        Ok(found.map(|addr| addr.ip()).collect())
    }
}

impl Address {
    pub(crate) fn new(host: Host, port: u16) -> Self {
        match host {
            Host::Ip(ip) => Self::Ip(SocketAddr::new(ip, port)),
            Host::Name(host) => Self::Name { host, port },
        }
    }

    pub(crate) async fn resolve(&self, names: &dyn NameLookup) -> io::Result<Vec<SocketAddr>> {
        match self {
            Self::Ip(ip) => Ok(vec![*ip]),
            Self::Name { host, port } => {
                let found = names.look_up(host).await?;
                Ok(found.into_iter().map(|ip| SocketAddr::new(ip, *port)).collect())
            }
        }
    }
}

pub(crate) fn follow(
    channel: &str,
    peer: &Address,
    families: Families,
    names: &Arc<dyn NameLookup>,
    looking_up: &mpsc::Sender<Infallible>,
) -> watch::Receiver<Option<SocketAddr>> {
    if let Address::Ip(ip) = peer {
        return watch::channel(Some(*ip)).1;
    }
    let (known, address) = watch::channel(None);
    tokio::spawn(keep_looking_up(
        channel.to_owned(),
        peer.clone(),
        families,
        Arc::clone(names),
        known,
        looking_up.clone(),
    ));
    address
}

async fn keep_looking_up(
    channel: String,
    peer: Address,
    families: Families,
    names: Arc<dyn NameLookup>,
    known: watch::Sender<Option<SocketAddr>>,
    looking_up: mpsc::Sender<Infallible>,
) {
    let mut first_lookup = Some(looking_up);
    let mut lookups = tokio::time::interval(LOOK_UP_EVERY);
    let mut failing = false;
    loop {
        tokio::select! {
            _ = lookups.tick() => {}
            () = known.closed() => return,
        }
        match first_reachable_from(families, &peer, &*names).await {
            Ok(found) => {
                let changed = known.send_if_modified(|known| known.replace(found) != Some(found));
                if changed || failing {
                    tracing::info!(%channel, %peer, address = %found, "found the peer's address");
                }
                failing = false;
            }
            Err(e) => {
                if !failing {
                    tracing::warn!(%channel, %peer, error = %e, "cannot find the peer's address");
                }
                failing = true;
            }
        }
        drop(first_lookup.take());
    }
}

async fn first_reachable_from(
    families: Families,
    peer: &Address,
    names: &dyn NameLookup,
) -> io::Result<SocketAddr> {
    let found = peer.resolve(names).await?;
    found.into_iter().find(|addr| families.have(addr.ip())).ok_or_else(|| {
        io::Error::other(match families {
            Families::V4 => "the name has no IPv4 address",
            Families::V6 => "the name has no IPv6 address",
            Families::Both => "the name has no address",
        })
    })
}

pub(crate) fn sender_of<T>(
    src: SocketAddr,
    peers: impl Iterator<Item = (T, SocketAddr)> + Clone,
) -> Option<T> {
    if let Some((peer, _)) = peers.clone().find(|(_, addr)| *addr == src) {
        return Some(peer);
    }
    let mut at_its_address = peers.filter(|(_, addr)| addr.ip() == src.ip());
    let (peer, address) = at_its_address.next()?;
    if at_its_address.any(|(_, other)| other != address) { None } else { Some(peer) }
}
