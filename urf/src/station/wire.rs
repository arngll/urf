// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;

use crate::arngll::wire::EndpointStatus as ArngllEndpoint;
use crate::netrom::routing;
use crate::packet::calls::{
    Ax25, CircuitStatus, DialedStatus, EndpointStatus, HandedCall, Netrom, Offered, RingingStatus,
    Rose,
};
use crate::packet::link::{Mode, Port};
use crate::packet::wire::{
    Malformed, each, known, length, moment, octet, optional, options, port_name, required, span,
    wires,
};
use crate::rose::MaxCalls;
use crate::station;
use crate::{arngll, ax25, flexnet, netrom, port, rose, time};

pub const CLIENT_KEY: &str = "packet-client-bin";

const CLIENT_MOST: usize = 64;
const INSTANCE: usize = 16;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Client(Bytes);

impl Client {
    pub fn new(descriptor: Bytes) -> Option<Self> {
        (1..=CLIENT_MOST).contains(&descriptor.len()).then_some(Self(descriptor))
    }

    pub fn made<const N: usize>(descriptor: [u8; N]) -> Self {
        const { assert!(N >= 1 && N <= CLIENT_MOST) };
        Self(Bytes::copy_from_slice(&descriptor))
    }
}

impl AsRef<[u8]> for Client {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Client")
    }
}

impl TryFrom<v1::Client> for Client {
    type Error = Malformed;

    fn try_from(client: v1::Client) -> Result<Self, Malformed> {
        let length = client.descriptor.len();
        Self::new(client.descriptor).ok_or_else(|| {
            Malformed::new("descriptor", format!("{length} bytes is not 1 to {CLIENT_MOST}"))
        })
    }
}

