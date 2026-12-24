// SPDX-License-Identifier: ISC

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use anyhow::Context;
use socket2::{Domain, Type};
use tokio::net::{TcpListener, UdpSocket};
use urf::port_file::Listeners;

use super::config::{Bind, Socket};

const BACKLOG: i32 = 1024;

pub(crate) struct Sockets {
    pub(crate) udp: Vec<Udp>,
    pub(crate) tcp: Vec<Vec<TcpListener>>,
    pub(crate) listeners: Listeners,
}

pub(crate) struct Udp(Vec<Arc<UdpSocket>>);

impl Sockets {
    pub(crate) fn bind(udp: &[Socket], tcp: &[Socket]) -> anyhow::Result<Self> {
        let mut this = Self { udp: Vec::new(), tcp: Vec::new(), listeners: Listeners::default() };
        for socket in udp {
            let mut bound = Vec::new();
            for one in this.bound(socket, Type::DGRAM)? {
                bound.push(Arc::new(UdpSocket::from_std(one.into())?));
            }
            this.udp.push(Udp(bound));
        }
        for socket in tcp {
            let mut bound = Vec::new();
            for one in this.bound(socket, Type::STREAM)? {
                one.listen(BACKLOG)?;
                bound.push(TcpListener::from_std(one.into())?);
            }
            this.tcp.push(bound);
        }
        Ok(this)
    }

    fn bound(&mut self, socket: &Socket, kind: Type) -> anyhow::Result<Vec<socket2::Socket>> {
        let bound = bind(socket.bind, kind)
            .with_context(|| format!("binding socket \"{}\" to {}", socket.name, socket.bind))?;
        for one in &bound {
            self.listeners.add(socket.name.as_str(), local_address(one)?);
        }
        Ok(bound)
    }
}

impl Udp {
    pub(crate) fn sockets(&self) -> &[Arc<UdpSocket>] {
        &self.0
    }

    pub(crate) async fn send_to(&self, datagram: &[u8], address: SocketAddr) -> io::Result<()> {
        let same_family = |local: SocketAddr| local.is_ipv4() == address.is_ipv4();
        let socket =
            self.0.iter().find(|socket| socket.local_addr().is_ok_and(same_family)).ok_or_else(
                || io::Error::other(format!("the UDP socket cannot reach {address}")),
            )?;
        socket.send_to(datagram, address).await?;
        Ok(())
    }
}

fn bind(bind: Bind, kind: Type) -> io::Result<Vec<socket2::Socket>> {
    let port = match bind {
        Bind::Every { port } => port,
        Bind::One(address) => return Ok(vec![bind_one(address, kind)?]),
    };
    let ipv4 = bind_one((Ipv4Addr::UNSPECIFIED, port).into(), kind)?;
    let port = local_address(&ipv4)?.port();
    let ipv6 = bind_one((Ipv6Addr::UNSPECIFIED, port).into(), kind)?;
    Ok(vec![ipv4, ipv6])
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
