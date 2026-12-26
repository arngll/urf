// SPDX-License-Identifier: ISC

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::time::Duration;

use strum::{EnumIter, IntoEnumIterator, IntoStaticStr};
use urf::ax25::wire::NeighborLink;
use urf::netrom::Alias;
use urf::netrom::routing::{Destination, Obsolescence, Word};
use urf::packet::calls::SequenceNumbers;
use urf::port;
use urf::rose::Address;
use urf::rose::wire::{NeighborState, Role, Route, SwitchedCall, SwitchedSide};
use urf::station;
use urf::station::wire::{Neighbor, NeighborStatus};

use crate::associations::Table;
use crate::linux::ax25::{CircuitOptions, DataLink, Iamdigi, Info, Running};
use crate::linux::netrom::{self, CircuitState};
use crate::linux::rose::{self, Sockaddr};

const NET: &[u8] = b"/proc/net/";
const SYS_NET: &[u8] = b"/proc/sys/net/";
const NR_DEFAULT_FAILS: u32 = 2;
const NR_DEFAULT_OBS: u32 = 6;

const NETROM_SOCKETS: &str = "user_addr dest_node src_node  dev    my  your  st  vs  vr  va    t1     t2     t4      idle   n2  wnd Snd-Q Rcv-Q inode\n";
const AX25_ROUTES: &str = "callsign  dev  mode digipeaters\n";
const NO_IP_MODE: &str = "    *";
const UNREPORTED: u8 = 0;
const NULL_ADDRESS: &str = "*";
const NULL_X121: [u8; 5] = [0; 5];
const NODES: &str = "callsign  mnemonic w n qual obs neigh qual obs neigh qual obs neigh\n";
const NEIGHBORS: &str = "addr  callsign  dev  qual lock count failed digipeaters\n";
const ROUTES: usize = 3;
const IN_USE: usize = 1;
const NO_ALIAS: &str = "*";
const NO_DEVICE: &str = "???";
const NO_SOCKET: &str = "* * *";
const NO_COOKIE: u64 = 0;
const NEVER_FAILED: u8 = 0;
const ROSE_SOCKETS: &str = "dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n";
const NULL_CALLSIGN: &str = "??????-?";
const LCI: u32 = 0x0fff;
const ROSE_NODES: &str = "address    mask n neigh neigh neigh\n";
const ROSE_NEIGHBORS: &str = "addr  callsign  dev  count use mode restart  t0  tf digipeaters\n";
const ROSE_ROUTES: &str =
    "lci  address     callsign   neigh  <-> lci  address     callsign   neigh\n";
const NO_NEIGHBOR: usize = 0;
const NO_SIDE: &str = "000  *           *          00000";
const NOT_RESTARTED: NeighborState = NeighborState {
    restarted: false,
    role: Role::Dte,
    restart_again_in: None,
    out_of_order_for: None,
    calls: 0,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum File {
    Dev,
    Ax25(Ax25),
    Netrom(Netrom),
    Rose(Rose),
    Sysctl(Sysctl),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumIter, IntoStaticStr)]
pub(crate) enum Sysctl {
    #[strum(serialize = "netrom/link_fails_count")]
    NetromLinkFailsCount,
    #[strum(serialize = "netrom/obsolescence_count_initialiser")]
    NetromObsolescenceCountInitialiser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumIter, IntoStaticStr)]
pub(crate) enum Ax25 {
    #[strum(serialize = "ax25")]
    Sockets,
    #[strum(serialize = "ax25_route")]
    Routes,
    #[strum(serialize = "ax25_calls")]
    Calls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumIter, IntoStaticStr)]
pub(crate) enum Netrom {
    #[strum(serialize = "nr")]
    Sockets,
    #[strum(serialize = "nr_nodes")]
    Nodes,
    #[strum(serialize = "nr_neigh")]
    Neighbors,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumIter, IntoStaticStr)]
