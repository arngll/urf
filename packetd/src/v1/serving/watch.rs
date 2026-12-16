// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use super::*;
use crate::monitor;
use crate::subscribers::Told;
use urf::types::station;
use urf::wire::monitor::{Frame, Heard, How, Observed, Station, Watched};
use urf_protocol::netrom::Opcode;

fn observed(passed: &monitor::Passed, pids: &[u8]) -> Option<v1::Observed> {
    let Observed { port, at, how, frame } = &passed.observed;
    let seen = match frame {
        Frame::Ax25(seen) => Some(&seen.frame),
        Frame::Arngll(_) | Frame::Undecodable(_) => None,
    };
    let pid = seen.and_then(|frame| frame.pid).map(u8::from);
    if !pids.is_empty() && !pid.is_some_and(|p| pids.contains(&p)) {
        return None;
    }
    let direction = match how {
        How::Received(_) => v1::Direction::Received,
        How::Transmitted(_) => v1::Direction::Transmitted,
    };
    let frame = match seen {
        Some(frame) => v1::observed::Frame::Ax25(v1::ax25::Frame::from(frame)),
        None => v1::observed::Frame::Undecodable(v1::Undecodable {}),
    };
    Some(v1::Observed {
        port: port.to_string(),
        at: Some(wire::timestamp(at.as_millisecond())),
        direction: direction.into(),
        raw: passed.raw.to_vec(),
        layer3: seen.and_then(layer3),
        frame: Some(frame),
    })
}

fn heard(heard: &Heard) -> Option<v1::Heard> {
    let Station::Ax25(station) = heard.station else { return None };
    let via = heard.via.iter().map(|hop| v1::ax25::Digipeater {
        address: Some(wire::ax25(hop.id)),
        repeated: hop.repeated,
    });
    Some(v1::Heard {
        port: heard.port.to_string(),
        at: Some(wire::timestamp(heard.at.as_millisecond())),
        station: Some(v1::heard::Station::Ax25(wire::ax25(station))),
        via: via.collect(),
    })
}

fn concerns(event: &monitor::Event, stations: &BTreeSet<station::Id>) -> bool {
    let named = |id| stations.contains(&id);
    stations.is_empty()
        || match event {
            monitor::Event::Frame(passed) => match &passed.observed.frame {
                Frame::Ax25(seen) => named(seen.frame.src) || named(seen.frame.dst),
                Frame::Arngll(_) | Frame::Undecodable(_) => false,
            },
            monitor::Event::Heard(_, heard) => {
                matches!(heard.station, Station::Ax25(id) if named(id))
            }
        }
}

fn nodes(parsed: &urf::types::ax25::Frame, info: &[u8]) -> Option<v1::netrom::Packet> {
    let nodes = urf::codec::netrom::nodes::Nodes::parse(info).ok()?;
    Some(v1::netrom::Packet {
        origin: Some(wire::ax25(parsed.src)),
        destination: Some(wire::ax25(parsed.dst)),
        ttl: 0,
        body: Some(v1::netrom::packet::Body::Nodes(v1::netrom::Nodes {
            sender: Some(v1::netrom::Alias::from(nodes.alias)),
            entries: nodes
                .entries
                .iter()
                .map(|e| v1::netrom::NodesEntry {
                    node: Some(wire::ax25(e.destination)),
                    alias: Some(v1::netrom::Alias::from(e.alias)),
                    neighbour: Some(wire::ax25(e.best_neighbor)),
                    quality: e.quality.map_or(0, |q| u32::from(q.get())),
                })
                .collect(),
        })),
    })
}

fn opcode(opcode: Opcode) -> v1::netrom::transport::Opcode {
    use v1::netrom::transport::Opcode as V;
    match opcode {
        Opcode::ConnectRequest => V::ConnectRequest,
        Opcode::ConnectAck => V::ConnectAck,
        Opcode::DisconnectRequest => V::DisconnectRequest,
        Opcode::DisconnectAck => V::DisconnectAck,
        Opcode::Information => V::Info,
        Opcode::InformationAck => V::InfoAck,
        Opcode::Datagram => V::Datagram,
        Opcode::Reset => V::Reset,
    }
}

