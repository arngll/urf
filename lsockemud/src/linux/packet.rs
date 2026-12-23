// SPDX-License-Identifier: ISC

use std::mem::offset_of;

use rustix::io::Errno;
use urf::codec;
use urf::codec::ax25::{CommandResponse, MAX_DIGIPEATERS};
use urf::types::ax25::Frame;
use urf::types::interface;
use urf::types::station;
use urf::wire::monitor::Direction;
use urf_protocol::ax25::ControlField;

use super::hardware_address;

pub(crate) const AF_PACKET: u16 = libc::AF_PACKET as u16;
pub(crate) const ETH_P_AX25: u16 = libc::ETH_P_AX25 as u16;
pub(crate) const ETH_P_ALL: u16 = libc::ETH_P_ALL as u16;

const DEVICE: usize = 14;
const SOCKADDR: usize = size_of::<libc::sockaddr>();
const LL_ADDRESS: usize = offset_of!(libc::sockaddr_ll, sll_addr);
const LL_ROOM: usize = 8;
const AX25_ADDRESS: u8 = 7;
const PACKET_MREQ: usize = size_of::<libc::packet_mreq>();
const MREQ_ADDRESS: usize = offset_of!(libc::packet_mreq, mr_address);
const MAX_ADDR_LEN: usize = 32;
const KISS_DATA: u8 = 0x00;
const AX25_MAX_HEADER_LEN: usize = 73;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sockaddr {
    pub(crate) device: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SockaddrPkt {
    pub(crate) hardware: u16,
    pub(crate) device: Vec<u8>,
    pub(crate) protocol: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SockaddrLl {
    pub(crate) family: u16,
    pub(crate) protocol: u16,
    pub(crate) ifindex: i32,
    pub(crate) hatype: u16,
    pub(crate) pkttype: u8,
    pub(crate) halen: u8,
    pub(crate) addr: [u8; LL_ROOM],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Membership {
    pub(crate) ifindex: i32,
    pub(crate) kind: u16,
    pub(crate) alen: u16,
}

impl Sockaddr {
    pub(crate) fn read(octets: &[u8]) -> Result<Self, Errno> {
        let octets: [u8; SOCKADDR] = octets.try_into().map_err(|_| Errno::INVAL)?;
        let [_, _, data @ ..] = octets;
        Ok(Self { device: named(&data) })
    }

    pub(crate) fn write(&self) -> Vec<u8> {
        [&AF_PACKET.to_ne_bytes()[..], &device(&self.device)].concat()
    }
}

impl SockaddrPkt {
    pub(crate) fn received_on(device: &interface::Name) -> Self {
        let device = device.as_str().as_bytes().to_vec();
        Self { hardware: libc::ARPHRD_AX25, device, protocol: ETH_P_AX25 }
    }

    pub(crate) fn read(octets: &[u8]) -> Result<Self, Errno> {
        let &[f0, f1, ref data @ ..] = octets.first_chunk::<SOCKADDR>().ok_or(Errno::INVAL)?;
        let mut device = *data;
        device[DEVICE - 1] = 0;
        let protocol = <[u8; 2]>::try_from(&octets[SOCKADDR..]).map_or(0, u16::from_be_bytes);
        Ok(Self { hardware: u16::from_ne_bytes([f0, f1]), device: named(&device), protocol })
    }

    pub(crate) fn write(&self) -> Vec<u8> {
        let hardware = self.hardware.to_ne_bytes();
        [&hardware[..], &device(&self.device), &self.protocol.to_be_bytes()].concat()
    }
}

impl SockaddrLl {
    pub(crate) fn received_on(index: u32, direction: Direction) -> Self {
        let pkttype = match direction {
            Direction::Received => libc::PACKET_HOST,
            Direction::Transmitted => libc::PACKET_OUTGOING,
        };
        Self { pkttype, ..Self::at(ETH_P_AX25, index) }
    }

    pub(crate) fn unbound(protocol: u16) -> Self {
        Self {
            family: AF_PACKET,
            protocol,
            ifindex: 0,
            hatype: 0,
            pkttype: 0,
            halen: 0,
            addr: [0; LL_ROOM],
        }
    }

    pub(crate) fn bound(protocol: u16, index: u32, id: station::Id) -> Self {
        let mut addr = [0; LL_ROOM];
        addr[..usize::from(AX25_ADDRESS)].copy_from_slice(&hardware_address(id));
        Self { halen: AX25_ADDRESS, addr, ..Self::at(protocol, index) }
    }

    pub(crate) fn read(octets: &[u8]) -> Result<Self, Errno> {
        let octets = octets.first_chunk::<{ size_of::<libc::sockaddr_ll>() }>();
        let &[f0, f1, p0, p1, i0, i1, i2, i3, h0, h1, pkttype, halen, ref addr @ ..] =
            octets.ok_or(Errno::INVAL)?;
        Ok(Self {
            family: u16::from_ne_bytes([f0, f1]),
            protocol: u16::from_be_bytes([p0, p1]),
            ifindex: i32::from_ne_bytes([i0, i1, i2, i3]),
            hatype: u16::from_ne_bytes([h0, h1]),
            pkttype,
            halen,
            addr: *addr,
        })
    }

    pub(crate) fn destination(octets: &[u8]) -> Result<Self, Errno> {
        let given = Self::read(octets)?;
        if LL_ADDRESS + usize::from(given.halen) > octets.len() {
            return Err(Errno::INVAL);
        }
        Ok(given)
    }

    pub(crate) fn write(&self) -> Vec<u8> {
        [
            &self.family.to_ne_bytes()[..],
            &self.protocol.to_be_bytes(),
            &self.ifindex.to_ne_bytes(),
            &self.hatype.to_ne_bytes(),
            &[self.pkttype, self.halen],
            &self.addr,
        ]
        .concat()
    }

    pub(crate) fn name(&self) -> Vec<u8> {
        let mut name = self.write();
        name.truncate(LL_ADDRESS + usize::from(self.halen).min(LL_ROOM));
        name
    }

    fn at(protocol: u16, index: u32) -> Self {
        let ifindex = index.cast_signed();
        Self { ifindex, hatype: libc::ARPHRD_AX25, ..Self::unbound(protocol) }
    }
}

impl Membership {
    pub(crate) fn read(value: &[u8]) -> Result<Self, Errno> {
        let &[i0, i1, i2, i3, k0, k1, a0, a1, ..] =
            value.first_chunk::<PACKET_MREQ>().ok_or(Errno::INVAL)?;
        let given = Self {
            ifindex: i32::from_ne_bytes([i0, i1, i2, i3]),
            kind: u16::from_ne_bytes([k0, k1]),
            alen: u16::from_ne_bytes([a0, a1]),
        };
        if value.len().min(MREQ_ADDRESS + MAX_ADDR_LEN) < MREQ_ADDRESS + usize::from(given.alen) {
            return Err(Errno::INVAL);
        }
        Ok(given)
    }

    pub(crate) fn fits_ax25(&self) -> bool {
        let length = u16::from(AX25_ADDRESS);
        let whole =
            matches!(i32::from(self.kind), libc::PACKET_MR_MULTICAST | libc::PACKET_MR_UNICAST);
        if whole { self.alen == length } else { self.alen <= length }
    }
}

pub(crate) fn carried(frame: &[u8]) -> Vec<u8> {
    [&[KISS_DATA][..], frame].concat()
}

pub(crate) fn written(octets: &[u8], mtu: u32) -> Result<Frame, Errno> {
    let (&command, frame) = octets.split_first().ok_or(Errno::INVAL)?;
    if octets.len() > mtu as usize + AX25_MAX_HEADER_LEN {
        return Err(Errno::MSGSIZE);
    }
    if command != KISS_DATA {
        return Err(Errno::OPNOTSUPP);
    }
    ax25_frame(frame)
}

fn ax25_frame(octets: &[u8]) -> Result<Frame, Errno> {
    let frame = codec::ax25::Frame::parse(octets).map_err(|_| Errno::INVAL)?;
    let is_i = matches!(frame.control(), ControlField::I { .. });
    match frame.command_response() {
        CommandResponse::Command => {}
        CommandResponse::Response if !is_i => {}
        CommandResponse::Response | CommandResponse::OldVersion => return Err(Errno::INVAL),
    }
    if frame.digipeaters().len() > MAX_DIGIPEATERS {
        return Err(Errno::INVAL);
    }
    Ok(frame.into())
}

fn named(octets: &[u8]) -> Vec<u8> {
    octets.split(|&octet| octet == 0).next().unwrap_or_default().to_vec()
}

fn device(name: &[u8]) -> [u8; DEVICE] {
    let mut device = [0; DEVICE];
    let length = name.len().min(DEVICE - 1);
    device[..length].copy_from_slice(&name[..length]);
    device
}

#[cfg(test)]
mod tests;