pub(crate) enum Rose {
    #[strum(serialize = "rose")]
    Sockets,
    #[strum(serialize = "rose_nodes")]
    Nodes,
    #[strum(serialize = "rose_neigh")]
    Neighbors,
    #[strum(serialize = "rose_routes")]
    Routes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ax25Socket<'a> {
    pub(crate) magic: u64,
    pub(crate) device: Option<&'a str>,
    pub(crate) source: station::Id,
    pub(crate) destination: Option<station::Id>,
    pub(crate) via: &'a [station::Id],
    pub(crate) repeated: usize,
    pub(crate) iamdigi: Iamdigi,
    pub(crate) info: Info,
    pub(crate) round_trip: u32,
    pub(crate) inode: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NetromSocket<'a> {
    pub(crate) user: Option<station::Id>,
    pub(crate) destination: Option<station::Id>,
    pub(crate) source: station::Id,
    pub(crate) device: Option<&'a str>,
    pub(crate) state: CircuitState,
    pub(crate) t1: u32,
    pub(crate) t2: u32,
    pub(crate) t4: u32,
    pub(crate) idle: u32,
    pub(crate) n2: u32,
    pub(crate) window: u32,
    pub(crate) snd_q: u32,
    pub(crate) sequence: SequenceNumbers,
    pub(crate) running: netrom::Running,
    pub(crate) inode: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RoseSocket<'a> {
    pub(crate) destination: Option<&'a Sockaddr>,
    pub(crate) source: &'a Sockaddr,
    pub(crate) device: Option<&'a str>,
    pub(crate) lci: u32,
    pub(crate) neighbor: usize,
    pub(crate) state: rose::CircuitState,
    pub(crate) timer_left: Duration,
    pub(crate) idle_left: Duration,
    pub(crate) t1: u32,
    pub(crate) t2: u32,
    pub(crate) t3: u32,
    pub(crate) holdback: u32,
    pub(crate) idle: u32,
    pub(crate) snd_q: u32,
    pub(crate) sequence: SequenceNumbers,
    pub(crate) inode: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct NeighborNumbers(HashMap<(port::Name, station::Id), usize>);

#[derive(Debug, Default)]
pub(crate) struct NetromRouting(NeighborNumbers);

#[derive(Debug, Default)]
pub(crate) struct RoseRouting(NeighborNumbers);

struct Node<'a> {
    station: station::Id,
    routes: Vec<&'a Destination>,
}

struct RoseNode<'a> {
    prefix: &'a urf::rose::Address,
    digits: u32,
    routes: Vec<&'a Route>,
}

impl File {
    pub(crate) fn read(path: &[u8]) -> Option<Self> {
        if let Some(name) = path.strip_prefix(SYS_NET) {
            return named(name).map(Self::Sysctl);
        }
        let name = path.strip_prefix(NET)?;
        if name == b"dev" {
            return Some(Self::Dev);
        }
        named(name)
            .map(Self::Ax25)
            .or_else(|| named(name).map(Self::Netrom))
            .or_else(|| named(name).map(Self::Rose))
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Ax25(file) => file.into(),
            Self::Netrom(file) => file.into(),
            Self::Rose(file) => file.into(),
            Self::Sysctl(file) => file.into(),
        }
    }
}

fn named<F: IntoEnumIterator + Into<&'static str> + Copy>(name: &[u8]) -> Option<F> {
    F::iter().find(|&file| file.into().as_bytes() == name)
}

impl Sysctl {
    pub(crate) fn text(self) -> String {
        match self {
            Self::NetromLinkFailsCount => format!("{NR_DEFAULT_FAILS}\n"),
            Self::NetromObsolescenceCountInitialiser => format!("{NR_DEFAULT_OBS}\n"),
        }
    }
}

