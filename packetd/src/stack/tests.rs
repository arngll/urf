// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::{Duration, Instant};

use strum::IntoEnumIterator;
use urf::ax25::codec::{Frame, Unnumbered};
use urf::netrom::Alias;
use urf::netrom::codec::nodes::Nodes;
use urf::netrom::routing::Quality;
use urf::rose::codec::facility::{Facilities, Party};
use urf::rose::codec::packet::{Packet, PacketBody};
use urf::{ax25, rose};

use urf::station::testing::{id, who};
use urf::station::wire::{NeighborOptions, Step};
use urf_protocol::ax25::{ControlField, Final, Modulus, Pid, Poll, Seq, SupervisoryKind};

use protocol::flexnet::peer::Role;
use urf::flexnet::{Addresses, Rules};
use urf::station::{Ssid, SsidRange};

use super::*;
use crate::identity::{FlexnetNeighbor, FlexnetNode, NetromNode, PortIdentity};
use crate::session;

const VHF: port::Num = match port::Num::new(1) {
    Some(id) => id,
    None => panic!("a port"),
};

struct Station {
    stack: Stack,
    switch: switch::Handle,
    wire: crossbeam_channel::Receiver<crate::port::Leaving>,
    management: crossbeam_channel::Receiver<switch::Command>,
}

pub(crate) fn netrom(tap: switch::Tap) -> Netrom {
    Netrom {
        config: NetromConfig {
            quality: Quality::new(200).expect("a quality"),
            broadcast_interval: Duration::from_secs(300),
            ttl: 7,
            min_quality: 10,
            max_destinations: std::num::NonZeroU16::new(200).expect("some"),
            obsolescence_init: std::num::NonZeroU8::new(6).unwrap(),
            window: protocol::netrom::transport::Window::new(4).expect("a window"),
            paclen: std::num::NonZeroU16::new(236).expect("some"),
            n2: 3,
            ack_delay: Duration::from_millis(200),
            inp3: None,
        },
        ports: BTreeMap::from([(VHF, PortNetrom::default())]),
        tap,
    }
}

pub(crate) fn rose(tap: switch::Tap) -> Rose {
    let config = RoseConfig {
        params: protocol::rose::state::Params::default(),
        out_of_order: Duration::from_secs(60),
        user_access: None,
    };
    Rose { config, tap, random: || 0 }
}

fn station() -> Station {
    let station = waiting_station();
    station.stack.start_ports();
    station
}

fn station_with_netrom_off_on_vhf() -> Station {
    let station = waiting_station_doing(|netrom| netrom.ports.clear());
    station.stack.start_ports();
    station
}

fn waiting_station() -> Station {
    waiting_station_doing(|_| {})
}

fn waiting_station_doing(configure: impl FnOnce(&mut Netrom)) -> Station {
    waiting_station_tapped(switch::Tap::default(), configure)
}

fn waiting_station_tapped(tap: switch::Tap, configure: impl FnOnce(&mut Netrom)) -> Station {
    let (wire_tx, wire) = crossbeam_channel::unbounded();
    let mac = Arc::new(port::Mac::for_tests("vhf", id("NJ7P-1"), wire_tx));
    let ports = Arc::new(BTreeMap::from([(VHF, mac)]));
    let (switch, management) = switch::Handle::waiting(ports, id("NJ7P"));
    let switch = switch.with_taps(switch::Taps([(Owner::Netrom, tap.clone())].into()));
    let mut netrom = netrom(tap);
    configure(&mut netrom);
    Station {
        stack: Stack::new(switch.clone(), Some(netrom), None, None),
        switch,
        wire,
        management,
    }
}

fn answering_on_vhf(netrom: Option<NetromNode>) -> Identity {
    let port = PortIdentity { address: Some(id("NJ7P-1")), digipeat: Vec::new() };
    Identity { netrom, ports: BTreeMap::from([(VHF, port)]), ..Identity::default() }
}

fn node() -> NetromNode {
    NetromNode { id: id("NJ7P-1"), alias: Alias::BLANK, addresses: BTreeSet::new() }
}

fn vk2aaa() -> Via<port::Num> {
    Via { id: id("VK2AAA"), port: VHF }
}

fn netrom_to_vk2aaa() -> Neighbor {
    let netrom = Some(urf::netrom::wire::NeighborSettings::default());
    Neighbor { netrom, ..Neighbor::direct(vk2aaa()) }
}

