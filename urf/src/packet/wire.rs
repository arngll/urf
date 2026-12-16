// SPDX-License-Identifier: ISC

use bytes::Bytes;
use packet_api::v0 as v1;
use urf_protocol::ax25::{
    ControlField, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use super::{Decoded, Direction, Heard, Layer3, MonitorEvent, Observed, layer3};
use crate::types::ax25::{Frame, Hop};
use crate::types::netrom::routing;
use crate::types::{arngll, arp, ip, netrom, port, rose, station, time};
use std::net::Ipv4Addr;
use urf_protocol::netrom::Opcode;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {why}")]
pub struct Malformed {
    field: &'static str,
    why: String,
}

impl Malformed {
    fn new(field: &'static str, why: impl ToString) -> Self {
        Self { field, why: why.to_string() }
    }

    pub(super) fn of(field: &'static str, why: impl ToString) -> Self {
        Self::new(field, why)
    }

    pub(super) fn absent(field: &'static str) -> Self {
        Self::new(field, "is absent")
    }

    pub fn field(&self) -> &'static str {
        self.field
    }
}

impl TryFrom<&v1::ax25::Address> for station::Id {
    type Error = Malformed;

    fn try_from(address: &v1::ax25::Address) -> Result<Self, Malformed> {
        let call = station::Callsign::new(&address.callsign)
            .map_err(|why| Malformed::new("callsign", why))?;
        let ssid = u8::try_from(address.ssid)
            .ok()
            .and_then(station::Ssid::from_repr)
            .ok_or_else(|| Malformed::new("ssid", format!("{} is not 0 to 15", address.ssid)))?;
        Ok(Self::new(call, ssid))
    }
}

impl From<station::Id> for v1::ax25::Address {
    fn from(id: station::Id) -> Self {
        Self { callsign: id.callsign().to_string(), ssid: u32::from(u8::from(id.ssid())) }
    }
}

impl TryFrom<&v1::netrom::Alias> for netrom::Alias {
    type Error = Malformed;

    fn try_from(alias: &v1::netrom::Alias) -> Result<Self, Malformed> {
        Self::new(alias.alias.trim_end_matches(' '))
            .ok_or_else(|| Malformed::new("alias", format!("{:?} is not an alias", alias.alias)))
    }
}

impl From<netrom::Alias> for v1::netrom::Alias {
    fn from(alias: netrom::Alias) -> Self {
        Self { alias: alias.as_str().to_owned() }
    }
}

const DNIC_DIGITS: usize = 4;

impl TryFrom<&v1::rose::Address> for rose::Address {
    type Error = Malformed;

    fn try_from(address: &v1::rose::Address) -> Result<Self, Malformed> {
        Ok(Self::from_parts(digits("dnic", &address.dnic)?, digits("number", &address.number)?))
    }
}

fn digits<const N: usize>(field: &'static str, text: &str) -> Result<[rose::Digit; N], Malformed> {
    let refused = || Malformed::new(field, format!("{text:?} is not {N} digits"));
    let digits: Vec<rose::Digit> =
        text.bytes().map(rose::Digit::of_ascii).collect::<Option<_>>().ok_or_else(refused)?;
    digits.try_into().map_err(|_| refused())
}

impl From<rose::Address> for v1::rose::Address {
    fn from(address: rose::Address) -> Self {
        let digits = address.digits();
        let (dnic, number) = digits.split_at(DNIC_DIGITS);
        Self { dnic: dnic.to_owned(), number: number.to_owned() }
    }
}

impl TryFrom<&v1::arngll::Address> for arngll::Address {
    type Error = Malformed;

    fn try_from(address: &v1::arngll::Address) -> Result<Self, Malformed> {
        Self::parse(&address.address).map_err(|why| Malformed::new("address", why))
    }
}

impl From<arngll::Address> for v1::arngll::Address {
    fn from(address: arngll::Address) -> Self {
        Self { address: address.to_string() }
    }
}

