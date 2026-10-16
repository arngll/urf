// SPDX-License-Identifier: ISC

use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU16;
use std::path::PathBuf;

use bytes::Bytes;
use terminal_api::v1;

use super::{Listen, Tls};
use crate::circuit::{self, Received, Terminal};
use crate::config::services::Name;
use crate::transport::{Address, CircuitId, Info, Protocol};
use crate::types::station;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Malformed {
    #[error("{0}: unset")]
    Unset(&'static str),
    #[error("{field}: {why}")]
    Invalid { field: &'static str, why: String },
}

impl Malformed {
    fn new(field: &'static str, why: impl ToString) -> Self {
        Self::Invalid { field, why: why.to_string() }
    }

    pub fn field(&self) -> &'static str {
        match self {
            Self::Unset(field) | Self::Invalid { field, .. } => field,
        }
    }
}

pub fn socket(address: &v1::SocketAddress) -> Result<SocketAddr, Malformed> {
    let bytes = address.ip.as_slice();
    let ip = if let Ok(v4) = <[u8; 4]>::try_from(bytes) {
        IpAddr::from(v4)
    } else if let Ok(v6) = <[u8; 16]>::try_from(bytes) {
        IpAddr::from(v6)
    } else {
        return Err(Malformed::new("ip", format!("{} bytes is not an IP address", bytes.len())));
    };
    let port = u16::try_from(address.port)
        .map_err(|_| Malformed::new("port", format!("{} is not 0 to 65535", address.port)))?;
    Ok(SocketAddr::new(ip, port))
}

pub fn socket_address(address: SocketAddr) -> v1::SocketAddress {
    let ip = match address.ip() {
        IpAddr::V4(ip) => ip.octets().to_vec(),
        IpAddr::V6(ip) => ip.octets().to_vec(),
    };
    v1::SocketAddress { ip, port: u32::from(address.port()) }
}

fn socket_of(
    address: Option<&v1::SocketAddress>,
    field: &'static str,
) -> Result<SocketAddr, Malformed> {
    socket(address.ok_or(Malformed::Unset(field))?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backlog(NonZeroU16);

impl Backlog {
    const MOST: u16 = 1024;

    pub fn get(self) -> usize {
        usize::from(self.0.get())
    }
}

impl Default for Backlog {
    fn default() -> Self {
        Self(NonZeroU16::new(16).expect("16 is not zero"))
    }
}

impl TryFrom<u32> for Backlog {
    type Error = Malformed;

    fn try_from(backlog: u32) -> Result<Self, Malformed> {
        u16::try_from(backlog)
            .ok()
            .filter(|n| *n <= Self::MOST)
            .and_then(NonZeroU16::new)
            .map(Self)
            .ok_or_else(|| Malformed::new("backlog", format!("{backlog} is not 1 to 1024")))
    }
}

impl From<Backlog> for u32 {
    fn from(backlog: Backlog) -> Self {
        u32::from(backlog.0.get())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub listen: Listen,
    pub backlog: Backlog,
}

fn tls_of(tls: &Tls) -> v1::Tls {
    let certificate = match tls {
        Tls::Files { cert, key } => v1::tls::Certificate::Pem(v1::Pem {
            cert: cert.display().to_string(),
            key: key.display().to_string(),
        }),
        Tls::SelfSigned => v1::tls::Certificate::SelfSigned(v1::SelfSigned {}),
    };
    v1::Tls { certificate: Some(certificate) }
}

fn file(path: &str, field: &'static str) -> Result<PathBuf, Malformed> {
    if path.is_empty() { Err(Malformed::new(field, "empty")) } else { Ok(PathBuf::from(path)) }
}

fn tls(tls: &v1::Tls) -> Result<Tls, Malformed> {
    match &tls.certificate {
        Some(v1::tls::Certificate::Pem(pem)) => Ok(Tls::Files {
            cert: file(&pem.cert, "tls.pem.cert")?,
            key: file(&pem.key, "tls.pem.key")?,
        }),
        Some(v1::tls::Certificate::SelfSigned(_)) => Ok(Tls::SelfSigned),
        None => Err(Malformed::Unset("tls.certificate")),
    }
}

pub(super) fn listen_request(listen: &Listen) -> v1::ListenRequest {
    let protocol = match listen {
        Listen::Telnet { address, tls, srp, .. } => {
            v1::listen_request::Protocol::Telnet(v1::TelnetListen {
                address: Some(socket_address(*address)),
                tls: tls.as_ref().map(tls_of),
                srp: *srp,
            })
        }
        Listen::Ssh { address, host_key, .. } => v1::listen_request::Protocol::Ssh(v1::SshListen {
            address: Some(socket_address(*address)),
            host_key: host_key.as_ref().map(|path| path.display().to_string()),
        }),
    };
    v1::ListenRequest {
        protocol: Some(protocol),
        backlog: None,
        service: listen.service().to_string(),
    }
}

impl TryFrom<&v1::ListenRequest> for Request {
    type Error = Malformed;

    fn try_from(request: &v1::ListenRequest) -> Result<Self, Malformed> {
        let service =
            Name::parse(&request.service).map_err(|why| Malformed::new("service", why))?;
        let listen = match &request.protocol {
            Some(v1::listen_request::Protocol::Telnet(telnet)) => Listen::Telnet {
                service,
                address: socket_of(telnet.address.as_ref(), "telnet.address")?,
                tls: telnet.tls.as_ref().map(tls).transpose()?,
                srp: telnet.srp,
            },
            Some(v1::listen_request::Protocol::Ssh(ssh)) => Listen::Ssh {
                service,
                address: socket_of(ssh.address.as_ref(), "ssh.address")?,
                host_key: ssh
                    .host_key
                    .as_deref()
                    .map(|path| file(path, "ssh.host_key"))
                    .transpose()?,
            },
            None => return Err(Malformed::Unset("protocol")),
        };
        let backlog = request.backlog.map(Backlog::try_from).transpose()?.unwrap_or_default();
        Ok(Self { listen, backlog })
    }
}

fn spoken(offered: &v1::Offered) -> Result<(Protocol, bool, bool), Malformed> {
    match &offered.protocol {
        Some(v1::offered::Protocol::Telnet(telnet)) => {
            Ok((Protocol::Telnet, telnet.authenticated, telnet.local_echo))
        }
        Some(v1::offered::Protocol::Ssh(ssh)) => {
            match v1::ssh_caller::Channel::try_from(ssh.channel) {
                Ok(v1::ssh_caller::Channel::Shell) => Ok((Protocol::Ssh, true, false)),
                Ok(v1::ssh_caller::Channel::Sftp) => Ok((Protocol::Sftp, true, false)),
                Ok(v1::ssh_caller::Channel::Unspecified) | Err(_) => {
                    Err(Malformed::new("ssh.channel", format!("{} is not a channel", ssh.channel)))
                }
            }
        }
        None => Err(Malformed::Unset("protocol")),
    }
}

pub(super) fn info(offered: &v1::Offered, service: &Name) -> Result<Info, Malformed> {
    let user = station::Callsign::new(&offered.user).map_err(|why| Malformed::new("user", why))?;
    let (protocol, authenticated, local_echo) = spoken(offered)?;
    Ok(Info {
        remote: Address::Socket(socket_of(offered.remote.as_ref(), "remote")?),
        local: Address::Socket(socket_of(offered.local.as_ref(), "local")?),
        user: Some(station::Id::from(user)),
        authenticated,
        local_echo,
        protocol,
        port: None,
        circuit: CircuitId(offered.number),
        service: Some(service.clone()),
    })
}

fn failed(detail: impl ToString) -> Received {
    let detail = detail.to_string();
    log::warn!("a terminal session failed: {detail}");
    Received::Closed(circuit::Close { reason: circuit::Reason::EngineFailure, detail })
}

fn closed(closed: &v1::Closed) -> Received {
    match v1::closed::Reason::try_from(closed.reason) {
        Ok(v1::closed::Reason::HungUp | v1::closed::Reason::Disconnected) => {
            Received::Closed(circuit::Close::normal())
        }
        Ok(v1::closed::Reason::Broken) => Received::Closed(circuit::Close {
            reason: circuit::Reason::LinkFailure,
            detail: String::new(),
        }),
        Ok(v1::closed::Reason::Unspecified) | Err(_) => {
            failed(format!("sessiond named close reason {}, which is not one", closed.reason))
        }
    }
}

pub(super) fn received(next: Option<Result<v1::SessionEvent, tonic::Status>>) -> Option<Received> {
    use v1::session_event::Event;
    match next {
        Some(Ok(v1::SessionEvent { event: Some(Event::Data(data)) })) => {
            Some(Received::Data(Bytes::from(data)))
        }
        Some(Ok(v1::SessionEvent { event: Some(Event::LocalEcho(echoes)) })) => {
            Some(Received::Terminal(Terminal::LocalEcho(echoes)))
        }
        Some(Ok(v1::SessionEvent { event: Some(Event::Closed(close)) })) => Some(closed(&close)),
        Some(Ok(v1::SessionEvent { event: Some(Event::Attached(_)) })) => {
            Some(failed("sessiond attached the session twice"))
        }
        Some(Ok(v1::SessionEvent { event: None })) => None,
        Some(Err(status)) => Some(failed(status.message())),
        None => Some(failed("the session ended without a close")),
    }
}