impl Ax25Socket<'_> {
    pub(crate) fn line(&self) -> String {
        let Info { n2, t1, t2, t3, idle, data_link, snd_q, sequence, paclen, window, running } =
            self.info;
        let SequenceNumbers { send, receive, acknowledged } = sequence;
        let device = self.device.unwrap_or(NO_DEVICE);
        let source = callsign_with_ssid(self.source);
        let digipeating = starred(self.iamdigi == Iamdigi::On);
        let mut text = format!("{:016x} {device} {source}{digipeating} ", self.magic);
        text.push_str(&callsign_or_star(self.destination));
        for (at, hop) in self.via.iter().enumerate() {
            let _ = write!(text, ",{}{}", callsign_with_ssid(*hop), starred(at < self.repeated));
        }
        let state = data_link as u8;
        let rtt = self.round_trip;
        let _ = write!(
            text,
            " {state} {send} {receive} {acknowledged} {} {t1} {} {t2} {} {t3} {} {idle} {} {n2} \
             {rtt} {window} {paclen} ",
            running.t1, running.t2, running.t3, running.idle, running.retries
        );
        let _ = match self.inode {
            Some(inode) => writeln!(text, "{snd_q} {UNREPORTED} {inode}"),
            None => writeln!(text, "{NO_SOCKET}"),
        };
        text
    }
}

impl NetromSocket<'_> {
    pub(crate) fn line(&self) -> String {
        let Self { t1, t2, t4, idle, n2, window, snd_q, running, inode, .. } = *self;
        let SequenceNumbers { send, receive, acknowledged } = self.sequence;
        let user = callsign_or_star(self.user);
        let destination = callsign_or_star(self.destination);
        let source = callsign_with_ssid(self.source);
        let device = self.device.unwrap_or(NO_DEVICE);
        let state = self.state as u8;
        let none = UNREPORTED;
        format!(
            "{user:<9} {destination:<9} {source:<9} {device:<3}  {none:02X}/{none:02X} \
             {none:02X}/{none:02X} {state:>2} {send:>3} {receive:>3} {acknowledged:>3} {:>3}/{t1:03} \
             {:>2}/{t2:02} {:>3}/{t4:03} {:>3}/{idle:03} {:>2}/{n2:02} \
             {window:>3} {snd_q:>5} {none:>5} {inode}\n",
            running.t1, running.t2, running.t4, running.idle, running.retries
        )
    }
}

impl RoseSocket<'_> {
    pub(crate) fn line(&self) -> String {
        let Self { t1, t2, t3, holdback, idle, snd_q, inode, .. } = *self;
        let SequenceNumbers { send, receive, acknowledged } = self.sequence;
        let timer = self.timer_left.as_secs();
        let idle_left = self.idle_left.as_secs() / 60;
        let (destination, destination_call) = match self.destination {
            Some(peer) => (digits_or_star(peer.address()), callsign_or_star(peer.called())),
            None => (NULL_ADDRESS.to_owned(), NULL_ADDRESS.to_owned()),
        };
        let source = digits_or_star(self.source.address());
        let source_call =
            self.source.called().map_or_else(|| NULL_CALLSIGN.to_owned(), callsign_with_ssid);
        let device = self.device.unwrap_or(NO_DEVICE);
        let lci = self.lci & LCI;
        let neighbor = self.neighbor;
        let state = self.state as u8;
        let none = UNREPORTED;
        format!(
            "{destination:<10} {destination_call:<9} {source:<10} {source_call:<9} {device:<5} \
             {lci:03X} {neighbor:05}  {state}  {send}  {receive}  {acknowledged} {timer:>3} {t1:>3} {t2:>3} \
             {t3:>3} {holdback:>3} {idle_left:>3}/{idle:03} {snd_q:>5} {none:>5} {inode}\n"
        )
    }
}

pub(crate) fn rose_sockets(lines: &[String]) -> String {
    let mut text = ROSE_SOCKETS.to_owned();
    text.extend(lines.iter().map(String::as_str));
    text
}

