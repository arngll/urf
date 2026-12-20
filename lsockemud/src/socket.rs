// SPDX-License-Identifier: ISC

use std::sync::Arc;

use rax25_wire::{Call, Family, Kind, Owner, Reply};
use rustix::io::Errno;
use rustix::process::Uid;
use tokio::sync::watch;
use urf::types::station;
use urf::wire::ax25::ClientPid;

use crate::config::User;
use crate::interfaces::Interfaces;
use crate::names;
use crate::pair::Charge;

pub(crate) mod ax25;
mod handle;
pub(crate) mod packet;
mod table;

pub(crate) use handle::{Asking, Handle};
pub(crate) use table::Table;

const SOCK_TYPE_MASK: i32 = 0xf;
const SOCK_MAX: i32 = 11;
const SOCK_FLAGS: i32 = libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
const ETH_P_ALL: i32 = (libc::ETH_P_ALL as u16).to_be() as i32;

const PF_AX25: u8 = 3;
const AX25_P_ROSE: u8 = 0x01;
const AX25_P_SEGMENT: u8 = 0x08;
const AX25_P_IP: u8 = 0xcc;
const AX25_P_ARP: u8 = 0xcd;
const AX25_P_NETROM: u8 = 0xcf;
const AX25_P_TEXT: u8 = 0xf0;

#[derive(Clone)]
pub(crate) struct Host {
    pub(crate) interfaces: Arc<Interfaces>,
    pub(crate) users: Arc<[User]>,
    pub(crate) names: names::Handle,
    pub(crate) packetd: watch::Receiver<Option<urf::packet::Handle>>,
    pub(crate) charge: Charge,
}

impl Host {
    pub(crate) fn association(&self, uid: Uid) -> Option<station::Id> {
        self.users.iter().find(|user| user.uid == uid).map(|user| user.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Socket {
    Ax25(Ax25),
    Netrom,
    Rose,
    Packet(packet::Packet),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ax25 {
    Seqpacket(ax25::Seqpacket),
    Dgram { pid: u8 },
    Raw { pid: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Frames {
    Ax25,
    All,
}

impl Socket {
    pub(crate) fn create(domain: i32, kind: i32, protocol: i32) -> Result<Self, Errno> {
        if kind & !SOCK_TYPE_MASK & !SOCK_FLAGS != 0 {
            return Err(Errno::INVAL);
        }
        match rax25_wire::owner(domain, kind, protocol) {
            Owner::Kernel if domain == libc::AF_PACKET => Err(Errno::PROTONOSUPPORT),
            Owner::Kernel => Err(Errno::AFNOSUPPORT),
            Owner::Ours { .. } if kind & SOCK_TYPE_MASK >= SOCK_MAX => Err(Errno::INVAL),
            Owner::Ours { family: Family::Ax25, kind } => ax25(kind, protocol),
            Owner::Ours { family: Family::Netrom, kind } => {
                sequenced(kind, protocol, Socket::Netrom)
            }
            Owner::Ours { family: Family::Rose, kind } => sequenced(kind, protocol, Socket::Rose),
            Owner::Ours { family: Family::Packet, kind } => packet(kind, protocol),
        }
    }

    pub(crate) fn family(&self) -> Family {
        match self {
            Self::Ax25(_) => Family::Ax25,
            Self::Netrom => Family::Netrom,
            Self::Rose => Family::Rose,
            Self::Packet(_) => Family::Packet,
        }
    }

    pub(crate) fn kind(&self) -> Kind {
        match self {
            Self::Ax25(Ax25::Seqpacket(_)) | Self::Netrom | Self::Rose => Kind::Seqpacket,
            Self::Ax25(Ax25::Dgram { .. }) => Kind::Dgram,
            Self::Ax25(Ax25::Raw { .. }) => Kind::Raw,
            Self::Packet(packet) => packet.kind().into(),
        }
    }
}

fn ax25(kind: Option<Kind>, protocol: i32) -> Result<Socket, Errno> {
    let pid = u8::try_from(protocol).map_err(|_| Errno::INVAL)?;
    let kind = kind.ok_or(Errno::SOCKTNOSUPPORT)?;
    let pid = match (kind, pid) {
        (Kind::Seqpacket | Kind::Dgram, 0 | PF_AX25) => AX25_P_TEXT,
        (
            Kind::Seqpacket,
            AX25_P_SEGMENT | AX25_P_ARP | AX25_P_IP | AX25_P_NETROM | AX25_P_ROSE,
        ) => return Err(Errno::SOCKTNOSUPPORT),
        _ => pid,
    };
    ax25_of(kind, pid).map(Socket::Ax25)
}

fn ax25_of(kind: Kind, pid: u8) -> Result<Ax25, Errno> {
    match kind {
        Kind::Seqpacket => {
            let pid = ClientPid::try_from(pid).map_err(|_| Errno::SOCKTNOSUPPORT)?;
            Ok(Ax25::Seqpacket(ax25::Seqpacket::new(pid)))
        }
        Kind::Dgram => Ok(Ax25::Dgram { pid }),
        Kind::Raw => Ok(Ax25::Raw { pid }),
        Kind::Packet => Err(Errno::SOCKTNOSUPPORT),
    }
}

fn sequenced(kind: Option<Kind>, protocol: i32, socket: Socket) -> Result<Socket, Errno> {
    match (kind, protocol) {
        (Some(_), 0) => Ok(socket),
        _ => Err(Errno::SOCKTNOSUPPORT),
    }
}

fn packet(kind: Option<Kind>, protocol: i32) -> Result<Socket, Errno> {
    let kind = match kind.ok_or(Errno::SOCKTNOSUPPORT)? {
        Kind::Packet => packet::Type::Packet,
        Kind::Raw => packet::Type::Raw,
        Kind::Dgram => packet::Type::Dgram,
        Kind::Seqpacket => return Err(Errno::SOCKTNOSUPPORT),
    };
    let frames = if protocol == ETH_P_ALL { Frames::All } else { Frames::Ax25 };
    Ok(Socket::Packet(packet::Packet::new(kind, frames)))
}

pub(crate) fn answer(call: &Call) -> Reply {
    match call {
        Call::Bind { .. }
        | Call::Connect { .. }
        | Call::Filled { .. }
        | Call::Listen { .. }
        | Call::GetSockName
        | Call::GetPeerName
        | Call::SetSockOpt { .. }
        | Call::GetSockOpt { .. }
        | Call::Ioctl { .. }
        | Call::Shutdown { .. }
        | Call::SendTo { .. } => failed(Errno::OPNOTSUPP),
    }
}

pub(crate) fn failed(errno: Errno) -> Reply {
    Reply::Failed { errno: errno.raw_os_error() }
}

pub(crate) fn replied(result: Result<Vec<u8>, Errno>) -> Reply {
    match result {
        Ok(data) => Reply::Done { result: 0, data },
        Err(errno) => failed(errno),
    }
}

#[cfg(test)]
mod tests;