fn station(
    address: Option<&v1::ax25::Address>,
    field: &'static str,
) -> Result<station::Id, Malformed> {
    station::Id::try_from(address.ok_or_else(|| Malformed::absent(field))?)
}

fn modulus(frame: &v1::ax25::Frame) -> Result<Modulus, Malformed> {
    match frame.modulus() {
        v1::ax25::Modulus::Modulus8 => Ok(Modulus::Mod8),
        v1::ax25::Modulus::Modulus128 => Ok(Modulus::Mod128),
        v1::ax25::Modulus::Unspecified => Err(Malformed::absent("modulus")),
    }
}

fn seq(n: u32, modulus: Modulus, field: &'static str) -> Result<Seq, Malformed> {
    u8::try_from(n).ok().and_then(|n| Seq::new(n, modulus)).ok_or_else(|| {
        Malformed::new(field, format!("{n} is not under modulus {}", modulus.value()))
    })
}

fn supervisory(kind: v1::ax25::supervisory::Kind) -> Result<SupervisoryKind, Malformed> {
    use v1::ax25::supervisory::Kind;
    Ok(match kind {
        Kind::Rr => SupervisoryKind::Rr,
        Kind::Rnr => SupervisoryKind::Rnr,
        Kind::Rej => SupervisoryKind::Rej,
        Kind::Srej => SupervisoryKind::Srej,
        Kind::Unspecified => return Err(Malformed::absent("control.s.kind")),
    })
}

fn wire_supervisory(kind: SupervisoryKind) -> v1::ax25::supervisory::Kind {
    use v1::ax25::supervisory::Kind;
    match kind {
        SupervisoryKind::Rr => Kind::Rr,
        SupervisoryKind::Rnr => Kind::Rnr,
        SupervisoryKind::Rej => Kind::Rej,
        SupervisoryKind::Srej => Kind::Srej,
    }
}

fn unnumbered(kind: v1::ax25::unnumbered::Kind) -> Result<UnnumberedKind, Malformed> {
    use v1::ax25::unnumbered::Kind;
    Ok(match kind {
        Kind::Sabm => UnnumberedKind::Sabm,
        Kind::Sabme => UnnumberedKind::Sabme,
        Kind::Disc => UnnumberedKind::Disc,
        Kind::Dm => UnnumberedKind::Dm,
        Kind::Ua => UnnumberedKind::Ua,
        Kind::Frmr => UnnumberedKind::Frmr,
        Kind::Ui => UnnumberedKind::Ui,
        Kind::Xid => UnnumberedKind::Xid,
        Kind::Test => UnnumberedKind::Test,
        Kind::Unspecified => return Err(Malformed::absent("control.u.kind")),
    })
}

fn wire_unnumbered(kind: UnnumberedKind) -> v1::ax25::unnumbered::Kind {
    use v1::ax25::unnumbered::Kind;
    match kind {
        UnnumberedKind::Sabm => Kind::Sabm,
        UnnumberedKind::Sabme => Kind::Sabme,
        UnnumberedKind::Disc => Kind::Disc,
        UnnumberedKind::Dm => Kind::Dm,
        UnnumberedKind::Ua => Kind::Ua,
        UnnumberedKind::Frmr => Kind::Frmr,
        UnnumberedKind::Ui => Kind::Ui,
        UnnumberedKind::Xid => Kind::Xid,
        UnnumberedKind::Test => Kind::Test,
    }
}

