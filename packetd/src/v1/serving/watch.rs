// SPDX-License-Identifier: ISC

use super::*;

fn observed(service: &Service, f: &crate::monitor::Frame, pids: &[u8]) -> Option<v1::Observed> {
    let pid = f.parsed.as_ref().and_then(protocol::ax25::Frame::pid).map(Pid::to_byte);
    if !pids.is_empty() && !pid.is_some_and(|p| pids.contains(&p)) {
        return None;
    }
    let frame = match (&f.parsed, f.src, f.dst) {
        (Some(parsed), Some(src), Some(dst)) => v1::observed::Frame::Ax25(v1::ax25::Frame {
            destination: Some(wire::ax25(dst)),
            source: Some(wire::ax25(src)),
            via: f
                .via
                .iter()
                .map(|&(hop, repeated)| v1::ax25::Digipeater {
                    address: Some(wire::ax25(hop)),
                    repeated,
                })
                .collect(),
            command: parsed.command_response() == protocol::ax25::frame::CommandResponse::Command,
            control: Some(wire::control(parsed.control())),
            modulus: wire::modulus(f.modulus).into(),
            pid: pid.map(u32::from),
            info: parsed.info().to_vec(),
        }),
        _ => v1::observed::Frame::Undecodable(v1::Undecodable {}),
    };
    Some(v1::Observed {
        port: service.port_name(f.port),
        at: Some(wire::timestamp(f.at_unix_ms)),
        direction: if f.transmitted { v1::Direction::Transmitted } else { v1::Direction::Received }
            .into(),
        raw: f.raw.to_vec(),
        layer3: f.parsed.as_ref().and_then(layer3),
        frame: Some(frame),
    })
}

fn nodes(parsed: &protocol::ax25::Frame, info: &[u8]) -> Option<v1::netrom::Packet> {
    let nodes = protocol::netrom::routing::Nodes::parse(info).ok()?;
    Some(v1::netrom::Packet {
        origin: Some(wire::ax25(*parsed.src_id())),
        destination: Some(wire::ax25(*parsed.dst_id())),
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

fn opcode(opcode: protocol::netrom::header::Opcode) -> v1::netrom::transport::Opcode {
    use protocol::netrom::header::Opcode as O;
    use v1::netrom::transport::Opcode as V;
    match opcode {
        O::ConnectRequest => V::ConnectRequest,
        O::ConnectAck => V::ConnectAck,
        O::DisconnectRequest => V::DisconnectRequest,
        O::DisconnectAck => V::DisconnectAck,
        O::Information => V::Info,
        O::InformationAck => V::InfoAck,
        O::Datagram | O::Reset => V::Unspecified,
    }
}

fn circuit(info: &[u8]) -> Option<v1::netrom::Packet> {
    let frame = protocol::netrom::frame::Frame::parse(info).ok()?;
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

fn netrom(parsed: &protocol::ax25::Frame) -> Option<v1::observed::Layer3> {
    let info = parsed.info();
    let packet = if info.first() == Some(&0xFF) { nodes(parsed, info) } else { circuit(info) }?;
    Some(v1::observed::Layer3::Netrom(packet))
}

fn party(party: &protocol::rose::facility::Party) -> v1::rose::Station {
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
    match protocol::rose::facility::Facilities::parse(facilities) {
        Ok((facilities, _)) => (Some(party(&facilities.calling)), Some(party(&facilities.called))),
        Err(_) => {
            let bare = |a| v1::rose::Station { address: Some(wire::rose(a)), callsign: None };
            (Some(bare(src)), Some(bare(dest)))
        }
    }
}

fn rose(parsed: &protocol::ax25::Frame) -> Option<v1::observed::Layer3> {
    use protocol::rose::packet::PacketBody as B;
    use v1::rose::packet::Type as T;
    let packet = protocol::rose::packet::Packet::parse(parsed.info()).ok()?;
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

fn layer3(parsed: &protocol::ax25::Frame) -> Option<v1::observed::Layer3> {
    match parsed.pid()? {
        Pid::NetRom => netrom(parsed),
        Pid::X25Plp => rose(parsed),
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
        let (watching, lost) = self.switch.monitor().subscribe_counting(crate::monitor::Filter {
            heard: request.heard,
            frames: request.frames,
            ports: Ports::named(ports),
            protocols: std::collections::BTreeSet::new(),
            stations: stations.into_iter().collect(),
        });
        let service = self.clone();
        let stream = async_stream::stream! {
            let mut watching = watching;
            while let Some(e) = watching.recv().await {
                let count = lost.take();
                if count > 0 {
                    yield Ok(v1::MonitorEvent {
                        event: Some(v1::monitor_event::Event::Dropped(v1::Dropped { count })),
                    });
                }
                let event = match e {
                    crate::monitor::Event::Frame(f) => match observed(&service, &f, &pids) {
                        Some(observed) => v1::monitor_event::Event::Observed(Box::new(observed)),
                        None => continue,
                    },
                    crate::monitor::Event::Heard(h) => v1::monitor_event::Event::Heard(v1::Heard {
                        port: service.port_name(h.port),
                        at: Some(wire::timestamp(h.at_unix_ms)),
                        station: Some(v1::heard::Station::Ax25(wire::ax25(h.station))),
                        digipeated: h.digipeated,
                    }),
                };
                yield Ok(v1::MonitorEvent { event: Some(event) });
            }
        };
        Ok(reply(Box::pin(stream) as Events<v1::MonitorEvent>))
    }
}
