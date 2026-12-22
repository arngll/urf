// SPDX-License-Identifier: ISC

use std::fmt::Write;

use urf_protocol::netrom::Opcode;

use crate::codec::layer3::Layer3;
use crate::codec::netrom::frame::Frame;
use crate::codec::netrom::header::{ConnectAckInfo, ConnectRequestInfo, TransportHeader};
use crate::codec::netrom::nodes::Nodes;
use crate::codec::rose::facility::{Facilities, Party};
use crate::codec::rose::packet::{Packet, PacketBody};
use crate::types::rose::Address;
use crate::types::{arp, ip};

pub(super) fn lines(layer3: &Layer3) -> Vec<String> {
    match layer3 {
        Layer3::Netrom(frame) => netrom(frame),
        Layer3::Nodes(heard) => nodes(heard),
        Layer3::Rose(packet) => vec![rose(packet)],
        Layer3::Ip(header) => vec![ip(header)],
        Layer3::Arp(packet) => vec![arp(packet)],
    }
}

fn netrom(frame: &Frame) -> Vec<String> {
    let network = &frame.network;
    let carried = match frame.transport() {
        Ok((header, info)) => circuit(&header, &info),
        Err(_) => format!("{} octets", frame.info().len()),
    };
    vec![
        format!("NET/ROM {}>{} ttl {}", network.origin(), network.destination(), network.ttl()),
        carried,
    ]
}

fn nodes(nodes: &Nodes) -> Vec<String> {
    let mut lines = vec![format!("NODES from {}", nodes.alias)];
    for entry in &nodes.entries {
        let quality = entry.quality.map_or(0, |quality| quality.get());
        lines.push(format!(
            "{} {} via {} quality {quality}",
            entry.destination, entry.alias, entry.best_neighbor
        ));
    }
    lines
}

fn circuit(header: &TransportHeader, info: &[u8]) -> String {
    let mut said = doing(header, info);
    let choke = header.choke() && !header.is_connection_refused();
    for (set, word) in [(choke, " choke"), (header.nak(), " nak"), (header.more_follows(), " more")]
    {
        if set {
            said.push_str(word);
        }
    }
    said
}

fn doing(header: &TransportHeader, info: &[u8]) -> String {
    let (tx, rx) = (header.tx_seq(), header.rx_seq());
    let numbered = format!("{:02X}:{:02X}", header.circuit_index(), header.circuit_id());
    let circuit = format!("circuit {numbered}");
    match header.opcode() {
        Opcode::ConnectRequest => connect_request(&circuit, info),
        Opcode::ConnectAck if header.is_connection_refused() => {
            format!("connect refused {circuit} busy")
        }
        Opcode::ConnectAck => connect_ack(&circuit, tx, rx, info),
        Opcode::Information => format!("info s{tx} r{rx} {circuit} len {}", info.len()),
        Opcode::InformationAck => format!("info ack r{rx} {circuit}"),
        Opcode::Datagram => format!("datagram family {numbered}"),
        opcode @ (Opcode::DisconnectRequest | Opcode::DisconnectAck | Opcode::Reset) => {
            format!("{opcode} {circuit}")
        }
    }
}

fn connect_request(circuit: &str, info: &[u8]) -> String {
    match ConnectRequestInfo::parse(info) {
        Ok(ConnectRequestInfo { window, user, node, .. }) => {
            format!("connect request window {window} {circuit} for {user} at {node}")
        }
        Err(_) => format!("{} {circuit}", Opcode::ConnectRequest),
    }
}

fn connect_ack(circuit: &str, tx: u8, rx: u8, info: &[u8]) -> String {
    match ConnectAckInfo::parse(info) {
        Ok(ConnectAckInfo { window }) => {
            format!("connect ack window {window} {circuit} yours {tx:02X}:{rx:02X}")
        }
        Err(_) => format!("{} {circuit}", Opcode::ConnectAck),
    }
}

fn named(party: &Party) -> String {
    match party.call {
        Some(call) => format!("{} {call}", party.address),
        None => party.address.to_string(),
    }
}

fn parties(src: Address, dest: Address, facilities: &[u8]) -> String {
    match Facilities::parse(facilities) {
        Ok((Facilities { calling, called, .. }, _)) => {
            format!(" from {} to {}", named(&calling), named(&called))
        }
        Err(_) => format!(" from {src} to {dest}"),
    }
}

fn rose(packet: &Packet) -> String {
    let kind: &'static str = (&packet.body).into();
    format!("ROSE lci {} {kind}{}", packet.lci, details(&packet.body))
}

fn details(body: &PacketBody) -> String {
    match body {
        PacketBody::CallRequest { dest, src, facilities } => parties(*src, *dest, facilities),
        PacketBody::ClearRequest { cause, diagnostic, .. } => why(u8::from(*cause), *diagnostic),
        PacketBody::ResetRequest { cause, diagnostic } => why(u8::from(*cause), *diagnostic),
        PacketBody::RestartRequest { cause, diagnostic } => why(u8::from(*cause), *diagnostic),
        PacketBody::Data { data, .. } if !data.is_empty() => format!(" len {}", data.len()),
        PacketBody::Interrupt { data } => format!(" len {}", data.as_bytes().len()),
        _ => String::new(),
    }
}

fn why(cause: u8, diagnostic: u8) -> String {
    format!(" cause {cause} diagnostic {diagnostic}")
}

fn ip(header: &ip::Header) -> String {
    let protocol = match header.protocol {
        1 => "ICMP".to_owned(),
        6 => "TCP".to_owned(),
        17 => "UDP".to_owned(),
        other => format!("protocol {other}"),
    };
    let mut said = format!("IP {}>{} {protocol} len {}", header.src, header.dst, header.length);
    if let Some(ports) = header.ports {
        let _ = write!(said, " port {}>{}", ports.src, ports.dst);
    }
    said
}

fn arp(packet: &arp::Packet) -> String {
    let arp::Packet { operation, sender_hardware, sender, target, .. } = packet;
    format!("ARP {operation} {sender} is {sender_hardware}, asking for {target}")
}