fn detail(opcode: Opcode, info: &[u8]) -> Option<v1::netrom::transport::Detail> {
    use urf::codec::netrom::header::{ConnectAckInfo, ConnectRequestInfo};
    use v1::netrom::transport::Detail;
    match opcode {
        Opcode::ConnectRequest => {
            let request = ConnectRequestInfo::parse(info).ok()?;
            Some(Detail::ConnectRequest(v1::netrom::ConnectRequest {
                window: u32::from(request.window),
                user: Some(wire::ax25(request.user)),
                node: Some(wire::ax25(request.node)),
            }))
        }
        Opcode::ConnectAck => {
            let ack = ConnectAckInfo::parse(info).ok()?;
            Some(Detail::ConnectAck(v1::netrom::ConnectAck { window: u32::from(ack.window) }))
        }
        _ => None,
    }
}

fn circuit(info: &[u8]) -> Option<v1::netrom::Packet> {
    let frame = urf::codec::netrom::frame::Frame::parse(info).ok()?;
    let body = match frame.transport() {
        Ok((header, info)) => v1::netrom::packet::Body::Transport(v1::netrom::Transport {
            circuit_index: u32::from(header.circuit_index()),
            circuit_id: u32::from(header.circuit_id()),
            tx_sequence: u32::from(header.tx_seq()),
            rx_sequence: u32::from(header.rx_seq()),
            opcode: opcode(header.opcode()).into(),
            choke: header.choke(),
            nak: header.nak(),
            more: header.more_follows(),
            detail: detail(header.opcode(), &info),
            info: info.to_vec(),
        }),
        Err(_) => v1::netrom::packet::Body::Other(frame.info().to_vec()),
    };
    Some(v1::netrom::Packet {
        origin: Some(wire::ax25(frame.network.origin().id())),
        destination: Some(wire::ax25(frame.network.destination().id())),
        ttl: u32::from(frame.network.ttl()),
        body: Some(body),
    })
}

fn netrom(parsed: &urf::types::ax25::Frame) -> Option<v1::observed::Layer3> {
    let info = &parsed.info;
    let packet = if info.first() == Some(&0xFF) { nodes(parsed, info) } else { circuit(info) }?;
    Some(v1::observed::Layer3::Netrom(packet))
}

fn party(party: &urf::codec::rose::facility::Party) -> v1::rose::Station {
    v1::rose::Station {
        address: Some(wire::rose(party.address)),
        callsign: Some(wire::ax25(party.call)),
    }
}

fn call_request(
    dest: urf::types::rose::Address,
    src: urf::types::rose::Address,
    facilities: &[u8],
) -> (Option<v1::rose::Station>, Option<v1::rose::Station>) {
    if let Ok((facilities, _)) = urf::codec::rose::facility::Facilities::parse(facilities) {
        (Some(party(&facilities.calling)), Some(party(&facilities.called)))
    } else {
        let bare = |a| v1::rose::Station { address: Some(wire::rose(a)), callsign: None };
        (Some(bare(src)), Some(bare(dest)))
    }
}

fn rose(parsed: &urf::types::ax25::Frame) -> Option<v1::observed::Layer3> {
    use urf::codec::rose::packet::PacketBody as B;
    use v1::rose::packet::Type as T;
    let packet = urf::codec::rose::packet::Packet::parse(&parsed.info).ok()?;
    let mut decoded = v1::rose::Packet { lci: u32::from(packet.lci.value()), ..Default::default() };
    let kind = match packet.body {
        B::CallRequest { dest, src, facilities } => {
            (decoded.calling, decoded.called) = call_request(dest, src, &facilities);
            T::CallRequest
        }
        B::CallAccepted => T::CallAccepted,
        B::ClearRequest { cause, diagnostic, .. } => {
            decoded.cleared = Some(v1::rose::Cleared {
                cause: u32::from(u8::from(cause)),
                diagnostic: u32::from(diagnostic),
                local: false,
            });
            T::ClearRequest
        }
        B::ClearConfirmation => T::ClearConfirmation,
        B::ResetRequest { .. } => T::ResetRequest,
        B::ResetConfirmation => T::ResetConfirmation,
        B::RestartRequest { .. } => T::RestartRequest,
        B::RestartConfirmation => T::RestartConfirmation,
        B::Data { data, .. } => {
            decoded.data = data.to_vec();
            T::Data
        }
        B::Rr { .. } => T::Rr,
        B::Rnr { .. } => T::Rnr,
        B::Rej { .. } => T::Unspecified,
        B::Diagnostic { .. } => T::Diagnostic,
    };
    decoded.r#type = kind.into();
    Some(v1::observed::Layer3::Rose(decoded))
}