fn sabm_from_vk2aaa(station: &Station) {
    let sabm = urf::ax25::codec::Frame::command_u(
        id("NJ7P-1"),
        id("VK2AAA"),
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    station.switch.route_frame(VHF, &sabm.encode());
}

fn new_links(station: &Station) -> Vec<switch::LinkKey> {
    std::iter::from_fn(|| station.management.try_recv().ok())
        .filter_map(|command| match command {
            switch::Command::NewLink(born) => Some(born.key),
            _ => None,
        })
        .collect()
}

fn answered_dm(station: &Station) -> bool {
    std::iter::from_fn(|| station.wire.recv_timeout(Duration::from_secs(1)).ok()).any(|raw| {
        urf::ax25::codec::Frame::parse(&raw).is_ok_and(|frame| {
            matches!(
                frame.control(),
                urf_protocol::ax25::ControlField::U {
                    kind: urf_protocol::ax25::UnnumberedKind::Dm,
                    ..
                }
            )
        })
    })
}

#[test]
fn the_router_places_its_neighbors_links_when_the_ports_are_started() {
    let station = waiting_station();
    station.stack.add_neighbor(netrom_to_vk2aaa()).expect("the node does NET/ROM");
    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(new_links(&station), []);

    assert_eq!(station.stack.start_ports(), Step::Taken);
    let placed = testkit::polled(Duration::from_secs(5), || new_links(&station).pop());
    let to_vk2aaa = switch::LinkKey { port: VHF, remote: id("VK2AAA"), local: id("NJ7P-1") };
    assert_eq!(placed, Some(to_vk2aaa));
    assert_eq!(station.stack.start_ports(), Step::TakenBefore);
    station.stack.shutdown();
}

#[test]
fn a_router_started_after_the_ports_places_its_neighbors_links_at_once() {
    let station = waiting_station();
    assert_eq!(station.stack.start_ports(), Step::Taken);
    station.stack.add_neighbor(netrom_to_vk2aaa()).expect("the node does NET/ROM");
    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    let placed = testkit::polled(Duration::from_secs(5), || new_links(&station).pop());
    let to_vk2aaa = switch::LinkKey { port: VHF, remote: id("VK2AAA"), local: id("NJ7P-1") };
    assert_eq!(placed, Some(to_vk2aaa));
    station.stack.shutdown();
}

#[test]
fn a_former_neighbor_is_refused_once_the_node_does_no_netrom() {
    let station = station();
    station.stack.add_neighbor(netrom_to_vk2aaa()).expect("the node does NET/ROM");
    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    station.stack.configure(None, answering_on_vhf(None)).expect("configured");
    let _ended_with_the_router = new_links(&station);

    sabm_from_vk2aaa(&station);
    assert_eq!(new_links(&station), [], "no link for a network layer that is not running");
    assert!(answered_dm(&station), "the SABM is refused");
    station.stack.shutdown();
}

fn razors_nodes_from(neighbor: &str) -> switch::FromLink {
    let alias = Alias::new("RAZOR").expect("an alias");
    let nodes = Nodes { alias, entries: vec![] };
    let via = Via { id: id(neighbor), port: VHF };
    switch::FromLink::Broadcast { via, info: nodes.encode().into() }
}

#[test]
fn what_is_tapped_for_a_node_that_is_gone_ends_there_and_the_next_node_reads_none_of_it() {
    let tap = switch::Tap::default();
    let station = waiting_station_tapped(tap.clone(), |_| {});
    station.stack.start_ports();
    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    station.stack.configure(None, answering_on_vhf(None)).expect("configured");
    let (link, session) = session::attach();
    let key = switch::LinkKey::between(VHF, "VK2AAA", "NJ7P-1");
    let data = bytes::Bytes::from_static(b"left behind");
    let tapped = switch::Tapped { key, data, session: Some(session) };
    let _ = tap.sender().try_send(switch::FromLink::Frame(tapped));
    let _ = tap.sender().try_send(razors_nodes_from("VK2AAA"));
    assert!(link.room().is_err(), "the link is told that nobody has its session");

    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    tap.sender().try_send(razors_nodes_from("VK2BBB")).expect("the router is running");
    let router = station.stack.router().expect("running");
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let heard = testkit::polled(Duration::from_secs(5), || {
        let routes = runtime.block_on(router.routes()).expect("the router runs");
        let heard: Vec<station::Id> = routes.destinations.iter().map(|to| to.station).collect();
        heard.contains(&id("VK2BBB")).then_some(heard)
    });
    let heard = heard.expect("the running router reads its tap");
    assert!(!heard.contains(&id("VK2AAA")), "{heard:?}");
    station.stack.shutdown();
}

#[test]
fn a_neighbor_added_to_a_running_router_is_taken_for_netrom_at_once() {
    let station = station();
    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    station.stack.add_neighbor(netrom_to_vk2aaa()).expect("the node does NET/ROM");

    sabm_from_vk2aaa(&station);
    let from_the_node = switch::LinkKey::between(VHF, "VK2AAA", "NJ7P-1");
    assert_eq!(new_links(&station), [from_the_node], "a link for the network layer");
    station.stack.shutdown();
}

#[test]
fn a_port_with_netrom_off_answers_at_its_own_address_and_not_at_the_nodes() {
    let station = station_with_netrom_off_on_vhf();
    let node = NetromNode { id: id(NODE), ..node() };
    station.stack.configure(None, answering_on_vhf(Some(node))).expect("configured");
    assert!(station.switch.answers_to(VHF, id("NJ7P-1")));
    assert!(!station.switch.answers_to(VHF, id(NODE)));
    station.stack.shutdown();
}

#[test]
fn a_neighbor_is_given_no_netrom_settings_on_a_port_with_netrom_off() {
    let station = station_with_netrom_off_on_vhf();
    let refused = station.stack.add_neighbor(netrom_to_vk2aaa());
    assert!(matches!(refused, Err(Refused::NotOffered(_))), "{refused:?}");
    assert_eq!(station.stack.add_neighbor(Neighbor::direct(vk2aaa())), Ok(()));
}

fn call_to_vk2aaa() -> router::Call {
    router::Call {
        called: urf::netrom::wire::Called::Node(id("VK2AAA")),
        from: None,
        user: id("N7LEM"),
        through: None,
        settings: urf::packet::wire::Settings::default(),
    }
}

#[test]
fn a_netrom_neighbors_link_is_placed_from_the_nodes_address_and_not_the_ports() {
    let station = station();
    let node = NetromNode { id: id(NODE), ..node() };
    station.stack.configure(None, answering_on_vhf(Some(node))).expect("configured");
    station.stack.add_neighbor(netrom_to_vk2aaa()).expect("the node does NET/ROM");
    let router = station.stack.router().expect("running");
    let (_circuit, placed) = router.connect(call_to_vk2aaa()).expect("the router runs");
    placed.blocking_recv().expect("answered").expect("placed");
    match station.management.recv_timeout(Duration::from_secs(5)).expect("a command") {
        switch::Command::NewLink(born) => {
            assert_eq!(born.key, switch::LinkKey::between(VHF, "VK2AAA", "NJ7P-9"));
        }
        other => panic!("expected a NewLink, got {other:?}"),
    }
    station.stack.shutdown();
}

#[test]
fn a_configure_that_only_adds_further_addresses_leaves_a_netrom_circuit_up() {
    let station = station();
    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    station.stack.add_neighbor(netrom_to_vk2aaa()).expect("the node does NET/ROM");
    let router = station.stack.router().expect("running");
    let (mut circuit, placed) = router.connect(call_to_vk2aaa()).expect("the router runs");
    placed.blocking_recv().expect("answered").expect("placed");

    let addresses = BTreeSet::from([id("NJ7P-5")]);
    let listed = NetromNode { addresses, ..node() };
    let outcome = station.stack.configure(None, answering_on_vhf(Some(listed.clone()))).unwrap();
    assert_eq!(outcome, Outcome { applied: Applied::Changed(2), netrom_restarted: false });
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    runtime.block_on(router.routes()).expect("the router still runs");
    let ended = |told: session::Received| matches!(told, session::Received::Closed(_));
    assert!(!std::iter::from_fn(|| circuit.try_recv()).any(ended));

    let renamed = NetromNode { alias: Alias::new("OZARK").unwrap(), ..listed };
    let outcome = station.stack.configure(None, answering_on_vhf(Some(renamed))).unwrap();
    assert_eq!(outcome, Outcome { applied: Applied::Changed(3), netrom_restarted: true });
    assert!(std::iter::from_fn(|| circuit.try_recv()).any(ended));
    station.stack.shutdown();
}

#[test]
fn a_configure_that_takes_a_further_address_away_ends_the_netrom_circuits() {
    let station = station();
    let addresses = BTreeSet::from([id("NJ7P-5"), id("NJ7P-6")]);
    let listed = NetromNode { addresses, ..node() };
    station.stack.configure(None, answering_on_vhf(Some(listed))).expect("configured");
    station.stack.add_neighbor(netrom_to_vk2aaa()).expect("the node does NET/ROM");
    let router = station.stack.router().expect("running");
    let (mut circuit, placed) = router.connect(call_to_vk2aaa()).expect("the router runs");
    placed.blocking_recv().expect("answered").expect("placed");

    let fewer = NetromNode { addresses: BTreeSet::from([id("NJ7P-5")]), ..node() };
    let outcome = station.stack.configure(None, answering_on_vhf(Some(fewer))).unwrap();
    assert_eq!(outcome, Outcome { applied: Applied::Changed(2), netrom_restarted: true });
    let last = std::iter::from_fn(|| circuit.try_recv()).last();
    assert_eq!(last, Some(session::Received::Closed(session::Closed::DaemonShutdown)));
    station.stack.shutdown();
}

#[test]
fn a_neighbor_whose_netrom_settings_are_taken_away_is_no_static_route() {
    let station = station();
    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    let quality = Quality::new(90);
    let netrom = Some(urf::netrom::wire::NeighborSettings { quality, inp3: None });
    station.stack.add_neighbor(netrom_to_vk2aaa()).expect("the node does NET/ROM");
    let worth = || {
        let router = station.stack.router().expect("running");
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let known = runtime.block_on(router.routes()).unwrap().neighbors;
        known.iter().map(|n| (n.station, n.quality.get(), n.locked)).collect::<Vec<_>>()
    };
    assert_eq!(worth(), [(id("VK2AAA"), 200, true)], "the port's own quality");
    station.stack.add_neighbor(Neighbor { netrom, ..Neighbor::direct(vk2aaa()) }).unwrap();
    assert_eq!(worth(), [(id("VK2AAA"), 90, true)], "the quality it was given");
    station.stack.add_neighbor(Neighbor::direct(vk2aaa())).unwrap();
    assert!(worth().iter().all(|(_, _, locked)| !locked), "{:?}", worth());
    station.stack.add_neighbor(netrom_to_vk2aaa()).unwrap();
    assert!(worth().iter().any(|(_, _, locked)| *locked));
    station.stack.remove_neighbor(vk2aaa()).unwrap();
    assert!(worth().iter().all(|(_, _, locked)| !locked), "{:?}", worth());
    station.stack.shutdown();
}

#[test]
fn a_port_knows_the_path_and_mode_of_the_neighbors_configured_on_it() {
    use urf::packet::link::{Framing, Mode, Modulation};
    let station = station();
    let il2p = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
    let path = urf::ax25::wire::Path::new(vec![id("K1ABC")]).unwrap();
    let through = Neighbor { via: path.clone(), mode: Some(il2p), ..Neighbor::direct(vk2aaa()) };
    station.stack.add_neighbor(through).unwrap();
    let mac = station.switch.mac(VHF).unwrap();
    let known = || (mac.path_to(id("VK2AAA")), mac.mode_to(Some(id("VK2AAA")), None));
    let default = mac.mode_to(None, None);
    assert_eq!(known(), (path, Some(il2p)));
    station.stack.remove_neighbor(vk2aaa()).unwrap();
    assert_eq!(known(), (urf::ax25::wire::Path::DIRECT, default));
}

fn rose_station() -> Station {
    rose_station_with_its_tap().0
}

fn rose_station_with_its_tap() -> (Station, switch::Tap) {
    rose_station_speaking(BTreeMap::new())
}

fn rose_station_speaking(
    versions: BTreeMap<station::Id, protocol::ax25::Version>,
) -> (Station, switch::Tap) {
    let (wire_tx, wire) = crossbeam_channel::unbounded();
    let mac = port::Mac::for_tests("vhf", id("NJ7P-1"), wire_tx).with_peer_versions(versions);
    let mac = Arc::new(mac);
    let tap = switch::Tap::default();
    let (switch, management) =
        switch::Handle::new(Arc::new(BTreeMap::from([(VHF, mac)])), id("NJ7P"));
    let switch = switch.with_taps(switch::Taps([(Owner::Rose, tap.clone())].into()));
    let stack = Stack::new(switch.clone(), None, Some(rose(tap.clone())), None);
    (Station { stack, switch, wire, management }, tap)
}

fn rose_node() -> Identity {
    rose_node_with(rose::wire::FarEnds::new())
}

fn rose_node_with(far_ends: rose::wire::FarEnds) -> Identity {
    let address = "3100123456".parse::<urf::rose::Address>().expect("an address");
    let node =
        crate::identity::RoseNode { ax25: id("NJ7P-1"), address, coverage: vec![], far_ends };
    Identity { rose: Some(node), ..answering_on_vhf(None) }
}

fn vk2aaa_with(options: NeighborOptions) -> Neighbor {
    Neighbor { options, ..Neighbor::direct(vk2aaa()) }
}

fn long_info_fields() -> NeighborOptions {
    NeighborOptions {
        link: BTreeSet::from([ax25::wire::Workaround::LongInfoFields]),
        ..NeighborOptions::default()
    }
}

fn link_placed_by_rose(station: &Station) -> Option<station::Id> {
    match station.management.recv_timeout(Duration::from_secs(5)) {
        Ok(switch::Command::NewLink(born))
            if matches!(*born.served, switch::Served::Layer3(switch::Owner::Rose, _)) =>
        {
            Some(born.key.remote)
        }
        _ => None,
    }
}

fn rose_has_taken_every_command(station: &Station) {
    let rose = station.stack.rose().expect("ROSE is running");
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    runtime.block_on(rose.neighbors()).expect("ROSE answers");
}

fn route_through(neighbor: &str) -> RoseRoute {
    RoseRoute {
        prefix: "5050000000".parse::<urf::rose::Address>().expect("an address"),
        digits: urf::packet::wire::Bounded::new(4).expect("a mask"),
        neighbor: id(neighbor),
        port: VHF,
    }
}

#[test]
fn a_neighbor_a_rose_route_first_names_has_its_link_placed_by_running_rose() {
    let station = rose_station();
    station.stack.configure(None, rose_node()).expect("configured");
    station.stack.add_neighbor(Neighbor::direct(vk2aaa())).unwrap();
    rose_has_taken_every_command(&station);
    assert_eq!(new_links(&station), [], "no route names it");
    station.stack.add_rose(route_through("VK2AAA")).unwrap();
    assert_eq!(link_placed_by_rose(&station), Some(id("VK2AAA")));
    station.stack.shutdown();
}

#[test]
fn a_neighbor_a_rose_route_names_has_its_link_placed_when_rose_starts() {
    let station = rose_station();
    station.stack.add_neighbor(Neighbor::direct(vk2aaa())).unwrap();
    station.stack.add_rose(route_through("VK2AAA")).unwrap();
    assert_eq!(new_links(&station), [], "ROSE is not running");
    station.stack.configure(None, rose_node()).expect("configured");
    assert_eq!(link_placed_by_rose(&station), Some(id("VK2AAA")));
    station.stack.shutdown();
}

#[test]
fn a_neighbor_no_rose_route_names_has_no_link_placed_whatever_its_options() {
    let station = rose_station();
    station.stack.configure(None, rose_node()).expect("configured");
    station.stack.add_neighbor(vk2aaa_with(long_info_fields())).unwrap();
    station.stack.add_neighbor(Neighbor::direct(Via { id: id("VK2BBB"), port: VHF })).unwrap();
    station.stack.add_rose(route_through("VK2BBB")).unwrap();
    assert_eq!(link_placed_by_rose(&station), Some(id("VK2BBB")));
    rose_has_taken_every_command(&station);
    assert_eq!(new_links(&station), [], "no route names VK2AAA");
    station.stack.shutdown();
}

#[test]
fn a_port_takes_260_octets_only_on_a_link_to_a_neighbor_with_long_info_fields() {
    let station = station();
    let mac = station.switch.mac(VHF).unwrap();
    station.stack.add_neighbor(vk2aaa_with(long_info_fields())).unwrap();
    assert_eq!(mac.least_receive_limit(id("VK2AAA")), 260);
    assert_eq!(mac.least_receive_limit(id("VK2BBB")), 256);
    let others = NeighborOptions {
        link: BTreeSet::from([ax25::wire::Workaround::SegmentUnnegotiated]),
        call: rose::wire::Workaround::iter().collect(),
        no_diagnostics: true,
        dce_when_restarts_cross: true,
        calls_survive_link_reset: true,
    };
    station.stack.add_neighbor(vk2aaa_with(others)).unwrap();
    assert_eq!(mac.least_receive_limit(id("VK2AAA")), 256);
    station.stack.add_neighbor(Neighbor::direct(vk2aaa())).unwrap();
    assert_eq!(mac.least_receive_limit(id("VK2AAA")), 256);
}

struct RoseNeighbor {
    link: session::Attachment,
    tap: switch::Tap,
}

impl RoseNeighbor {
    fn up(link: session::Attachment, tap: switch::Tap) -> Self {
        let effective = session::Effective {
            modulus: urf_protocol::ax25::Modulus::Mod8,
            window: 4,
            n1: 256,
            paclen: 256,
            compression: false,
            largest_packet: 256,
            segments: true,
        };
        let up = session::Received::Connected(session::Established::Ax25(effective));
        link.room().expect("the link is open").expect("room").send(up);
        let vk2aaa = Self { link, tap };
        let Packet { lci, body: PacketBody::RestartRequest { .. } } = vk2aaa.next_heard() else {
            panic!("a RESTART REQUEST");
        };
        vk2aaa.sends(&Packet { lci, body: PacketBody::RestartConfirmation });
        vk2aaa
    }

    fn sends(&self, packet: &Packet) {
        let key = switch::LinkKey { port: VHF, remote: id("VK2AAA"), local: id("NJ7P-1") };
        let tapped = switch::Tapped { key, data: packet.encode().into(), session: None };
        self.tap.sender().try_send(switch::FromLink::Frame(tapped)).expect("ROSE is running");
    }

    fn next_heard(&self) -> Packet {
        let heard = self.link.requests().recv_timeout(Duration::from_secs(5));
        match heard.map(session::Request::from) {
            Ok(session::Request::Data { data, .. }) => Packet::parse(&data).expect("ROSE"),
            other => panic!("a ROSE packet, not {other:?}"),
        }
    }
}

fn dial_5050(station: &Station) -> session::Session {
    let address = |digits: &str| digits.parse::<urf::rose::Address>().expect("an address");
    let from = rose::wire::Station { address: address("3100123456"), ax25: id("NJ7P-1") };
    let dial = rose::wire::Dial {
        destination: address("5050123456"),
        called: Some(id("VK2DOT")),
        via: rose::wire::Digipeaters::DIRECT,
        options: urf::packet::wire::Settings::default(),
        user_data: Default::default(),
    };
    station.stack.rose().expect("ROSE is running").connect(from, dial).expect("a call")
}

fn routed_to_vk2aaa(identity: Identity) -> (Station, RoseNeighbor) {
    let (station, tap) = rose_station_with_its_tap();
    station.stack.configure(None, identity).expect("configured");
    station.stack.add_neighbor(Neighbor::direct(vk2aaa())).unwrap();
    station.stack.add_rose(route_through("VK2AAA")).unwrap();
    let placed = station.management.recv_timeout(Duration::from_secs(5));
    let Ok(switch::Command::NewLink(born)) = placed else { panic!("a link to VK2AAA") };
    let switch::Served::Layer3(switch::Owner::Rose, link) = *born.served else {
        panic!("a link for ROSE")
    };
    (station, RoseNeighbor::up(link, tap))
}

struct Up {
    lci: urf::rose::codec::packet::Lci,
    reader: session::Reader,
    writer: session::Writer,
}

fn call_up(station: &Station, vk2aaa: &RoseNeighbor) -> Up {
    let (reader, writer) = dial_5050(station).split();
    let Packet { lci, body: PacketBody::CallRequest { .. } } = vk2aaa.next_heard() else {
        panic!("a CALL REQUEST");
    };
    vk2aaa.sends(&Packet { lci, body: PacketBody::CallAccepted });
    Up { lci, reader, writer }
}

fn lengths_of_600_octets_sent(call: &Up, vk2aaa: &RoseNeighbor) -> Vec<usize> {
    let message = bytes::Bytes::from(vec![b'w'; 600]);
    call.writer.send(urf_protocol::ax25::Pid::NoLayer3, message).unwrap();
    let mut lengths = Vec::new();
    loop {
        let Packet { lci, body: PacketBody::Data { more, data, .. } } = vk2aaa.next_heard() else {
            panic!("a DATA packet");
        };
        assert_eq!(lci, call.lci);
        lengths.push(data.len());
        if !more {
            return lengths;
        }
    }
}

fn message_per_packet_at_5050() -> rose::wire::FarEnds {
    let address = "5050000000".parse::<urf::rose::Address>().expect("an address");
    let options = BTreeSet::from([rose::wire::Workaround::MessagePerPacket]);
    rose::wire::FarEnds::from([(address.prefix(4), options)])
}

#[test]
fn a_far_ends_options_outlast_the_removal_of_every_route_and_apply_to_a_route_added_after() {
    let (station, vk2aaa) = routed_to_vk2aaa(rose_node_with(message_per_packet_at_5050()));
    let routes = station.stack.routes().rose().to_vec();
    for route in &routes {
        assert_eq!(station.stack.remove_rose(route), Ok(true));
    }
    assert_eq!(station.stack.routes().rose(), &[]);
    station.stack.add_rose(route_through("VK2AAA")).unwrap();
    let call = call_up(&station, &vk2aaa);
    assert_eq!(lengths_of_600_octets_sent(&call, &vk2aaa), [600]);
    station.stack.shutdown();
}

#[test]
fn a_configure_that_gives_a_far_end_an_option_leaves_a_call_that_is_up_without_it() {
    let (station, vk2aaa) = routed_to_vk2aaa(rose_node());
    let before = call_up(&station, &vk2aaa);
    station.stack.configure(None, rose_node_with(message_per_packet_at_5050())).unwrap();
    let after = call_up(&station, &vk2aaa);
    assert_eq!(lengths_of_600_octets_sent(&after, &vk2aaa), [600]);
    assert_eq!(lengths_of_600_octets_sent(&before, &vk2aaa), [253, 253, 94]);
    station.stack.shutdown();
}

#[test]
fn a_configure_that_takes_a_far_ends_option_away_leaves_it_to_a_call_that_is_up() {
    let (station, vk2aaa) = routed_to_vk2aaa(rose_node_with(message_per_packet_at_5050()));
    let before = call_up(&station, &vk2aaa);
    station.stack.configure(None, rose_node()).unwrap();
    let after = call_up(&station, &vk2aaa);
    assert_eq!(lengths_of_600_octets_sent(&after, &vk2aaa), [253, 253, 94]);
    assert_eq!(lengths_of_600_octets_sent(&before, &vk2aaa), [600]);
    station.stack.shutdown();
}

#[test]
fn a_configure_that_changes_more_of_the_rose_node_than_its_far_ends_ends_its_calls() {
    let (station, vk2aaa) = routed_to_vk2aaa(rose_node());
    let mut call = call_up(&station, &vk2aaa);
    let mut identity = rose_node_with(message_per_packet_at_5050());
    let covered = "3100123457".parse::<urf::rose::Address>().expect("an address");
    identity.rose.as_mut().expect("a ROSE node").coverage.push(covered);
    station.stack.configure(None, identity).unwrap();
    let told = std::iter::from_fn(|| call.reader.try_recv().ok().flatten());
    assert_eq!(told.last(), Some(session::Received::Closed(session::Closed::DaemonShutdown)));
    station.stack.shutdown();
}

const NODE: &str = "NJ7P-9";

fn rose_node_at(ax25: &str) -> Identity {
    let mut identity = rose_node();
    identity.rose.as_mut().expect("a ROSE node").ax25 = id(ax25);
    identity
}

struct OnTheAir {
    station: Station,
    management: JoinHandle<()>,
}

impl OnTheAir {
    fn routed_to_vk2aaa() -> Self {
        let v20 = BTreeMap::from([(id("VK2AAA"), protocol::ax25::Version::V20)]);
        let (station, _) = rose_station_speaking(v20);
        let (commands, switch) = (station.management.clone(), station.switch.clone());
        let management = std::thread::spawn(move || switch::run_management(&commands, switch));
        station.stack.add_neighbor(Neighbor::direct(vk2aaa())).unwrap();
        station.stack.add_rose(route_through("VK2AAA")).unwrap();
        station.stack.configure(None, rose_node_at(NODE)).expect("configured");
        Self { station, management }
    }

    fn next_sent(&self) -> Frame {
        let sent = self.station.wire.recv_timeout(Duration::from_secs(5)).expect("a frame");
        Frame::parse(&sent).expect("AX.25")
    }

    fn vk2aaa_sends(&self, frame: &Frame) {
        self.station.switch.route_frame(VHF, &frame.encode());
    }

    fn vk2aaa_sends_rose(&self, ns: u8, nr: u8, packet: &Packet) {
        let (to, from) = (id(NODE), id("VK2AAA"));
        let data = packet.encode().into();
        let i = Frame::command_i(to, from, seq(ns), seq(nr), Poll::NoPoll, Pid::X25Plp, data);
        self.vk2aaa_sends(&i);
    }

    fn next_rose_sent(&self) -> (station::Id, station::Id, Packet) {
        loop {
            let frame = self.next_sent();
            if frame.pid() == Some(Pid::X25Plp) {
                let packet = Packet::parse(frame.info()).expect("ROSE");
                return (*frame.src_id(), *frame.dst_id(), packet);
            }
        }
    }

    fn stop(self) {
        self.station.stack.shutdown();
        self.station.switch.shutdown();
        self.management.join().expect("management exits cleanly");
    }
}

fn seq(n: u8) -> Seq {
    Seq::new(n, Modulus::Mod8).expect("a sequence number")
}

fn sent_to_vk2aaa(from: &str, kind: Unnumbered) -> Frame {
    Frame::command_u(id("VK2AAA"), id(from), kind, Poll::Poll)
}

fn vk2aaa_answers(kind: Unnumbered) -> Frame {
    Frame::response_u(id(NODE), id("VK2AAA"), kind, Final::Final)
}

#[test]
fn a_rose_neighbors_link_is_placed_from_the_rose_nodes_address_and_not_the_ports() {
    let on_the_air = OnTheAir::routed_to_vk2aaa();
    assert_eq!(on_the_air.next_sent(), sent_to_vk2aaa("NJ7P-9", Unnumbered::Sabm));
    on_the_air.stop();
}

#[test]
fn a_call_on_a_link_the_neighbor_placed_to_the_rose_nodes_address_is_taken() {
    let on_the_air = OnTheAir::routed_to_vk2aaa();
    assert_eq!(on_the_air.next_sent(), sent_to_vk2aaa("NJ7P-9", Unnumbered::Sabm));
    on_the_air.vk2aaa_sends(&vk2aaa_answers(Unnumbered::Dm));
    let switch = &on_the_air.station.switch;
    testkit::polled(Duration::from_secs(5), || switch.has_no_links().then_some(()))
        .expect("the refused link goes");

    on_the_air.vk2aaa_sends(&Frame::command_u(
        id("NJ7P-9"),
        id("VK2AAA"),
        Unnumbered::Sabm,
        Poll::Poll,
    ));
    assert_eq!(
        on_the_air.next_sent(),
        Frame::response_u(id("VK2AAA"), id("NJ7P-9"), Unnumbered::Ua, Final::Final)
    );
    let restart = PacketBody::RestartRequest {
        cause: urf::rose::codec::packet::RestartCause::DteOriginated,
        diagnostic: 0,
    };
    let zero = urf::rose::codec::packet::Lci::ZERO;
    on_the_air.vk2aaa_sends_rose(0, 0, &Packet { lci: zero, body: restart });
    let confirmation = Packet { lci: zero, body: PacketBody::RestartConfirmation };
    let from_us = |packet| (id("NJ7P-9"), id("VK2AAA"), packet);
    assert_eq!(on_the_air.next_rose_sent(), from_us(confirmation));

    let address = |digits: &str| digits.parse::<urf::rose::Address>().expect("an address");
    let (_listener, calls) = switch.listeners().open(
        crate::listener::Kind::Rose,
        crate::listener::Address::Rose { address: address("3100123456"), ax25: None },
        crate::listener::Ports::Every,
    );
    let party = |address, call| Party { address, call: Some(id(call)), digis: vec![] };
    let facilities = Facilities {
        called: party(address("3100123456"), "NJ7P-5"),
        calling: party(address("5050123456"), "VK2DOT"),
        rand: None,
        failed: None,
    };
    let request = PacketBody::CallRequest {
        dest: address("3100123456"),
        src: address("5050123456"),
        facilities: facilities.encode().into(),
    };
    let lci = urf::rose::codec::packet::Lci::try_from(1).expect("a channel");
    on_the_air.vk2aaa_sends_rose(1, 1, &Packet { lci, body: request });
    let call = testkit::polled(Duration::from_secs(5), || calls.try_take()).expect("a call");
    let crate::listener::Incoming::Rose { held, .. } = call else { panic!("a ROSE call") };
    let _session = held.answer().blocking_recv().expect("answered").expect("accepted");
    let accepted = Packet { lci, body: PacketBody::CallAccepted };
    assert_eq!(on_the_air.next_rose_sent(), from_us(accepted));
    on_the_air.stop();
}

#[test]
fn a_configure_that_moves_the_rose_node_ends_its_links_and_places_them_from_the_new_address() {
    let on_the_air = OnTheAir::routed_to_vk2aaa();
    assert_eq!(on_the_air.next_sent(), sent_to_vk2aaa("NJ7P-9", Unnumbered::Sabm));
    on_the_air.vk2aaa_sends(&vk2aaa_answers(Unnumbered::Ua));
    assert!(matches!(on_the_air.next_rose_sent().2.body, PacketBody::RestartRequest { .. }));
    let rr = SupervisoryKind::Rr;
    let taken = Frame::response_s(id(NODE), id("VK2AAA"), rr, seq(1), Final::NotFinal);
    on_the_air.vk2aaa_sends(&taken);

    on_the_air.station.stack.configure(None, rose_node_at("NJ7P-8")).expect("configured");
    let mut sent = [on_the_air.next_sent(), on_the_air.next_sent()];
    sent.sort_by_key(|frame| *frame.src_id());
    assert_eq!(
        sent,
        [sent_to_vk2aaa("NJ7P-8", Unnumbered::Sabm), sent_to_vk2aaa("NJ7P-9", Unnumbered::Disc),]
    );
    on_the_air.stop();
}

#[test]
fn a_rose_frame_on_a_link_left_at_the_nodes_old_address_ends_that_link() {
    let on_the_air = OnTheAir::routed_to_vk2aaa();
    assert_eq!(on_the_air.next_sent(), sent_to_vk2aaa("NJ7P-9", Unnumbered::Sabm));
    on_the_air.vk2aaa_sends(&vk2aaa_answers(Unnumbered::Dm));
    let switch = &on_the_air.station.switch;
    testkit::polled(Duration::from_secs(5), || switch.has_no_links().then_some(()))
        .expect("the refused link goes");
    on_the_air.vk2aaa_sends(&Frame::command_u(
        id("NJ7P-9"),
        id("VK2AAA"),
        Unnumbered::Sabm,
        Poll::Poll,
    ));
    assert_eq!(
        on_the_air.next_sent(),
        Frame::response_u(id("VK2AAA"), id("NJ7P-9"), Unnumbered::Ua, Final::Final)
    );

    on_the_air.station.stack.configure(None, rose_node_at("NJ7P-8")).expect("configured");
    assert_eq!(on_the_air.next_sent(), sent_to_vk2aaa("NJ7P-8", Unnumbered::Sabm));
    let restart = PacketBody::RestartRequest {
        cause: urf::rose::codec::packet::RestartCause::DteOriginated,
        diagnostic: 0,
    };
    let zero = urf::rose::codec::packet::Lci::ZERO;
    on_the_air.vk2aaa_sends_rose(0, 0, &Packet { lci: zero, body: restart });
    let answered = testkit::polled(Duration::from_secs(5), || {
        let sent = on_the_air.next_sent();
        (*sent.src_id() == id("NJ7P-9") && !matches!(sent.control(), ControlField::S { .. }))
            .then_some(sent)
    });
    assert_eq!(answered, Some(sent_to_vk2aaa("NJ7P-9", Unnumbered::Disc)));
    on_the_air.stop();
}

fn flexnet_station() -> (Station, switch::Tap) {
    let (wire_tx, wire) = crossbeam_channel::unbounded();
    let mac = Arc::new(port::Mac::for_tests("vhf", id("NJ7P-1"), wire_tx));
    let tap = switch::Tap::default();
    let ports = Arc::new(BTreeMap::from([(VHF, mac)]));
    let (switch, management) = switch::Handle::new(ports, id("NJ7P"));
    let taps = switch::Taps([(Owner::Flexnet, tap.clone())].into());
    let switch = switch.with_taps(taps);
    let stack = Stack::new(switch.clone(), None, None, Some(tap.clone()));
    (Station { stack, switch, wire, management }, tap)
}

fn flexnet_node(lowest: Ssid, role: Role) -> Identity {
    let node = FlexnetNode {
        addresses: Addresses {
            callsign: who("NJ7P"),
            ssids: SsidRange::new(lowest, Ssid::S9).expect("the lowest first"),
        },
        neighbors: vec![FlexnetNeighbor { at: vk2aaa(), role, rules: Rules::Strict }],
    };
    Identity { flexnet: Some(node), ..answering_on_vhf(None) }
}

fn link_placed_by_flexnet(station: &Station) -> Option<switch::LinkKey> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match station.management.recv_deadline(deadline) {
            Ok(switch::Command::NewLink(born))
                if matches!(*born.served, switch::Served::Layer3(switch::Owner::Flexnet, _)) =>
            {
                return Some(born.key);
            }
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

#[test]
fn flexnet_runs_while_the_identity_has_a_flexnet_node_and_calls_its_neighbors_from_its_address() {
    let (station, _tap) = flexnet_station();
    assert!(station.stack.flexnet().is_none());
    station.stack.configure(None, flexnet_node(Ssid::S3, Role::Active)).expect("configured");
    assert!(station.stack.flexnet().is_some());
    let from = |local| switch::LinkKey::between(VHF, "VK2AAA", local);
    assert_eq!(link_placed_by_flexnet(&station), Some(from("NJ7P-3")));
    station.stack.configure(None, flexnet_node(Ssid::S4, Role::Active)).expect("configured");
    assert_eq!(link_placed_by_flexnet(&station), Some(from("NJ7P-4")));
    station.stack.configure(None, answering_on_vhf(None)).expect("configured");
    assert!(station.stack.flexnet().is_none());
    assert!(!station.stack.shutdown());
}

fn sabm_to_flexnet_from(station: &Station, caller: &str) {
    let sabm = Frame::command_u(id("NJ7P-3"), id(caller), Unnumbered::Sabm, Poll::Poll);
    station.switch.route_frame(VHF, &sabm.encode());
}

#[test]
fn a_flexnet_neighbor_is_answered_at_the_flexnet_address_and_any_other_station_is_refused() {
    let (station, _tap) = flexnet_station();
    station.stack.configure(None, flexnet_node(Ssid::S3, Role::Passive)).expect("configured");
    sabm_to_flexnet_from(&station, "VK2AAA");
    assert_eq!(new_links(&station), [switch::LinkKey::between(VHF, "VK2AAA", "NJ7P-3")]);
    sabm_to_flexnet_from(&station, "W1AW");
    assert_eq!(new_links(&station), []);
    assert!(answered_dm(&station));
    station.stack.shutdown();
}

#[test]
fn an_identity_with_no_arngll_address_is_refused_while_a_switch_has_its_spanning_tree_on() {
    let (wire_tx, _wire) = crossbeam_channel::unbounded();
    let mac = port::Mac::for_tests("vhf", id("NJ7P-1"), wire_tx).with_switch("lan");
    let ports = Arc::new(BTreeMap::from([(VHF, Arc::new(mac))]));
    let (switch, _management) = switch::Handle::waiting(ports, id("NJ7P"));
    let tree = crate::config::SpanningTree { priority: 128 };
    let switch = switch.with_switches(
        &BTreeMap::from([("lan".into(), tree)]),
        crate::config::DEFAULT_REMEMBER_LINK,
    );
    let stack = Stack::new(switch, None, None, None);

    let unnamed = answering_on_vhf(None);
    assert_eq!(stack.configure(None, unnamed.clone()), Err(Refused::NoArngllAddress));
    let arngll = Some(urf::arngll::Address::parse("NJ7P").unwrap());
    assert!(stack.configure(None, Identity { arngll, ..unnamed }).is_ok());
}
