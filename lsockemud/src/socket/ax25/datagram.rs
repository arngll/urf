// SPDX-License-Identifier: ISC

use bytes::Bytes;
use rax25_wire::{Call, Kind, Reply};
use rustix::io::Errno;
use urf::ax25::codec;
use urf::ax25::wire::{ClientPid, Received, Send, SendRaw};
use urf::monitor::{Frame, Hop};
use urf::station;
use urf_protocol::ax25::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};

use super::{
    Binding, ControlBlock, Hold, Peer, Port, Ports, Sending, Set, administered, sending_flags,
    with_pid,
};
use crate::associations::{self, Association};
use crate::config::{self, Erratum, Neighbors};
use crate::interfaces::Interfaces;
use crate::linux::ax25::{
    self, Control, DataLink, FULL, Iamdigi, Info, Ioctl, Pidincl, SOL_AX25, SockaddrOctets,
};
use crate::names::Take;
use crate::pair::{Cookie, Inode};
use crate::routes::Change;
use crate::socket::{self, Administered, Privilege, SocketLevel};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Type {
    Dgram,
    Raw,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Datagram {
    kind: Type,
    pid: u8,
    block: ControlBlock<Option<Peer>>,
    error: Option<Errno>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision {
    Reply(Reply),
    Hold(Hold),
    Send { datagram: Unconnected, written: i64 },
    Uid(station::Id),
    Route(Change),
    Associations(associations::Change),
    Control(Control),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unconnected {
    Packet(Send),
    Raw(SendRaw),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filter {
    Raw { pid: u8 },
    Dgram { peer: Option<station::Id> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Delivery {
    pub(crate) datagram: Bytes,
    pub(crate) address: [u8; FULL],
}

impl From<Type> for Kind {
    fn from(kind: Type) -> Self {
        match kind {
            Type::Dgram => Kind::Dgram,
            Type::Raw => Kind::Raw,
        }
    }
}

impl Datagram {
    pub(crate) fn new(kind: Type, pid: u8) -> Self {
        Self { kind, pid, block: ControlBlock::new(), error: None }
    }

    pub(crate) fn kind(&self) -> Type {
        self.kind
    }

    pub(crate) fn decide(
        &mut self,
        call: Call,
        association: Association,
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Decision {
        let answered = match call {
            Call::Bind { address } => return self.bind(&address, association, interfaces),
            Call::SendTo { flags, address, payload } => {
                return self.send_to(flags, &address, payload, interfaces);
            }
            Call::Connect { address, .. } => self.connect(&address).map(|()| Vec::new()),
            Call::GetSockName => return Decision::Reply(self.block.getsockname()),
            Call::GetPeerName => self.getpeername(),
            Call::SetSockOpt { level, name, value } => {
                self.setsockopt(level, name, &value, interfaces).map(|()| Vec::new())
            }
            Call::GetSockOpt { level, name, length } => self.getsockopt(level, name, length),
            Call::Ioctl { request, argument } => {
                return self.ioctl(request, &argument, privilege, interfaces);
            }
            Call::SetError { errno } => socket::set_error(errno, &mut self.error),
            Call::Listen { .. } | Call::Shutdown { .. } => Err(Errno::OPNOTSUPP),
            Call::Filled { .. } => Err(Errno::INVAL),
        };
        Decision::Reply(Reply::from_result(answered))
    }

    pub(crate) fn bound(&mut self, hold: Hold) -> Reply {
        self.block.bound(hold, None);
        Reply::done(Vec::new())
    }

    pub(crate) fn line(&self, cookie: Cookie, inode: Inode) -> Option<String> {
        let Binding::Bound { address, state: peer } = &self.block.binding else { return None };
        let info = Info::new(&self.block.options.circuit, DataLink::Disconnected);
        Some(self.block.line(cookie, inode, *address, peer.as_ref(), info, None))
    }

    pub(crate) fn written(
        &self,
        payload: Bytes,
        interfaces: &Interfaces,
    ) -> Result<Unconnected, Errno> {
        self.sent(None, payload, interfaces)
    }

    pub(crate) fn filter(&self) -> Filter {
        match self.kind {
            Type::Raw => Filter::Raw { pid: self.pid },
            Type::Dgram => Filter::Dgram { peer: self.peer().map(|peer| peer.destination) },
        }
    }

    pub(crate) fn delivery(
        &self,
        packet: &Received,
        interfaces: &Interfaces,
        neighbors: &Neighbors,
    ) -> Option<Delivery> {
        if self.kind == Type::Dgram && !mine(packet, interfaces) {
            return None;
        }
        let address = ax25::datagram_source(packet.source, packet.command, &packet.via);
        Some(Delivery { datagram: self.received(packet, neighbors), address })
    }

    fn bind(&self, octets: &[u8], association: Association, interfaces: &Interfaces) -> Decision {
        match self.block.hold(octets, association, interfaces) {
            Ok(hold) => Decision::Hold(hold),
            Err(errno) => Decision::Reply(Reply::failed(errno)),
        }
    }

    fn ioctl(
        &self,
        request: u64,
        argument: &[u8],
        privilege: Privilege,
        interfaces: &Interfaces,
    ) -> Decision {
        let answered = match Ioctl::read(request, argument) {
            Ok(Ioctl::Info(form)) => Ok(self.block.info(DataLink::Disconnected, form)),
            Ok(Ioctl::Uid(id)) => return Decision::Uid(id),
            Ok(Ioctl::Admin(name)) => match administered(name, argument, privilege, interfaces) {
                Ok(Administered::Route(change)) => return Decision::Route(change),
                Ok(Administered::Associations(change)) => return Decision::Associations(change),
                Ok(Administered::Control(control)) => return Decision::Control(control),
                Ok(Administered::Done) => Ok(Vec::new()),
                Err(errno) => Err(errno),
            },
            Err(errno) => Err(errno),
        };
        Decision::Reply(Reply::from_result(answered))
    }

    fn received(&self, packet: &Received, neighbors: &Neighbors) -> Bytes {
        match (self.kind, self.block.pidincl) {
            (Type::Raw, Pidincl::Off) => with_pid(packet.pid, &packet.info),
            (Type::Raw, Pidincl::On) => {
                let poll_final = PollFinal::from_bit(packet.poll, packet.command);
                let ui = ControlField::U { kind: UnnumberedKind::Ui, poll_final };
                let control = codec::encode_control(&ui);
                Bytes::from([control.as_bytes(), &[packet.pid], &packet.info].concat())
            }
            (Type::Dgram, pidincl) => {
                let whole = match pidincl {
                    Pidincl::Off => packet.info.clone(),
                    Pidincl::On => with_pid(packet.pid, &packet.info),
                };
                if neighbors.reproduces(Erratum::DropFirstDatagramOctet, packet.source) {
                    whole.slice(whole.len().min(1)..)
                } else {
                    whole
                }
            }
        }
    }

    fn connect(&mut self, octets: &[u8]) -> Result<(), Errno> {
        let given = SockaddrOctets::read(octets)?;
        if let Binding::Bound { state, .. } = &mut self.block.binding {
            *state = None;
        }
        let peer = Peer::called(given, Iamdigi::Off)?;
        let Binding::Bound { state, .. } = &mut self.block.binding else {
            return Err(Errno::INVAL);
        };
        let Ports::One(_) = self.block.ports else { return Err(Errno::HOSTUNREACH) };
        *state = Some(peer);
        Ok(())
    }

    fn send_to(
        &self,
        flags: i32,
        octets: &[u8],
        payload: Vec<u8>,
        interfaces: &Interfaces,
    ) -> Decision {
        let written = payload.len() as i64;
        let sent =
            sending_flags(flags).and_then(|()| self.sent(Some(octets), payload.into(), interfaces));
        match sent {
            Ok(datagram) => Decision::Send { datagram, written },
            Err(errno) => Decision::Reply(Reply::failed(errno)),
        }
    }

    fn sent(
        &self,
        octets: Option<&[u8]>,
        payload: Bytes,
        interfaces: &Interfaces,
    ) -> Result<Unconnected, Errno> {
        let sending = self.block.sending(interfaces)?;
        sending.check_length(payload.len())?;
        let Sending { address, port, state, .. } = sending;
        let peer = match octets {
            Some(octets) => Peer::called(SockaddrOctets::read(octets)?, Iamdigi::Off)?,
            None => state.clone().ok_or(Errno::NOTCONN)?,
        };
        let (pid, info) = match self.block.pidincl {
            Pidincl::Off => (self.pid, payload),
            Pidincl::On => (*payload.first().ok_or(Errno::INVAL)?, payload.slice(1..)),
        };
        Ok(unconnected(port, address, peer, pid, info))
    }

    fn peer(&self) -> Option<&Peer> {
        match &self.block.binding {
            Binding::Bound { state: Some(peer), .. } => Some(peer),
            Binding::Unbound | Binding::Bound { state: None, .. } => None,
        }
    }

    fn setsockopt(
        &mut self,
        level: i32,
        name: i32,
        value: &[u8],
        interfaces: &Interfaces,
    ) -> Result<(), Errno> {
        match self.block.setsockopt(level, name, value, interfaces)? {
            Set::Iamdigi(iamdigi) => self.block.iamdigi = iamdigi,
            Set::Circuit(_) | Set::Socket => {}
        }
        Ok(())
    }

    fn getpeername(&self) -> Result<Vec<u8>, Errno> {
        let peer = self.peer().ok_or(Errno::NOTCONN)?;
        Ok(peer.sockaddr.to_vec())
    }

    fn getsockopt(&mut self, level: i32, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        let kind = match self.kind {
            Type::Dgram => libc::SOCK_DGRAM,
            Type::Raw => libc::SOCK_RAW,
        };
        match level {
            SOL_AX25 => self.block.ax25_option(name, length),
            libc::SOL_SOCKET => {
                let level = SocketLevel {
                    kind,
                    domain: libc::AF_AX25,
                    protocol: i32::from(self.pid),
                    listening: false,
                };
                level.option(name, length, &mut self.error)
            }
            _ => Err(Errno::NOPROTOOPT),
        }
    }
}

impl Filter {
    pub(crate) fn takes(&self, packet: &Received) -> Take {
        match self {
            Self::Raw { pid } if *pid == packet.pid => Take::Copy,
            Self::Dgram { peer: Some(peer) }
                if packet.pid == u8::from(ClientPid::TEXT) && *peer == packet.source =>
            {
                Take::Newest
            }
            Self::Raw { .. } | Self::Dgram { .. } => Take::Nothing,
        }
    }
}

fn unconnected(port: &Port, source: station::Id, peer: Peer, pid: u8, info: Bytes) -> Unconnected {
    let Peer { destination, via, .. } = peer;
    let port = port.name.clone();
    if let Ok(pid) = ClientPid::try_from(pid) {
        Unconnected::Packet(Send { port, source, destination, via, pid, info, mode: None })
    } else {
        let frame = Frame {
            src: source,
            dst: destination,
            via: via.iter().map(|&id| Hop { id, repeated: false }).collect(),
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            },
            pid: Some(Pid::from(pid)),
            info,
        };
        Unconnected::Raw(SendRaw { port, frame, mode: None })
    }
}

fn mine(packet: &Received, interfaces: &Interfaces) -> bool {
    packet.destination == station::Id::QST
        || interfaces.iter().any(|interface| match &interface.addressing {
            config::Addressing::Ax25 { port, id } => {
                *port == packet.port && *id == packet.destination
            }
            config::Addressing::Netrom { id, .. } => *id == packet.destination,
            config::Addressing::Rose { .. } => false,
        })
}

#[cfg(test)]
mod tests;