fn control(frame: &v1::ax25::Frame) -> Result<ControlField, Malformed> {
    use v1::ax25::control::Kind;
    let control = frame
        .control
        .as_ref()
        .and_then(|c| c.kind.as_ref())
        .ok_or_else(|| Malformed::absent("control"))?;
    Ok(match control {
        Kind::I(i) => {
            let modulus = modulus(frame)?;
            ControlField::I {
                ns: seq(i.ns, modulus, "control.i.ns")?,
                nr: seq(i.nr, modulus, "control.i.nr")?,
                poll: Poll::from_bit(i.poll),
            }
        }
        Kind::S(s) => ControlField::S {
            kind: supervisory(s.kind())?,
            nr: seq(s.nr, modulus(frame)?, "control.s.nr")?,
            poll_final: PollFinal::from_bit(s.poll_final, frame.command),
        },
        Kind::U(u) => ControlField::U {
            kind: unnumbered(u.kind())?,
            poll_final: PollFinal::from_bit(u.poll_final, frame.command),
        },
    })
}

fn command(control: ControlField) -> bool {
    match control {
        ControlField::I { .. } => true,
        ControlField::S { poll_final, .. } | ControlField::U { poll_final, .. } => {
            matches!(poll_final, PollFinal::Poll(_))
        }
    }
}

fn wire_modulus(control: ControlField) -> v1::ax25::Modulus {
    let modulus = match control {
        ControlField::I { ns, .. } => ns.modulus(),
        ControlField::S { nr, .. } => nr.modulus(),
        ControlField::U { .. } => return v1::ax25::Modulus::Unspecified,
    };
    match modulus {
        Modulus::Mod8 => v1::ax25::Modulus::Modulus8,
        Modulus::Mod128 => v1::ax25::Modulus::Modulus128,
    }
}

fn wire_control(control: ControlField) -> v1::ax25::Control {
    use v1::ax25::control::Kind;
    let kind = match control {
        ControlField::I { ns, nr, poll } => Kind::I(v1::ax25::Information {
            ns: u32::from(ns.value()),
            nr: u32::from(nr.value()),
            poll: poll.is_set(),
        }),
        ControlField::S { kind, nr, poll_final } => Kind::S(v1::ax25::Supervisory {
            kind: wire_supervisory(kind).into(),
            nr: u32::from(nr.value()),
            poll_final: poll_final.is_set(),
        }),
        ControlField::U { kind, poll_final } => Kind::U(v1::ax25::Unnumbered {
            kind: wire_unnumbered(kind).into(),
            poll_final: poll_final.is_set(),
        }),
    };
    v1::ax25::Control { kind: Some(kind) }
}

impl TryFrom<&v1::ax25::Frame> for Frame {
    type Error = Malformed;

    fn try_from(frame: &v1::ax25::Frame) -> Result<Self, Malformed> {
        let pid = frame.pid.map(|pid| octet("pid", pid)).transpose()?.map(Pid::from);
        Ok(Self {
            src: station(frame.source.as_ref(), "source")?,
            dst: station(frame.destination.as_ref(), "destination")?,
            via: hops(&frame.via)?,
            control: control(frame)?,
            pid,
            info: Bytes::copy_from_slice(&frame.info),
        })
    }
}

impl From<&Frame> for v1::ax25::Frame {
    fn from(frame: &Frame) -> Self {
        Self {
            destination: Some(frame.dst.into()),
            source: Some(frame.src.into()),
            via: frame
                .via
                .iter()
                .map(|hop| v1::ax25::Digipeater {
                    address: Some(hop.id.into()),
                    repeated: hop.repeated,
                })
                .collect(),
            command: command(frame.control),
            control: Some(wire_control(frame.control)),
            modulus: wire_modulus(frame.control).into(),
            pid: frame.pid.map(|pid| u32::from(u8::from(pid))),
            info: frame.info.to_vec(),
        }
    }
}

fn octet(field: &'static str, n: u32) -> Result<u8, Malformed> {
    u8::try_from(n).map_err(|_| Malformed::new(field, format!("{n} is not 0 to 255")))
}

fn word(field: &'static str, n: u32) -> Result<u16, Malformed> {
    u16::try_from(n).map_err(|_| Malformed::new(field, format!("{n} is not 0 to 65535")))
}

fn port_name(name: &str) -> Result<port::Name, Malformed> {
    port::Name::parse(name).map_err(|why| Malformed::new("port", why))
}