fn ip(parsed: &urf::types::ax25::Frame) -> Option<v1::observed::Layer3> {
    let header = urf::codec::ip::parse(&parsed.info).ok()?;
    Some(v1::observed::Layer3::Ip(v1::Ip {
        src: u32::from(header.src),
        dst: u32::from(header.dst),
        protocol: u32::from(header.protocol),
        length: u32::from(header.length),
        ports: header
            .ports
            .map(|ports| v1::Ports { src: u32::from(ports.src), dst: u32::from(ports.dst) }),
    }))
}

fn arp(parsed: &urf::types::ax25::Frame) -> Option<v1::observed::Layer3> {
    let packet = urf::codec::arp::parse(&parsed.info).ok()?;
    Some(v1::observed::Layer3::Arp(v1::Arp {
        operation: u32::from(u16::from(packet.operation)),
        sender_hardware: Some(wire::ax25(packet.sender_hardware)),
        sender: u32::from(packet.sender),
        target_hardware: packet.target_hardware.map(wire::ax25),
        target: u32::from(packet.target),
    }))
}

fn layer3(parsed: &urf::types::ax25::Frame) -> Option<v1::observed::Layer3> {
    match parsed.pid? {
        Pid::NetRom => netrom(parsed),
        Pid::X25Plp => rose(parsed),
        Pid::ArpaInternet => ip(parsed),
        Pid::ArpaAddress => arp(parsed),
        _ => None,
    }
}

impl Service {
    pub(super) fn watch(
        &self,
        request: &v1::MonitorRequest,
    ) -> Result<Response<Events<v1::MonitorEvent>>, Status> {
        let ports = request
            .ports
            .iter()
            .enumerate()
            .map(|(at, p)| self.port_named(p, &format!("ports[{at}]")))
            .collect::<Result<Vec<_>, _>>()?;
        let (stations, pids) = match &request.filter {
            Some(v1::monitor_request::Filter::Ax25(ax25)) => (
                wire::stations(&ax25.stations, "ax25.stations")?,
                ax25.pids
                    .iter()
                    .map(|&p| {
                        u8::try_from(p).map_err(|_| wire::malformed("ax25.pids", "not a byte"))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            _ => (Vec::new(), Vec::new()),
        };
        let watched = match (request.heard, request.frames) {
            (true, false) => Watched::Heard,
            (false, true) => Watched::Frames,
            (true, true) => Watched::Both,
            (false, false) => return Ok(reply(Box::pin(tokio_stream::pending()))),
        };
        let mut watching = self.switch.monitor().subscribe(monitor::Filter {
            watched,
            ports: Ports::named(ports),
            ..monitor::Filter::every_frame()
        });
        let stations: BTreeSet<station::Id> = stations.into_iter().collect();
        let stream = async_stream::stream! {
            use v1::monitor_event::Event;
            while let Some(told) = watching.recv().await {
                let event = match told {
                    Told::Lost(count) => Some(Event::Dropped(v1::Dropped { count })),
                    Told::Item(event) if !concerns(&event, &stations) => None,
                    Told::Item(monitor::Event::Frame(passed)) => {
                        observed(&passed, &pids).map(|seen| Event::Observed(Box::new(seen)))
                    }
                    Told::Item(monitor::Event::Heard(_, station)) => heard(&station).map(Event::Heard),
                };
                if event.is_some() {
                    yield Ok(v1::MonitorEvent { event });
                }
            }
        };
        Ok(reply(Box::pin(stream) as Events<v1::MonitorEvent>))
    }
}
