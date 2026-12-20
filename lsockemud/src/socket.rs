// SPDX-License-Identifier: ISC

use bytes::Bytes;
use rax25_wire::{Family, Kind, Owner, Reply};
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Call {
    Bind { address: Bytes },
    Connect { nonblocking: bool, address: Bytes },
    Filled { count: u32 },
    Listen { backlog: i32 },
    GetSockName,
    GetPeerName,
    SetSockOpt { level: i32, name: i32, value: Bytes },
    GetSockOpt { level: i32, name: i32, length: u32 },
    Ioctl { request: u64, argument: Bytes },
    Shutdown { how: i32 },
    SendTo { flags: i32, address: Bytes, payload: Bytes },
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

impl Call {
    pub(crate) fn new(call: rax25_wire::Call<'_>, message: &Bytes) -> Self {
        let bytes = |slice: &[u8]| message.slice_ref(slice);
        match call {
            rax25_wire::Call::Bind { address } => Self::Bind { address: bytes(address) },
            rax25_wire::Call::Connect { nonblocking, address } => {
                Self::Connect { nonblocking, address: bytes(address) }
            }
            rax25_wire::Call::SetSockOpt { level, name, value } => {
                Self::SetSockOpt { level, name, value: bytes(value) }
            }
            rax25_wire::Call::Ioctl { request, argument } => {
                Self::Ioctl { request, argument: bytes(argument) }
            }
            rax25_wire::Call::SendTo { flags, address, payload } => {
                Self::SendTo { flags, address: bytes(address), payload: bytes(payload) }
            }
            fixed => Self::fixed(fixed),
        }
    }

    fn fixed(call: rax25_wire::Call<'_>) -> Self {
        match call {
            rax25_wire::Call::Filled { count } => Self::Filled { count },
            rax25_wire::Call::Listen { backlog } => Self::Listen { backlog },
            rax25_wire::Call::GetSockName => Self::GetSockName,
            rax25_wire::Call::GetPeerName => Self::GetPeerName,
            rax25_wire::Call::GetSockOpt { level, name, length } => {
                Self::GetSockOpt { level, name, length }
            }
            rax25_wire::Call::Shutdown { how } => Self::Shutdown { how },
            rax25_wire::Call::Bind { .. }
            | rax25_wire::Call::Connect { .. }
            | rax25_wire::Call::SetSockOpt { .. }
            | rax25_wire::Call::Ioctl { .. }
            | rax25_wire::Call::SendTo { .. } => unreachable!("Call::new takes {call:?}"),
        }
    }
}

pub(crate) fn answer(call: &Call) -> Reply<'static> {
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

pub(crate) fn failed(errno: Errno) -> Reply<'static> {
    Reply::Failed { errno: errno.raw_os_error() }
}

#[cfg(test)]
mod tests;