fn moment(at: Option<&prost_types::Timestamp>) -> Result<jiff::Timestamp, Malformed> {
    time::timestamp(at.ok_or_else(|| Malformed::absent("at"))?)
        .map_err(|why| Malformed::new("at", why))
}

fn direction(direction: v1::Direction) -> Result<Direction, Malformed> {
    match direction {
        v1::Direction::Received => Ok(Direction::Rx),
        v1::Direction::Transmitted => Ok(Direction::Tx),
        v1::Direction::Unspecified => Err(Malformed::absent("direction")),
    }
}

fn hops(via: &[v1::ax25::Digipeater]) -> Result<Vec<Hop>, Malformed> {
    via.iter()
        .map(|hop| Ok(Hop { id: station(hop.address.as_ref(), "via")?, repeated: hop.repeated }))
        .collect()
}

impl TryFrom<&v1::Observed> for Observed {
    type Error = Malformed;

    fn try_from(seen: &v1::Observed) -> Result<Self, Malformed> {
        let decoded = match &seen.frame {
            Some(v1::observed::Frame::Ax25(frame)) => Some(Decoded {
                frame: Frame::try_from(frame)?,
                layer3: seen.layer3.as_ref().map(Layer3::try_from).transpose()?,
            }),
            Some(v1::observed::Frame::Arngll(_) | v1::observed::Frame::Undecodable(_)) | None => {
                None
            }
        };
        Ok(Self {
            port: port_name(&seen.port)?,
            at: moment(seen.at.as_ref())?,
            direction: direction(seen.direction())?,
            decoded,
        })
    }
}

impl TryFrom<&v1::observed::Layer3> for Layer3 {
    type Error = Malformed;

    fn try_from(layer3: &v1::observed::Layer3) -> Result<Self, Malformed> {
        Ok(match layer3 {
            v1::observed::Layer3::Netrom(packet) => Self::Netrom(packet.try_into()?),
            v1::observed::Layer3::Rose(packet) => Self::Rose(packet.try_into()?),
            v1::observed::Layer3::Ip(header) => Self::Ip(header.try_into()?),
            v1::observed::Layer3::Arp(packet) => Self::Arp(packet.try_into()?),
        })
    }
}

impl TryFrom<&v1::Ports> for ip::Ports {
    type Error = Malformed;

    fn try_from(ports: &v1::Ports) -> Result<Self, Malformed> {
        Ok(Self { src: word("ports", ports.src)?, dst: word("ports", ports.dst)? })
    }
}

impl TryFrom<&v1::Ip> for ip::Header {
    type Error = Malformed;

    fn try_from(header: &v1::Ip) -> Result<Self, Malformed> {
        Ok(Self {
            src: Ipv4Addr::from(header.src),
            dst: Ipv4Addr::from(header.dst),
            protocol: octet("protocol", header.protocol)?,
            length: word("length", header.length)?,
            ports: header.ports.as_ref().map(ip::Ports::try_from).transpose()?,
        })
    }
}

impl TryFrom<&v1::Arp> for arp::Packet {
    type Error = Malformed;

    fn try_from(packet: &v1::Arp) -> Result<Self, Malformed> {
        Ok(Self {
            operation: arp::Operation::from(word("operation", packet.operation)?),
            sender_hardware: station(packet.sender_hardware.as_ref(), "sender_hardware")?,
            sender: Ipv4Addr::from(packet.sender),
            target_hardware: packet
                .target_hardware
                .as_ref()
                .map(station::Id::try_from)
                .transpose()?,
            target: Ipv4Addr::from(packet.target),
        })
    }
}