pub(crate) fn netrom_sockets(lines: &[String]) -> String {
    let mut text = NETROM_SOCKETS.to_owned();
    text.extend(lines.iter().map(String::as_str));
    text
}

pub(crate) fn ax25_routes<'a>(
    heard: &[NeighborStatus],
    device: impl Fn(&port::Name) -> Option<&'a str>,
) -> String {
    let mut text = AX25_ROUTES.to_owned();
    for status in heard {
        let neighbor = &status.neighbor;
        let device = device(&neighbor.port).unwrap_or(NO_DEVICE);
        let _ = write!(text, "{:<9} {device:<4}{NO_IP_MODE}", callsign_with_ssid(neighbor.address));
        for hop in neighbor.via.iter() {
            let _ = write!(text, " {}", callsign_with_ssid(*hop));
        }
        text.push('\n');
    }
    text
}

pub(crate) fn ax25_neighbor_links<'a>(
    links: &[NeighborLink],
    device: impl Fn(&port::Name) -> Option<&'a str>,
) -> String {
    links.iter().map(|link| ax25_neighbor_link(link, device(&link.port))).collect()
}

fn ax25_neighbor_link(link: &NeighborLink, device: Option<&str>) -> String {
    let defaults = CircuitOptions::default();
    let running = link.call.map(Running::from).unwrap_or_default();
    let info = match &link.effective {
        Some(effective) => Info {
            sequence: link.sequence,
            paclen: effective.paclen,
            window: effective.window,
            running,
            ..Info::new(&defaults, DataLink::Connected)
        },
        None => Info { running, ..Info::new(&defaults, DataLink::AwaitingConnection) },
    };
    let block = Ax25Socket {
        magic: NO_COOKIE,
        device,
        source: link.local,
        destination: Some(link.neighbor),
        via: &link.via,
        repeated: 0,
        iamdigi: Iamdigi::Off,
        info,
        round_trip: info.round_trip(link.round_trip),
        inode: None,
    };
    block.line()
}

pub(crate) fn ax25_calls(associations: &Table) -> String {
    let mut text = format!("Policy: {}\n", associations.policy as u8);
    for user in &associations.users {
        let uid = user.uid.as_raw().cast_signed();
        let _ = writeln!(text, "{uid:>6} {}", callsign_with_ssid(user.id));
    }
    text
}

impl NeighborNumbers {
    pub(crate) fn of(&self, port: &port::Name, neighbor: station::Id) -> Option<usize> {
        self.0.get(&(port.clone(), neighbor)).copied()
    }

    fn number(&mut self, port: &port::Name, neighbor: station::Id) -> usize {
        let next = self.0.len() + 1;
        *self.0.entry((port.clone(), neighbor)).or_insert(next)
    }
}

impl NetromRouting {
    pub(crate) fn nodes(&mut self, destinations: &[Destination]) -> String {
        let mut text = NODES.to_owned();
        for node in nodes(destinations) {
            self.node(&mut text, &node);
        }
        text
    }

