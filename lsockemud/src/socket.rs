// SPDX-License-Identifier: ISC

use rax25_wire::{Family, Kind, Name, Owner, Reply, Request};
use rustix::io::Errno;

mod handle;
mod table;

pub(crate) use handle::Handle;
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

self_cell::self_cell!(
    pub(crate) struct Asked {
        owner: Vec<u8>,
        #[covariant]
        dependent: Request,
    }
);

impl Asked {
    pub(crate) fn read(message: Vec<u8>) -> Result<Self, rax25_wire::Error> {
        Self::try_new(message, |message| Request::read(message))
    }

    pub(crate) fn request(&self) -> &Request<'_> {
        self.borrow_dependent()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Socket {
    pub(crate) family: Family,
    pub(crate) kind: Kind,
    pub(crate) protocol: Option<Protocol>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Protocol {
    Pid(u8),
    Frames(Frames),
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
            Owner::Ours { family: family @ (Family::Netrom | Family::Rose), kind } => {
                sequenced(family, kind, protocol)
            }
            Owner::Ours { family: Family::Packet, kind } => packet(kind, protocol),
        }
    }

    pub(crate) fn named(&self, number: u64) -> Name {
        Name { family: self.family, kind: self.kind, number }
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
    Ok(Socket { family: Family::Ax25, kind, protocol: Some(Protocol::Pid(pid)) })
}

fn sequenced(family: Family, kind: Option<Kind>, protocol: i32) -> Result<Socket, Errno> {
    match (kind, protocol) {
        (Some(kind), 0) => Ok(Socket { family, kind, protocol: None }),
        _ => Err(Errno::SOCKTNOSUPPORT),
    }
}

fn packet(kind: Option<Kind>, protocol: i32) -> Result<Socket, Errno> {
    let kind = kind.ok_or(Errno::SOCKTNOSUPPORT)?;
    let frames = if protocol == ETH_P_ALL { Frames::All } else { Frames::Ax25 };
    Ok(Socket { family: Family::Packet, kind, protocol: Some(Protocol::Frames(frames)) })
}

pub(crate) fn answer(request: &Request<'_>) -> Reply<'static> {
    match request {
        Request::Socket { .. }
        | Request::Bind { .. }
        | Request::Connect { .. }
        | Request::Filled { .. }
        | Request::Listen { .. }
        | Request::GetSockName
        | Request::GetPeerName
        | Request::SetSockOpt { .. }
        | Request::GetSockOpt { .. }
        | Request::Ioctl { .. }
        | Request::Shutdown { .. }
        | Request::SendTo { .. }
        | Request::Open { .. } => failed(Errno::OPNOTSUPP),
    }
}

pub(crate) fn failed(errno: Errno) -> Reply<'static> {
    Reply::Failed { errno: errno.raw_os_error() }
}

#[cfg(test)]
mod tests;