fn opcode(opcode: v1::netrom::transport::Opcode) -> Result<Opcode, Malformed> {
    use v1::netrom::transport::Opcode as V;
    Ok(match opcode {
        V::ConnectRequest => Opcode::ConnectRequest,
        V::ConnectAck => Opcode::ConnectAck,
        V::DisconnectRequest => Opcode::DisconnectRequest,
        V::DisconnectAck => Opcode::DisconnectAck,
        V::Info => Opcode::Information,
        V::InfoAck => Opcode::InformationAck,
        V::Datagram => Opcode::Datagram,
        V::Reset => Opcode::Reset,
        V::Unspecified => return Err(Malformed::absent("opcode")),
    })
}

fn detail(detail: &v1::netrom::transport::Detail) -> Result<layer3::netrom::Detail, Malformed> {
    use v1::netrom::transport::Detail as V;
    Ok(match detail {
        V::ConnectRequest(request) => layer3::netrom::Detail::ConnectRequest {
            window: octet("window", request.window)?,
            user: station(request.user.as_ref(), "user")?,
            node: station(request.node.as_ref(), "node")?,
        },
        V::ConnectAck(ack) => {
            layer3::netrom::Detail::ConnectAck { window: octet("window", ack.window)? }
        }
    })
}

impl TryFrom<&v1::netrom::Transport> for layer3::netrom::Transport {
    type Error = Malformed;

    fn try_from(transport: &v1::netrom::Transport) -> Result<Self, Malformed> {
        Ok(Self {
            index: octet("circuit_index", transport.circuit_index)?,
            id: octet("circuit_id", transport.circuit_id)?,
            tx: octet("tx_sequence", transport.tx_sequence)?,
            rx: octet("rx_sequence", transport.rx_sequence)?,
            opcode: opcode(transport.opcode())?,
            choke: transport.choke,
            nak: transport.nak,
            more: transport.more,
            detail: transport.detail.as_ref().map(detail).transpose()?,
            info: Bytes::copy_from_slice(&transport.info),
        })
    }
}

impl TryFrom<&v1::netrom::NodesEntry> for layer3::netrom::Entry {
    type Error = Malformed;

    fn try_from(entry: &v1::netrom::NodesEntry) -> Result<Self, Malformed> {
        Ok(Self {
            node: station(entry.node.as_ref(), "node")?,
            alias: entry.alias.as_ref().ok_or_else(|| Malformed::absent("alias"))?.try_into()?,
            neighbor: station(entry.neighbour.as_ref(), "neighbour")?,
            quality: routing::Quality::new(octet("quality", entry.quality)?),
        })
    }
}

impl TryFrom<&v1::netrom::Nodes> for layer3::netrom::Nodes {
    type Error = Malformed;

    fn try_from(nodes: &v1::netrom::Nodes) -> Result<Self, Malformed> {
        Ok(Self {
            sender: nodes.sender.as_ref().ok_or_else(|| Malformed::absent("sender"))?.try_into()?,
            entries: nodes.entries.iter().map(TryInto::try_into).collect::<Result<_, _>>()?,
        })
    }
}

impl TryFrom<&v1::netrom::Packet> for layer3::netrom::Packet {
    type Error = Malformed;

    fn try_from(packet: &v1::netrom::Packet) -> Result<Self, Malformed> {
        use v1::netrom::packet::Body;
        let body = match packet.body.as_ref().ok_or_else(|| Malformed::absent("body"))? {
            Body::Transport(transport) => layer3::netrom::Body::Transport(transport.try_into()?),
            Body::Nodes(nodes) => layer3::netrom::Body::Nodes(nodes.try_into()?),
            Body::Other(bytes) => layer3::netrom::Body::Other(Bytes::copy_from_slice(bytes)),
        };
        Ok(Self {
            origin: station(packet.origin.as_ref(), "origin")?,
            destination: station(packet.destination.as_ref(), "destination")?,
            ttl: octet("ttl", packet.ttl)?,
            body,
        })
    }
}

