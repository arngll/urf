// SPDX-License-Identifier: ISC

use crate::{Family, Kind};

pub const SOCK_TYPE_MASK: i32 = 0xf;
pub const SOCK_PACKET: i32 = 10;
const ETH_P_AX25: i32 = (libc::ETH_P_AX25 as u16).to_be() as i32;
const ETH_P_ALL: i32 = (libc::ETH_P_ALL as u16).to_be() as i32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Kernel,
    Ours { family: Family, kind: Option<Kind> },
}

pub fn owner(domain: i32, kind: i32, protocol: i32) -> Owner {
    let kind = kind & SOCK_TYPE_MASK;
    match domain {
        libc::AF_AX25 => Owner::Ours { family: Family::Ax25, kind: ax25(kind) },
        libc::AF_NETROM => Owner::Ours { family: Family::Netrom, kind: connection(kind) },
        libc::AF_ROSE => Owner::Ours { family: Family::Rose, kind: connection(kind) },
        libc::AF_PACKET => packet(kind, protocol),
        _ => Owner::Kernel,
    }
}

fn ax25(kind: i32) -> Option<Kind> {
    match kind {
        libc::SOCK_DGRAM => Some(Kind::Dgram),
        libc::SOCK_RAW => Some(Kind::Raw),
        _ => connection(kind),
    }
}

fn connection(kind: i32) -> Option<Kind> {
    match kind {
        libc::SOCK_SEQPACKET => Some(Kind::Seqpacket),
        libc::SOCK_STREAM => Some(Kind::Stream),
        _ => None,
    }
}

fn packet(kind: i32, protocol: i32) -> Owner {
    let kind = match (protocol, kind) {
        (ETH_P_AX25 | ETH_P_ALL, SOCK_PACKET) => Kind::Packet,
        (ETH_P_AX25, libc::SOCK_RAW) => Kind::Raw,
        (ETH_P_AX25, libc::SOCK_DGRAM) => Kind::Dgram,
        _ => return Owner::Kernel,
    };
    Owner::Ours { family: Family::Packet, kind: Some(kind) }
}
