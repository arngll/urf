// SPDX-License-Identifier: ISC

use urf_protocol::ax25::Pid;

use super::{arp, ip};
use crate::netrom::codec::frame::Frame;
use crate::netrom::codec::nodes::Nodes;
use crate::rose::codec::packet::Packet;
use crate::types;

const NODES: u8 = 0xFF;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layer3 {
    Netrom(Frame),
    Nodes(Nodes),
    Rose(Packet),
    Ip(types::ip::Header),
    Arp(types::arp::Packet),
}

impl Layer3 {
    pub fn read(pid: Pid, info: &[u8]) -> Option<Self> {
        match pid {
            Pid::NetRom if info.first() == Some(&NODES) => Nodes::parse(info).ok().map(Self::Nodes),
            Pid::NetRom => Frame::parse(info).ok().map(Self::Netrom),
            Pid::X25Plp => Packet::parse(info).ok().map(Self::Rose),
            Pid::ArpaInternet => ip::parse(info).ok().map(Self::Ip),
            Pid::ArpaAddress => arp::parse(info).ok().map(Self::Arp),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