    pub(crate) fn neighbors<'a>(
        &mut self,
        heard: &[NeighborStatus],
        destinations: &[Destination],
        device: impl Fn(&port::Name) -> Option<&'a str>,
    ) -> String {
        let routes: Vec<&Destination> =
            nodes(destinations).into_iter().flat_map(|node| node.routes).collect();
        let mut text = NEIGHBORS.to_owned();
        for status in heard {
            let Some(quality) = status.quality else { continue };
            let neighbor = &status.neighbor;
            let through = |route: &&&Destination| {
                route.port == neighbor.port && route.neighbor == neighbor.address
            };
            let count = routes.iter().filter(through).count();
            let device = device(&neighbor.port).unwrap_or(NO_DEVICE);
            self.neighbor(&mut text, neighbor, quality, count, device);
        }
        text
    }

    fn neighbor(
        &mut self,
        text: &mut String,
        neighbor: &Neighbor,
        quality: u8,
        count: usize,
        device: &str,
    ) {
        let locked = u8::from(neighbor.netrom.as_ref().is_some_and(|set| set.quality.is_some()));
        let number = self.0.number(&neighbor.port, neighbor.address);
        let _ = write!(
            text,
            "{number:05} {:<9} {device:<4}  {quality:>3}    {locked}   {count:>3}    {NEVER_FAILED:>3}",
            callsign_with_ssid(neighbor.address)
        );
        for hop in neighbor.via.iter() {
            let _ = write!(text, " {}", callsign_with_ssid(*hop));
        }
        text.push('\n');
    }

    fn node(&mut self, text: &mut String, node: &Node<'_>) {
        let alias = node.routes.first().and_then(|best| best.aliases.first());
        let alias = alias.map_or(NO_ALIAS, Alias::as_str);
        let count = node.routes.len();
        let _ =
            write!(text, "{:<9} {alias:<7}  {IN_USE} {count}", callsign_with_ssid(node.station));
        for route in &node.routes {
            let number = self.0.number(&route.port, route.neighbor);
            let quality = route.quality.get();
            let _ = write!(text, "  {quality:>3}   {} {number:05}", obsolescence(route.word));
        }
        text.push('\n');
    }
}

impl RoseNode<'_> {
    fn covers(&self, route: &Route) -> bool {
        let significant = self.digits as usize;
        self.digits == route.digits.get()
            && self.prefix.nibbles()[..significant] == route.prefix.nibbles()[..significant]
    }
}

impl RoseRouting {
    pub(crate) fn switched(&mut self, routes: &[Route], calls: &[SwitchedCall]) -> String {
        let numbers = self.numbers(routes);
        let mut text = ROSE_ROUTES.to_owned();
        for SwitchedCall { calling, called, .. } in calls.iter().rev() {
            let calling = switched_side(calling.as_ref(), &numbers);
            let called = switched_side(called.as_ref(), &numbers);
            let _ = writeln!(text, "{calling}      {called}");
        }
        text
    }

    pub(crate) fn nodes(&mut self, routes: &[Route]) -> String {
        self.number_routes(routes);
        let mut text = ROSE_NODES.to_owned();
        for node in rose_nodes(routes) {
            let count = node.routes.len();
            let prefix = digits_or_star(*node.prefix);
            let _ = write!(text, "{prefix:<10} {:04} {count}", node.digits);
            for route in &node.routes {
                let _ = write!(text, " {:05}", self.0.number(&route.port, route.neighbor));
            }
            text.push('\n');
        }
        text
    }

    pub(crate) fn neighbors<'a>(
        &mut self,
        heard: &[NeighborStatus],
        routes: &[Route],
        device: impl Fn(&port::Name) -> Option<&'a str>,
    ) -> String {
        self.number_routes(routes);
        let nodes = rose_nodes(routes);
        let mut listed: Vec<&Route> = Vec::new();
        let mut text = ROSE_NEIGHBORS.to_owned();
        for route in routes {
            if listed.iter().any(|named| same_neighbor(named, route)) {
                continue;
            }
            listed.push(route);
            let in_nodes = nodes.iter().flat_map(|node| &node.routes);
            let count = in_nodes.filter(|named| same_neighbor(named, route)).count();
            let neighbor = heard.iter().find(|status| {
                let neighbor = &status.neighbor;
                neighbor.port == route.port && neighbor.address == route.neighbor
            });
            let device = device(&route.port).unwrap_or(NO_DEVICE);
            self.neighbor(&mut text, route, count, device, neighbor);
        }
        text
    }

    pub(crate) fn numbers(&mut self, routes: &[Route]) -> NeighborNumbers {
        self.number_routes(routes);
        self.0.clone()
    }

    fn number_routes(&mut self, routes: &[Route]) {
        for route in routes {
            self.0.number(&route.port, route.neighbor);
        }
    }

    fn neighbor(
        &mut self,
        text: &mut String,
        route: &Route,
        count: usize,
        device: &str,
        heard: Option<&NeighborStatus>,
    ) {
        let number = self.0.number(&route.port, route.neighbor);
        let NeighborState { restarted, role, restart_again_in, out_of_order_for, calls } =
            heard.and_then(|status| status.rose).unwrap_or(NOT_RESTARTED);
        let restarted = if restarted { "yes" } else { "no" };
        let t0 = seconds_left(restart_again_in);
        let tf = seconds_left(out_of_order_for);
        let _ = write!(
            text,
            "{number:05} {:<9} {device:<4}   {count:>3} {calls:>3}  {role:>3}     \
             {restarted:>3} {t0:>3} {tf:>3}",
            callsign_with_ssid(route.neighbor)
        );
        for hop in heard.iter().flat_map(|status| status.neighbor.via.iter()) {
            let _ = write!(text, " {}", callsign_with_ssid(*hop));
        }
        text.push('\n');
    }
}

