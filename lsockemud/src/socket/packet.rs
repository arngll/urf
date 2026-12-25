// SPDX-License-Identifier: ISC

use rax25_wire::{Call, Kind, Reply};
use rustix::io::Errno;
use urf::codec;
use urf::station;
use urf::types::ax25::Frame;
use urf::types::interface;
use urf::types::port;
use urf::wire::monitor::{Direction, Frame as Monitored, Observed, Watch, Watched};

use super::{Frames, SocketLevel};
use crate::config::Addressing;
use crate::interfaces::{Index, Interface, Interfaces};
use crate::linux::packet::{
    self, AF_PACKET, ETH_P_ALL, ETH_P_AX25, Membership, Sockaddr, SockaddrLl, SockaddrPkt,
};

const SOCK_PACKET: i32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Type {
    Packet,
    Raw,
    Dgram,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Packet {
    kind: Type,
    frames: Frames,
    device: Option<Device>,
    error: Option<Errno>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Device {
    index: Index,
    name: interface::Name,
    port: port::Name,
    id: station::Id,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision {
    Reply(Reply),
    Transmit(Transmit),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Transmit {
    pub(crate) port: port::Name,
    pub(crate) frame: Frame,
    pub(crate) written: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Delivery {
    pub(crate) frame: Vec<u8>,
    pub(crate) address: Vec<u8>,
}

impl From<Type> for Kind {
    fn from(kind: Type) -> Self {
        match kind {
            Type::Packet => Kind::Packet,
            Type::Raw => Kind::Raw,
            Type::Dgram => Kind::Dgram,
        }
    }
}

impl Type {
    fn number(self) -> i32 {
        match self {
            Self::Packet => SOCK_PACKET,
            Self::Raw => libc::SOCK_RAW,
            Self::Dgram => libc::SOCK_DGRAM,
        }
    }
}

impl Device {
    fn of(interface: &Interface) -> Option<Self> {
        match &interface.addressing {
            Addressing::Ax25 { port, id } => Some(Self {
                index: interface.index,
                name: interface.name.clone(),
                port: port.clone(),
                id: *id,
            }),
            Addressing::Netrom { .. } | Addressing::Rose { .. } => None,
        }
    }

    fn named(name: &[u8], interfaces: &Interfaces) -> Option<Self> {
        let interface = str::from_utf8(name).ok().and_then(|name| interfaces.by_name(name));
        interface.and_then(Self::of)
    }

    fn at(index: i32, interfaces: &Interfaces) -> Option<Self> {
        let interface = u32::try_from(index).ok().and_then(|index| interfaces.by_index(index));
        interface.and_then(Self::of)
    }

    fn on(port: &port::Name, interfaces: &Interfaces) -> Option<Self> {
        interfaces.iter().filter_map(Self::of).find(|device| device.port == *port)
    }
}

pub(crate) fn watch_request(interfaces: &Interfaces) -> Option<Watch> {
    let ax25 = interfaces.iter().any(|interface| Device::of(interface).is_some());
    ax25.then(|| Watch {
        watched: Watched::Frames,
        ports: Vec::new(),
        directions: Vec::new(),
        ax25: None,
        arngll: None,
    })
}

impl Packet {
    pub(crate) fn new(kind: Type, frames: Frames) -> Self {
        Self { kind, frames, device: None, error: None }
    }

    pub(crate) fn kind(&self) -> Type {
        self.kind
    }

    pub(crate) fn decide(&mut self, call: Call, interfaces: &Interfaces) -> Decision {
        let answered = match call {
            Call::SendTo { address, payload, .. } => {
                return self.send_to(&address, &payload, interfaces);
            }
            Call::Bind { address } => self.bind(&address, interfaces).map(|()| Vec::new()),
            Call::GetSockName => Ok(self.getsockname()),
            Call::SetSockOpt { level, name, value } => {
                self.setsockopt(level, name, &value, interfaces).map(|()| Vec::new())
            }
            Call::GetSockOpt { level, name, length } => self.getsockopt(level, name, length),
            Call::SetError { errno } => super::set_error(errno, &mut self.error),
            Call::Ioctl { .. } => Err(Errno::NOTTY),
            Call::Filled { .. } => Err(Errno::INVAL),
            Call::Connect { .. }
            | Call::Listen { .. }
            | Call::GetPeerName
            | Call::Shutdown { .. } => Err(Errno::OPNOTSUPP),
        };
        Decision::Reply(Reply::from_result(answered))
    }

    pub(crate) fn delivery(
        &self,
        observed: &Observed,
        interfaces: &Interfaces,
    ) -> Option<Delivery> {
        let device = Device::on(&observed.port, interfaces)?;
        let direction = observed.how.direction();
        if !self.wants(&device, direction) {
            return None;
        }
        let octets = match &observed.frame {
            Monitored::Ax25(seen) => codec::ax25::Frame::from(&seen.frame).encode(),
            Monitored::Undecodable(octets) => octets.clone(),
            Monitored::Arngll(_) => return None,
        };
        let address = match self.kind {
            Type::Packet => SockaddrPkt::received_on(&device.name).write(),
            Type::Raw | Type::Dgram => {
                SockaddrLl::received_on(device.index.get(), direction).write()
            }
        };
        Some(Delivery { frame: packet::carried(&octets), address })
    }

    fn wants(&self, device: &Device, direction: Direction) -> bool {
        let bound_elsewhere = self.device.as_ref().is_some_and(|bound| bound.index != device.index);
        let sent_unasked = direction == Direction::Transmitted && self.frames == Frames::Ax25;
        !bound_elsewhere && !sent_unasked
    }

    fn bind(&mut self, address: &[u8], interfaces: &Interfaces) -> Result<(), Errno> {
        match self.kind {
            Type::Packet => {
                let given = Sockaddr::read(address)?;
                self.device = Some(Device::named(&given.device, interfaces).ok_or(Errno::NODEV)?);
            }
            Type::Raw | Type::Dgram => self.bind_index(address, interfaces)?,
        }
        Ok(())
    }

    fn bind_index(&mut self, address: &[u8], interfaces: &Interfaces) -> Result<(), Errno> {
        let given = SockaddrLl::read(address)?;
        if given.family != AF_PACKET {
            return Err(Errno::INVAL);
        }
        let device = match given.ifindex {
            0 => None,
            index => Some(Device::at(index, interfaces).ok_or(Errno::NODEV)?),
        };
        self.frames = match given.protocol {
            0 => self.frames,
            ETH_P_AX25 => Frames::Ax25,
            ETH_P_ALL => Frames::All,
            _ => return Err(Errno::PROTONOSUPPORT),
        };
        self.device = device;
        Ok(())
    }

    fn getsockname(&self) -> Vec<u8> {
        let protocol = match self.frames {
            Frames::Ax25 => ETH_P_AX25,
            Frames::All => ETH_P_ALL,
        };
        match (self.kind, &self.device) {
            (Type::Packet, None) => Sockaddr { device: Vec::new() }.write(),
            (Type::Packet, Some(device)) => {
                Sockaddr { device: device.name.as_str().as_bytes().to_vec() }.write()
            }
            (Type::Raw | Type::Dgram, None) => SockaddrLl::unbound(protocol).name(),
            (Type::Raw | Type::Dgram, Some(device)) => {
                SockaddrLl::bound(protocol, device.index.get(), device.id).name()
            }
        }
    }

    fn setsockopt(
        &self,
        level: i32,
        name: i32,
        value: &[u8],
        interfaces: &Interfaces,
    ) -> Result<(), Errno> {
        match (self.kind, level, name) {
            (Type::Packet, _, _) => Err(Errno::OPNOTSUPP),
            (_, libc::SOL_PACKET, libc::PACKET_ADD_MEMBERSHIP | libc::PACKET_DROP_MEMBERSHIP) => {
                let membership = Membership::read(value)?;
                Device::at(membership.ifindex, interfaces).ok_or(Errno::NODEV)?;
                if membership.fits_ax25() { Ok(()) } else { Err(Errno::INVAL) }
            }
            _ => Err(Errno::NOPROTOOPT),
        }
    }

    fn getsockopt(&mut self, level: i32, name: i32, length: u32) -> Result<Vec<u8>, Errno> {
        match (level, self.kind) {
            (libc::SOL_SOCKET, _) => {
                let level = SocketLevel {
                    kind: self.kind.number(),
                    domain: libc::AF_PACKET,
                    protocol: 0,
                    listening: false,
                };
                level.option(name, length, &mut self.error)
            }
            (_, Type::Packet) => Err(Errno::OPNOTSUPP),
            (_, Type::Raw | Type::Dgram) => Err(Errno::NOPROTOOPT),
        }
    }

    fn send_to(&self, address: &[u8], payload: &[u8], interfaces: &Interfaces) -> Decision {
        let transmit = self.destination(address, interfaces).and_then(|device| {
            let interface = interfaces.by_index(device.index.get()).ok_or(Errno::NODEV)?;
            let frame = packet::written(payload, interface.mtu)?;
            Ok(Transmit { port: device.port, frame, written: payload.len() as i64 })
        });
        match transmit {
            Ok(transmit) => Decision::Transmit(transmit),
            Err(errno) => Decision::Reply(Reply::failed(errno)),
        }
    }

    fn destination(&self, address: &[u8], interfaces: &Interfaces) -> Result<Device, Errno> {
        if self.kind == Type::Packet {
            let given = SockaddrPkt::read(address)?;
            return Device::named(&given.device, interfaces).ok_or(Errno::NODEV);
        }
        let given = SockaddrLl::destination(address)?;
        let device = Device::at(given.ifindex, interfaces).ok_or(Errno::NXIO)?;
        if self.kind == Type::Dgram && given.protocol != ETH_P_AX25 {
            return Err(Errno::PROTONOSUPPORT);
        }
        Ok(device)
    }
}

#[cfg(test)]
mod tests;