impl From<Client> for v1::Client {
    fn from(client: Client) -> Self {
        Self { descriptor: client.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Instance(pub [u8; INSTANCE]);

fn instance(field: &str, bytes: &[u8]) -> Result<Instance, Malformed> {
    bytes
        .try_into()
        .map(Instance)
        .map_err(|_| Malformed::new(field, format!("{} bytes is not {INSTANCE}", bytes.len())))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Registered {
    pub client: Client,
    pub instance: Instance,
    pub handed: Option<HandedCall>,
}

impl TryFrom<v1::RegisterReply> for Registered {
    type Error = Malformed;

    fn try_from(reply: v1::RegisterReply) -> Result<Self, Malformed> {
        Ok(Self {
            client: required(reply.client, "client")?,
            instance: instance("instance", &reply.instance)?,
            handed: optional(reply.handed, "handed")?,
        })
    }
}

impl From<Registered> for v1::RegisterReply {
    fn from(registered: Registered) -> Self {
        Self {
            client: Some(registered.client.into()),
            instance: Bytes::copy_from_slice(&registered.instance.0),
            handed: registered.handed.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortIdentity {
    pub port: port::Name,
    pub digipeat: Vec<station::Id>,
    pub address: Option<station::Id>,
}

impl TryFrom<v1::PortIdentity> for PortIdentity {
    type Error = Malformed;

    fn try_from(identity: v1::PortIdentity) -> Result<Self, Malformed> {
        Ok(Self {
            port: port_name("port", &identity.port)?,
            digipeat: each(identity.digipeat, "digipeat")?,
            address: optional(identity.address, "address")?,
        })
    }
}

impl From<PortIdentity> for v1::PortIdentity {
    fn from(identity: PortIdentity) -> Self {
        Self {
            port: identity.port.into(),
            digipeat: wires(identity.digipeat),
            address: identity.address.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub netrom: Option<netrom::wire::Node>,
    pub rose: Option<rose::wire::Node>,
    pub flexnet: Option<flexnet::wire::Node>,
    pub arngll: Option<arngll::Address>,
    pub ports: Vec<PortIdentity>,
}

fn flexnet_apart(
    flexnet: &flexnet::wire::Node,
    netrom: Option<&netrom::wire::Node>,
    rose: Option<&rose::wire::Node>,
) -> Result<(), Malformed> {
    let lowest = flexnet.addresses.lowest();
    let holder = if netrom.is_some_and(|node| node.id == lowest) {
        "NET/ROM"
    } else if rose.is_some_and(|node| node.ax25 == lowest) {
        "ROSE"
    } else {
        return Ok(());
    };
    let why = format!("{lowest} is the address of the {holder} node");
    Err(Malformed::new("flexnet.addresses.lowest", why))
}

impl TryFrom<v1::Identity> for Identity {
    type Error = Malformed;

    fn try_from(identity: v1::Identity) -> Result<Self, Malformed> {
        let netrom = optional(identity.netrom, "netrom")?;
        let rose = optional(identity.rose, "rose")?;
        let flexnet = optional(identity.flexnet, "flexnet")?;
        if let Some(flexnet) = &flexnet {
            flexnet_apart(flexnet, netrom.as_ref(), rose.as_ref())?;
        }
        Ok(Self {
            netrom,
            rose,
            flexnet,
            arngll: optional(identity.arngll, "arngll")?,
            ports: each(identity.ports, "ports")?,
        })
    }
}

impl From<Identity> for v1::Identity {
    fn from(identity: Identity) -> Self {
        Self {
            netrom: identity.netrom.map(Into::into),
            rose: identity.rose.map(Into::into),
            flexnet: identity.flexnet.map(Into::into),
            arngll: identity.arngll.map(Into::into),
            ports: wires(identity.ports),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configure {
    pub identity: Identity,
    pub expected_generation: Option<u64>,
}

impl TryFrom<v1::ConfigureRequest> for Configure {
    type Error = Malformed;

    fn try_from(request: v1::ConfigureRequest) -> Result<Self, Malformed> {
        Ok(Self {
            identity: required(request.identity, "identity")?,
            expected_generation: request.expected_generation,
        })
    }
}

impl From<Configure> for v1::ConfigureRequest {
    fn from(configure: Configure) -> Self {
        Self {
            identity: Some(configure.identity.into()),
            expected_generation: configure.expected_generation,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Configuration {
    pub generation: u64,
    pub identity: Identity,
}

impl TryFrom<v1::ConfigurationReply> for Configuration {
    type Error = Malformed;

    fn try_from(reply: v1::ConfigurationReply) -> Result<Self, Malformed> {
        Ok(Self { generation: reply.generation, identity: required(reply.identity, "identity")? })
    }
}

impl From<Configuration> for v1::ConfigurationReply {
    fn from(configuration: Configuration) -> Self {
        Self { generation: configuration.generation, identity: Some(configuration.identity.into()) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbor {
    pub port: port::Name,
    pub address: station::Id,
    pub via: ax25::wire::Path,
    pub mode: Option<Mode>,
    pub netrom: Option<netrom::wire::NeighborSettings>,
    pub max_calls: Option<MaxCalls>,
    pub options: NeighborOptions,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NeighborOptions {
    pub link: BTreeSet<ax25::wire::Workaround>,
    pub call: BTreeSet<rose::wire::Workaround>,
    pub no_diagnostics: bool,
    pub dce_when_restarts_cross: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OptionRefused {
    #[error("no such option")]
    Unknown,
    #[error("listed twice")]
    Twice,
}

const NO_DIAGNOSTICS: &str = "nodiagnostics";
const DCE_WHEN_RESTARTS_CROSS: &str = "dce-when-restarts-cross";

impl NeighborOptions {
    pub fn add_named(&mut self, name: &str) -> Result<(), OptionRefused> {
        let added = if name == NO_DIAGNOSTICS {
            !std::mem::replace(&mut self.no_diagnostics, true)
        } else if name == DCE_WHEN_RESTARTS_CROSS {
            !std::mem::replace(&mut self.dce_when_restarts_cross, true)
        } else if let Ok(option) = name.parse() {
            self.link.insert(option)
        } else {
            self.call.insert(name.parse().map_err(|_| OptionRefused::Unknown)?)
        };
        if added { Ok(()) } else { Err(OptionRefused::Twice) }
    }

    pub fn names(&self) -> Vec<String> {
        let link = self.link.iter().map(ToString::to_string);
        let call = self.call.iter().map(ToString::to_string);
        let no_diagnostics = self.no_diagnostics.then(|| NO_DIAGNOSTICS.to_owned());
        let dce_when_restarts_cross =
            self.dce_when_restarts_cross.then(|| DCE_WHEN_RESTARTS_CROSS.to_owned());
        link.chain(call).chain(no_diagnostics).chain(dce_when_restarts_cross).collect()
    }
}

fn neighbor_options(neighbor: &v1::Neighbor) -> Result<NeighborOptions, Malformed> {
    let v1::Neighbor {
        link_options, call_options, no_diagnostics, dce_when_restarts_cross, ..
    } = neighbor;
    Ok(NeighborOptions {
        link: options("link_options", link_options, ax25::wire::Workaround::known)?,
        call: options("call_options", call_options, rose::wire::Workaround::known)?,
        no_diagnostics: *no_diagnostics,
        dce_when_restarts_cross: *dce_when_restarts_cross,
    })
}

fn max_calls(limit: u32) -> Result<MaxCalls, Malformed> {
    MaxCalls::try_from(limit).map_err(|why| Malformed::new("max_calls", why))
}

impl TryFrom<v1::Neighbor> for Neighbor {
    type Error = Malformed;

    fn try_from(neighbor: v1::Neighbor) -> Result<Self, Malformed> {
        let (port, address) = neighbor_at(&neighbor.port, neighbor.address.clone())?;
        let options = neighbor_options(&neighbor)?;
        Ok(Self {
            port,
            address,
            via: ax25::wire::Path::parse("via", neighbor.via)?,
            mode: optional(neighbor.mode, "mode")?,
            netrom: optional(neighbor.netrom, "netrom")?,
            max_calls: neighbor.max_calls.map(max_calls).transpose()?,
            options,
        })
    }
}

impl From<Neighbor> for v1::Neighbor {
    fn from(neighbor: Neighbor) -> Self {
        Self {
            port: neighbor.port.into(),
            address: Some(neighbor.address.into()),
            via: neighbor.via.wire(),
            mode: neighbor.mode.map(Into::into),
            netrom: neighbor.netrom.map(Into::into),
            max_calls: neighbor.max_calls.map(|limit| limit.get().into()),
            link_options: neighbor.options.link.into_iter().map(i32::from).collect(),
            call_options: neighbor.options.call.into_iter().map(i32::from).collect(),
            no_diagnostics: neighbor.options.no_diagnostics,
            dce_when_restarts_cross: neighbor.options.dce_when_restarts_cross,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighborRemove {
    pub port: port::Name,
    pub address: station::Id,
}

impl TryFrom<v1::NeighborRemoveRequest> for NeighborRemove {
    type Error = Malformed;

    fn try_from(request: v1::NeighborRemoveRequest) -> Result<Self, Malformed> {
        let (port, address) = neighbor_at(&request.port, request.address)?;
        Ok(Self { port, address })
    }
}

fn neighbor_at(
    port: &str,
    address: Option<v1::ax25::Address>,
) -> Result<(port::Name, station::Id), Malformed> {
    Ok((port_name("port", port)?, required(address, "address")?))
}

impl From<NeighborRemove> for v1::NeighborRemoveRequest {
    fn from(remove: NeighborRemove) -> Self {
        Self { port: remove.port.into(), address: Some(remove.address.into()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Conditions {
    pub over: Duration,
    pub frames: u64,
    pub level: f32,
    pub snr_db: f32,
    pub corrected: u64,
    pub retransmissions: u64,
}

impl TryFrom<v1::Conditions> for Conditions {
    type Error = Malformed;

    fn try_from(conditions: v1::Conditions) -> Result<Self, Malformed> {
        Ok(Self {
            over: length("over", conditions.over)?,
            frames: conditions.frames,
            level: conditions.level,
            snr_db: conditions.snr_db,
            corrected: conditions.corrected,
            retransmissions: conditions.retransmissions,
        })
    }
}

impl From<Conditions> for v1::Conditions {
    fn from(conditions: Conditions) -> Self {
        Self {
            over: Some(span(conditions.over)),
            frames: conditions.frames,
            level: conditions.level,
            snr_db: conditions.snr_db,
            corrected: conditions.corrected,
            retransmissions: conditions.retransmissions,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NeighborStatus {
    pub neighbor: Neighbor,
    pub configured: bool,
    pub heard_in: Option<Mode>,
    pub last_heard: Option<jiff::Timestamp>,
    pub frames_sent: u64,
    pub frames_received: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub conditions: Option<Conditions>,
    pub quality: Option<u8>,
    pub rose: Option<rose::wire::NeighborState>,
    pub opening: Option<ax25::wire::Opening>,
}

fn neighbor_in_known_mode(neighbor: Option<v1::Neighbor>) -> Result<Neighbor, Malformed> {
    let neighbor = neighbor.ok_or_else(|| Malformed::absent("neighbor"))?;
    let mode = known(neighbor.mode);
    let neighbor: Neighbor = required(Some(v1::Neighbor { mode: None, ..neighbor }), "neighbor")?;
    Ok(Neighbor { mode, ..neighbor })
}

impl TryFrom<v1::NeighborStatus> for NeighborStatus {
    type Error = Malformed;

    fn try_from(status: v1::NeighborStatus) -> Result<Self, Malformed> {
        Ok(Self {
            neighbor: neighbor_in_known_mode(status.neighbor)?,
            configured: status.configured,
            heard_in: known(status.heard_in),
            last_heard: status.last_heard.map(|at| moment("last_heard", Some(at))).transpose()?,
            frames_sent: status.frames_sent,
            frames_received: status.frames_received,
            bytes_sent: status.bytes_sent,
            bytes_received: status.bytes_received,
            conditions: optional(status.conditions, "conditions")?,
            quality: status.quality.map(|n| octet("quality", n)).transpose()?,
            rose: optional(status.rose, "rose")?,
            opening: status.opening.and_then(ax25::wire::Opening::known),
        })
    }
}

impl From<NeighborStatus> for v1::NeighborStatus {
    fn from(status: NeighborStatus) -> Self {
        Self {
            neighbor: Some(status.neighbor.into()),
            configured: status.configured,
            heard_in: status.heard_in.map(Into::into),
            last_heard: status.last_heard.map(time::wire_timestamp),
            frames_sent: status.frames_sent,
            frames_received: status.frames_received,
            bytes_sent: status.bytes_sent,
            bytes_received: status.bytes_received,
            conditions: status.conditions.map(Into::into),
            quality: status.quality.map(u32::from),
            rose: status.rose.map(Into::into),
            opening: status.opening.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteAdd {
    Rose(rose::wire::Route),
    RoseNode(rose::wire::NamedNode),
}

impl TryFrom<v1::RouteAddRequest> for RouteAdd {
    type Error = Malformed;

    fn try_from(request: v1::RouteAddRequest) -> Result<Self, Malformed> {
        use v1::route_add_request::Protocol as P;
        Ok(match request.protocol.ok_or_else(|| Malformed::absent("protocol"))? {
            P::Rose(route) => Self::Rose(required(Some(route), "rose")?),
            P::RoseNode(node) => Self::RoseNode(required(Some(node), "rose_node")?),
        })
    }
}

impl From<RouteAdd> for v1::RouteAddRequest {
    fn from(add: RouteAdd) -> Self {
        use v1::route_add_request::Protocol as P;
        let protocol = match add {
            RouteAdd::Rose(route) => P::Rose(route.into()),
            RouteAdd::RoseNode(node) => P::RoseNode(node.into()),
        };
        Self { protocol: Some(protocol) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteRemove {
    Forget(station::Id),
    Rose(rose::wire::Route),
    RoseNode(rose::wire::NamedNode),
}

impl TryFrom<v1::RouteRemoveRequest> for RouteRemove {
    type Error = Malformed;

    fn try_from(request: v1::RouteRemoveRequest) -> Result<Self, Malformed> {
        use v1::route_remove_request::Protocol as P;
        Ok(match request.protocol.ok_or_else(|| Malformed::absent("protocol"))? {
            P::Forget(forget) => Self::Forget(required(forget.node, "forget.node")?),
            P::Rose(route) => Self::Rose(required(Some(route), "rose")?),
            P::RoseNode(node) => Self::RoseNode(required(Some(node), "rose_node")?),
        })
    }
}

impl From<RouteRemove> for v1::RouteRemoveRequest {
    fn from(remove: RouteRemove) -> Self {
        use v1::route_remove_request::Protocol as P;
        let protocol = match remove {
            RouteRemove::Forget(node) => P::Forget(v1::netrom::Forget { node: Some(node.into()) }),
            RouteRemove::Rose(route) => P::Rose(route.into()),
            RouteRemove::RoseNode(node) => P::RoseNode(node.into()),
        };
        Self { protocol: Some(protocol) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loopback {
    Ax25(ax25::wire::Name),
    Netrom(netrom::wire::Name),
    Rose(rose::wire::Name),
}

impl TryFrom<v1::Loopback> for Loopback {
    type Error = Malformed;

    fn try_from(loopback: v1::Loopback) -> Result<Self, Malformed> {
        use v1::loopback::Name as N;
        Ok(match loopback.name.ok_or_else(|| Malformed::absent("name"))? {
            N::Ax25(name) => Self::Ax25(required(Some(name), "ax25")?),
            N::Netrom(name) => Self::Netrom(required(Some(name), "netrom")?),
            N::Rose(name) => Self::Rose(required(Some(name), "rose")?),
        })
    }
}

impl From<Loopback> for v1::Loopback {
    fn from(loopback: Loopback) -> Self {
        use v1::loopback::Name as N;
        let name = match loopback {
            Loopback::Ax25(name) => N::Ax25(name.into()),
            Loopback::Netrom(name) => N::Netrom(name.into()),
            Loopback::Rose(name) => N::Rose(name.into()),
        };
        Self { name: Some(name) }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Routes {
    pub destinations: Vec<routing::Destination>,
    pub rose: Vec<rose::wire::Route>,
    pub rose_nodes: Vec<rose::wire::NamedNode>,
    pub flexnet: Vec<flexnet::wire::Destination>,
    pub loopback: Vec<Loopback>,
}

impl TryFrom<v1::RouteStatReply> for Routes {
    type Error = Malformed;

    fn try_from(reply: v1::RouteStatReply) -> Result<Self, Malformed> {
        Ok(Self {
            destinations: each(reply.destinations, "destinations")?,
            rose: each(reply.rose, "rose")?,
            rose_nodes: each(reply.rose_nodes, "rose_nodes")?,
            flexnet: each(reply.flexnet, "flexnet")?,
            loopback: each(reply.loopback, "loopback")?,
        })
    }
}

impl From<Routes> for v1::RouteStatReply {
    fn from(routes: Routes) -> Self {
        Self {
            destinations: wires(routes.destinations),
            rose: wires(routes.rose),
            rose_nodes: wires(routes.rose_nodes),
            flexnet: wires(routes.flexnet),
            loopback: wires(routes.loopback),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    pub instance: Instance,
    pub software: String,
    pub ax25: Option<Offered<Ax25>>,
    pub netrom: Option<Offered<Netrom>>,
    pub rose: Option<Offered<Rose>>,
    pub arngll: bool,
    pub flexnet: bool,
    pub max_queued: u32,
    pub stream_window: u32,
    pub keepalive: Duration,
    pub brought_up: BroughtUp,
    pub disconnect_within: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BroughtUp {
    pub serves_clients: bool,
    pub ports_started: bool,
}

impl TryFrom<v1::InfoReply> for Info {
    type Error = Malformed;

    fn try_from(reply: v1::InfoReply) -> Result<Self, Malformed> {
        Ok(Self {
            instance: instance("instance", &reply.instance)?,
            software: reply.software,
            ax25: optional(reply.ax25, "ax25")?,
            netrom: optional(reply.netrom, "netrom")?,
            rose: optional(reply.rose, "rose")?,
            arngll: reply.arngll,
            flexnet: reply.flexnet,
            max_queued: reply.max_queued,
            stream_window: reply.stream_window,
            keepalive: length("keepalive", reply.keepalive)?,
            brought_up: BroughtUp {
                serves_clients: reply.serves_clients,
                ports_started: reply.ports_started,
            },
            disconnect_within: length("disconnect_within", reply.disconnect_within)?,
        })
    }
}

impl From<Info> for v1::InfoReply {
    fn from(info: Info) -> Self {
        Self {
            instance: Bytes::copy_from_slice(&info.instance.0),
            software: info.software,
            ax25: info.ax25.map(Into::into),
            netrom: info.netrom.map(Into::into),
            rose: info.rose.map(Into::into),
            arngll: info.arngll,
            flexnet: info.flexnet,
            max_queued: info.max_queued,
            stream_window: info.stream_window,
            keepalive: Some(span(info.keepalive)),
            serves_clients: info.brought_up.serves_clients,
            ports_started: info.brought_up.ports_started,
            disconnect_within: Some(span(info.disconnect_within)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Taken,
    TakenBefore,
}

impl From<v1::ServeClientsReply> for Step {
    fn from(reply: v1::ServeClientsReply) -> Self {
        if reply.already_served { Self::TakenBefore } else { Self::Taken }
    }
}

impl From<Step> for v1::ServeClientsReply {
    fn from(step: Step) -> Self {
        Self { already_served: step == Step::TakenBefore }
    }
}

impl From<v1::StartPortsReply> for Step {
    fn from(reply: v1::StartPortsReply) -> Self {
        if reply.already_started { Self::TakenBefore } else { Self::Taken }
    }
}

impl From<Step> for v1::StartPortsReply {
    fn from(step: Step) -> Self {
        Self { already_started: step == Step::TakenBefore }
    }
}

pub fn ports(reply: v1::PortsReply) -> Result<Vec<Port>, Malformed> {
    each(reply.ports, "ports")
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Objects {
    pub ax25: ProtocolObjects<Ax25>,
    pub netrom: ProtocolObjects<Netrom>,
    pub rose: ProtocolObjects<Rose>,
    pub arngll: Vec<ArngllEndpoint>,
    pub text_on_layer3_links: ax25::wire::Discarded,
    pub switched: Vec<rose::wire::SwitchedCall>,
    pub neighbor_links: Vec<ax25::wire::NeighborLink>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProtocolObjects<P: crate::packet::calls::Protocol> {
    pub endpoints: Vec<EndpointStatus<P>>,
    pub dialed: Vec<DialedStatus<P>>,
    pub ringing: Vec<RingingStatus<P>>,
    pub circuits: Vec<CircuitStatus<P>>,
}

impl<P: crate::packet::calls::Protocol> Default for ProtocolObjects<P> {
    fn default() -> Self {
        Self {
            endpoints: Vec::new(),
            dialed: Vec::new(),
            ringing: Vec::new(),
            circuits: Vec::new(),
        }
    }
}

impl TryFrom<v1::ObjectsReply> for Objects {
    type Error = Malformed;

    fn try_from(reply: v1::ObjectsReply) -> Result<Self, Malformed> {
        let endpoints = reply.endpoints.unwrap_or_default();
        let dialed = reply.dialed.unwrap_or_default();
        let ringing = reply.ringing.unwrap_or_default();
        let circuits = reply.circuits.unwrap_or_default();
        Ok(Self {
            ax25: ProtocolObjects {
                endpoints: each(endpoints.ax25, "endpoints.ax25")?,
                dialed: each(dialed.ax25, "dialed.ax25")?,
                ringing: each(ringing.ax25, "ringing.ax25")?,
                circuits: each(circuits.ax25, "circuits.ax25")?,
            },
            netrom: ProtocolObjects {
                endpoints: each(endpoints.netrom, "endpoints.netrom")?,
                dialed: each(dialed.netrom, "dialed.netrom")?,
                ringing: each(ringing.netrom, "ringing.netrom")?,
                circuits: each(circuits.netrom, "circuits.netrom")?,
            },
            rose: ProtocolObjects {
                endpoints: each(endpoints.rose, "endpoints.rose")?,
                dialed: each(dialed.rose, "dialed.rose")?,
                ringing: each(ringing.rose, "ringing.rose")?,
                circuits: each(circuits.rose, "circuits.rose")?,
            },
            arngll: each(endpoints.arngll, "endpoints.arngll")?,
            text_on_layer3_links: reply.text_on_layer3_links.map(Into::into).unwrap_or_default(),
            switched: each(reply.switched, "switched")?,
            neighbor_links: each(reply.neighbor_links, "neighbor_links")?,
        })
    }
}

impl From<Objects> for v1::ObjectsReply {
    fn from(objects: Objects) -> Self {
        Self {
            endpoints: Some(v1::Endpoints {
                ax25: wires(objects.ax25.endpoints),
                netrom: wires(objects.netrom.endpoints),
                rose: wires(objects.rose.endpoints),
                arngll: wires(objects.arngll),
            }),
            dialed: Some(v1::DialedCalls {
                ax25: wires(objects.ax25.dialed),
                netrom: wires(objects.netrom.dialed),
                rose: wires(objects.rose.dialed),
            }),
            ringing: Some(v1::RingingCalls {
                ax25: wires(objects.ax25.ringing),
                netrom: wires(objects.netrom.ringing),
                rose: wires(objects.rose.ringing),
            }),
            circuits: Some(v1::Circuits {
                ax25: wires(objects.ax25.circuits),
                netrom: wires(objects.netrom.circuits),
                rose: wires(objects.rose.circuits),
            }),
            text_on_layer3_links: Some(objects.text_on_layer3_links.into()),
            switched: wires(objects.switched),
            neighbor_links: wires(objects.neighbor_links),
        }
    }
}