fn nodes(destinations: &[Destination]) -> Vec<Node<'_>> {
    let mut nodes: Vec<Node<'_>> = Vec::new();
    for route in destinations {
        match nodes.iter_mut().find(|node| node.station == route.station) {
            Some(node) => node.routes.push(route),
            None => nodes.push(Node { station: route.station, routes: vec![route] }),
        }
    }
    for node in &mut nodes {
        node.routes.sort_by_key(|route| Reverse(route.quality));
        let mut named = HashSet::new();
        node.routes.retain(|route| named.insert((&route.port, route.neighbor)));
        node.routes.truncate(ROUTES);
    }
    nodes
}

fn rose_nodes(routes: &[Route]) -> Vec<RoseNode<'_>> {
    let mut nodes: Vec<RoseNode<'_>> = Vec::new();
    for route in routes {
        match nodes.iter_mut().find(|node| node.covers(route)) {
            Some(node) if node.routes.len() < ROUTES => node.routes.push(route),
            Some(_) => {}
            None => nodes.push(RoseNode {
                prefix: &route.prefix,
                digits: route.digits.get(),
                routes: vec![route],
            }),
        }
    }
    nodes.sort_by_key(|node| Reverse(node.digits));
    nodes
}

fn same_neighbor(one: &Route, other: &Route) -> bool {
    one.port == other.port && one.neighbor == other.neighbor
}

fn switched_side(side: Option<&SwitchedSide>, numbers: &NeighborNumbers) -> String {
    let Some(SwitchedSide { neighbor, port, lci, station }) = side else {
        return NO_SIDE.to_owned();
    };
    let lci = lci.value();
    let address = digits_or_star(station.address);
    let callsign = callsign_or_star(station.ax25);
    let number = numbers.of(port, *neighbor).unwrap_or(NO_NEIGHBOR);
    format!("{lci:03X}  {address:<10}  {callsign:<9}  {number:05}")
}

fn seconds_left(left: Option<Duration>) -> u64 {
    left.map_or(0, |left| left.as_secs())
}

fn starred(marked: bool) -> &'static str {
    if marked { "*" } else { "" }
}

fn callsign_with_ssid(id: station::Id) -> String {
    format!("{}-{}", id.callsign(), u8::from(id.ssid()))
}

fn callsign_or_star(id: Option<station::Id>) -> String {
    id.map_or_else(|| NULL_ADDRESS.to_owned(), callsign_with_ssid)
}

fn digits_or_star(address: Address) -> String {
    if address.as_bytes() == &NULL_X121 { NULL_ADDRESS.to_owned() } else { address.digits() }
}

fn obsolescence(word: Word) -> u8 {
    match word {
        Word::Netrom { obsolescence: Obsolescence::Count(left) } => left.get(),
        Word::Netrom { obsolescence: Obsolescence::Locked } | Word::Inp3 { .. } => 0,
    }
}

#[cfg(test)]
mod tests;
