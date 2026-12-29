// SPDX-License-Identifier: ISC

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use anyhow::Context;
use rustix::io::Errno;
use socket2::{Domain, Type};
use tokio::net::{TcpListener, UdpSocket};
use urf::port_file::Listeners;

use super::config::{Bind, Socket};
use super::peer::Families;

const BACKLOG: i32 = 1024;

pub(crate) struct Sockets {
    pub(crate) udp: Vec<Udp>,
    pub(crate) tcp: Vec<Vec<TcpListener>>,
    pub(crate) listeners: Listeners,
}

pub(crate) struct Udp {
    sockets: Vec<Arc<UdpSocket>>,
    families: Families,
}

#[derive(Debug)]
struct Opened<S> {
    sockets: Vec<S>,
    families: Families,
}

impl Sockets {
    pub(crate) fn bind(udp: &[Socket], tcp: &[Socket]) -> anyhow::Result<Self> {
        let mut this = Self { udp: Vec::new(), tcp: Vec::new(), listeners: Listeners::default() };
        for socket in udp {
            let opened = this.open(socket, Type::DGRAM)?;
            let mut sockets = Vec::new();
            for one in opened.sockets {
                sockets.push(Arc::new(UdpSocket::from_std(one.into())?));
            }
            this.udp.push(Udp { sockets, families: opened.families });
        }
        for socket in tcp {
            let mut bound = Vec::new();
            for one in this.open(socket, Type::STREAM)?.sockets {
                one.listen(BACKLOG)?;
                bound.push(TcpListener::from_std(one.into())?);
            }
            this.tcp.push(bound);
        }
        Ok(this)
    }

    fn open(&mut self, socket: &Socket, kind: Type) -> anyhow::Result<Opened<socket2::Socket>> {
        let opened = match socket.bind {
            Bind::Every { port } => bind_every(&socket.name, port, kind),
            Bind::One(address) => bind_one(address, kind)
                .map(|one| Opened { sockets: vec![one], families: socket.bind.families() }),
        };
        let opened = opened
            .with_context(|| format!("binding socket \"{}\" to {}", socket.name, socket.bind))?;
        for one in &opened.sockets {
            self.listeners.add(format!("socket.{}", socket.name), local_address(one)?);
        }
        Ok(opened)
    }
}

impl Udp {
    pub(crate) fn sockets(&self) -> &[Arc<UdpSocket>] {
        &self.sockets
    }

    pub(crate) fn families(&self) -> Families {
        self.families
    }

    pub(crate) async fn send_to(&self, datagram: &[u8], address: SocketAddr) -> io::Result<()> {
        let same_family = |local: SocketAddr| local.is_ipv4() == address.is_ipv4();
        let socket = self
            .sockets
            .iter()
            .find(|socket| socket.local_addr().is_ok_and(same_family))
            .ok_or_else(|| io::Error::other(format!("the UDP socket cannot reach {address}")))?;
        socket.send_to(datagram, address).await?;
        Ok(())
    }
}

fn bind_every(name: &str, port: u16, kind: Type) -> io::Result<Opened<socket2::Socket>> {
    let ipv4 = bind_one((Ipv4Addr::UNSPECIFIED, port).into(), kind);
    let port = match &ipv4 {
        Ok(ipv4) => local_address(ipv4)?.port(),
        Err(_) => port,
    };
    let ipv6 = bind_one((Ipv6Addr::UNSPECIFIED, port).into(), kind);
    let opened = usable(ipv4, ipv6)?;
    if let Some(family) = opened.families.missing() {
        tracing::warn!(socket = %name, "this machine has no {family}, so the socket is without it");
    }
    Ok(opened)
}

fn usable<S>(ipv4: io::Result<S>, ipv6: io::Result<S>) -> io::Result<Opened<S>> {
    match (ipv4, ipv6) {
        (Ok(ipv4), Ok(ipv6)) => Ok(Opened { sockets: vec![ipv4, ipv6], families: Families::Both }),
        (Ok(ipv4), Err(e)) if is_family_absent(&e) => {
            Ok(Opened { sockets: vec![ipv4], families: Families::V4 })
        }
        (Err(e), Ok(ipv6)) if is_family_absent(&e) => {
            Ok(Opened { sockets: vec![ipv6], families: Families::V6 })
        }
        (Err(ipv4), Err(ipv6)) if is_family_absent(&ipv4) && is_family_absent(&ipv6) => {
            Err(io::Error::other("this machine has neither IPv4 nor IPv6"))
        }
        (Err(ipv4), Err(ipv6)) if is_family_absent(&ipv4) => Err(ipv6),
        (Err(e), _) | (_, Err(e)) => Err(e),
    }
}

fn is_family_absent(e: &io::Error) -> bool {
    matches!(Errno::from_io_error(e), Some(Errno::AFNOSUPPORT | Errno::ADDRNOTAVAIL))
}

fn bind_one(address: SocketAddr, kind: Type) -> io::Result<socket2::Socket> {
    let socket = socket2::Socket::new(Domain::for_address(address), kind, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    if kind == Type::STREAM {
        socket.set_reuse_address(true)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    Ok(socket)
}

fn local_address(socket: &socket2::Socket) -> io::Result<SocketAddr> {
    let address = socket.local_addr()?.as_socket();
    address.ok_or_else(|| io::Error::other("the socket has no Internet address"))
}

#[cfg(test)]
#[path = "sockets/tests.rs"]
mod tests;