fn rose_kind(kind: v1::rose::packet::Type) -> Result<layer3::rose::Kind, Malformed> {
    use layer3::rose::Kind;
    use v1::rose::packet::Type as T;
    Ok(match kind {
        T::CallRequest => Kind::CallRequest,
        T::CallAccepted => Kind::CallAccepted,
        T::ClearRequest => Kind::ClearRequest,
        T::ClearConfirmation => Kind::ClearConfirmation,
        T::Data => Kind::Data,
        T::Rr => Kind::Rr,
        T::Rnr => Kind::Rnr,
        T::ResetRequest => Kind::ResetRequest,
        T::ResetConfirmation => Kind::ResetConfirmation,
        T::RestartRequest => Kind::RestartRequest,
        T::RestartConfirmation => Kind::RestartConfirmation,
        T::Diagnostic => Kind::Diagnostic,
        T::Unspecified => return Err(Malformed::absent("type")),
    })
}

impl TryFrom<&v1::rose::Station> for layer3::rose::Station {
    type Error = Malformed;

    fn try_from(party: &v1::rose::Station) -> Result<Self, Malformed> {
        Ok(Self {
            address: party
                .address
                .as_ref()
                .ok_or_else(|| Malformed::absent("address"))?
                .try_into()?,
            callsign: party.callsign.as_ref().map(station::Id::try_from).transpose()?,
        })
    }
}

impl TryFrom<&v1::rose::Packet> for layer3::rose::Packet {
    type Error = Malformed;

    fn try_from(packet: &v1::rose::Packet) -> Result<Self, Malformed> {
        let cleared = packet
            .cleared
            .as_ref()
            .map(|cleared| {
                Ok(layer3::rose::Cleared {
                    cause: octet("cause", cleared.cause)?,
                    diagnostic: octet("diagnostic", cleared.diagnostic)?,
                })
            })
            .transpose()?;
        Ok(Self {
            lci: word("lci", packet.lci)?,
            kind: rose_kind(packet.r#type())?,
            calling: packet.calling.as_ref().map(TryInto::try_into).transpose()?,
            called: packet.called.as_ref().map(TryInto::try_into).transpose()?,
            cleared,
            data: Bytes::copy_from_slice(&packet.data),
        })
    }
}

impl TryFrom<&v1::Heard> for Heard {
    type Error = Malformed;

    fn try_from(heard: &v1::Heard) -> Result<Self, Malformed> {
        let station = match heard.station.as_ref().ok_or_else(|| Malformed::absent("station"))? {
            v1::heard::Station::Ax25(address) => station::Id::try_from(address)?,
            v1::heard::Station::Arngll(_) => {
                return Err(Malformed::new("station", "not an AX.25 station"));
            }
        };
        Ok(Self {
            port: port_name(&heard.port)?,
            at: moment(heard.at.as_ref())?,
            station,
            via: hops(&heard.via)?,
        })
    }
}

impl TryFrom<&v1::MonitorEvent> for MonitorEvent {
    type Error = Malformed;

    fn try_from(event: &v1::MonitorEvent) -> Result<Self, Malformed> {
        use v1::monitor_event::Event;
        Ok(match event.event.as_ref().ok_or_else(|| Malformed::absent("event"))? {
            Event::Observed(seen) => Self::Observed(seen.as_ref().try_into()?),
            Event::Heard(heard) => Self::Heard(heard.try_into()?),
            Event::Dropped(dropped) => Self::Dropped(dropped.count),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientPid(u8);

impl TryFrom<u32> for ClientPid {
    type Error = Malformed;

    fn try_from(pid: u32) -> Result<Self, Malformed> {
        let byte = octet("pid", pid)?;
        match Pid::from(byte).owner() {
            Some(owner) => {
                Err(Malformed::new("pid", format!("{byte:#04X} is the implementation's ({owner})")))
            }
            None => Ok(Self(byte)),
        }
    }
}

impl From<ClientPid> for u32 {
    fn from(pid: ClientPid) -> Self {
        u32::from(pid.0)
    }
}

impl From<ClientPid> for Pid {
    fn from(pid: ClientPid) -> Self {
        Self::from(pid.0)
    }
}
