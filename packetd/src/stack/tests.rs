// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use strum::IntoEnumIterator;
use urf::codec::rose::packet::{Packet, PacketBody};
use urf::types::netrom::Alias;
use urf::types::netrom::routing::Quality;

use urf::types::station::testing::id;
use urf::wire::station::NeighborOptions;
use urf::wire::{ax25, rose};

use super::*;
use crate::identity::{NetromNode, PortIdentity};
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

pub(crate) fn netrom(tap: crossbeam_channel::Receiver<switch::Tapped>) -> Netrom {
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

pub(crate) fn rose(tap: crossbeam_channel::Receiver<switch::Tapped>) -> Rose {
    let config = RoseConfig {
        params: protocol::rose::state::Params::default(),
        max_calls: protocol::rose::neighbor::MaxCalls::LINUX,
        out_of_order: Duration::from_secs(60),
        user_port: None,
    };
    Rose { config, tap, users: crossbeam_channel::never(), random: || 0 }
}

fn station() -> Station {
    let (management_tx, management) = crossbeam_channel::unbounded();
    let (wire_tx, wire) = crossbeam_channel::unbounded();
    let mac = Arc::new(port::Mac::for_tests("vhf", id("NJ7P-1"), wire_tx));
    let (tap_tx, tap) = crossbeam_channel::bounded(1024);
    let switch =
        switch::Handle::new(Arc::new(BTreeMap::from([(VHF, mac)])), id("NJ7P"), management_tx)
            .with_taps(switch::Taps { netrom: Some(tap_tx), rose: None });
    let netrom = netrom(tap);
    Station { stack: Stack::new(switch.clone(), Some(netrom), None), switch, wire, management }
}

fn answering_on_vhf(netrom: Option<NetromNode>) -> Identity {
    let port = PortIdentity { address: Some(id("NJ7P-1")), digipeat: Vec::new() };
    Identity { netrom, ports: BTreeMap::from([(VHF, port)]), ..Identity::default() }
}

fn node() -> NetromNode {
    NetromNode { address: id("NJ7P-1"), alias: Alias::BLANK }
}

fn vk2aaa() -> Via<port::Num> {
    Via { id: id("VK2AAA"), port: VHF }
}

fn netrom_to_vk2aaa() -> Neighbor {
    let netrom = Some(urf::wire::netrom::NeighborSettings::default());
    Neighbor { netrom, ..Neighbor::direct(vk2aaa()) }
}

fn sabm_from_vk2aaa(station: &Station) {
    let sabm = protocol::ax25::Frame::command_u(
        id("NJ7P-1"),
        id("VK2AAA"),
        protocol::ax25::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    station.switch.route_frame(VHF, &sabm.encode());
}

fn new_links(station: &Station) -> usize {
    std::iter::from_fn(|| station.management.try_recv().ok())
        .filter(|command| matches!(command, switch::Command::NewLink(_)))
        .count()
}

fn answered_dm(station: &Station) -> bool {
    std::iter::from_fn(|| station.wire.recv_timeout(Duration::from_secs(1)).ok()).any(|raw| {
        protocol::ax25::Frame::parse(&raw).is_ok_and(|frame| {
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
fn a_former_neighbor_is_refused_once_the_node_does_no_netrom() {
    let station = station();
    station.stack.add_neighbor(netrom_to_vk2aaa()).expect("the node does NET/ROM");
    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    station.stack.configure(None, answering_on_vhf(None)).expect("configured");

    sabm_from_vk2aaa(&station);
    assert_eq!(new_links(&station), 0, "no link for a network layer that is not running");
    assert!(answered_dm(&station), "the SABM is refused");
    station.stack.shutdown();
}

#[test]
fn a_neighbor_added_to_a_running_router_is_taken_for_netrom_at_once() {
    let station = station();
    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    station.stack.add_neighbor(netrom_to_vk2aaa()).expect("the node does NET/ROM");

    sabm_from_vk2aaa(&station);
    assert_eq!(new_links(&station), 1, "a link for the network layer");
    station.stack.shutdown();
}

#[test]
fn a_neighbor_whose_netrom_settings_are_taken_away_is_no_static_route() {
    let station = station();
    station.stack.configure(None, answering_on_vhf(Some(node()))).expect("configured");
    let quality = Quality::new(90);
    let netrom = Some(urf::wire::netrom::NeighborSettings { quality, inp3: false });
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
    use urf::wire::link::{Framing, Mode, Modulation};
    let station = station();
    let il2p = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
    let path = urf::wire::ax25::Path::new(vec![id("K1ABC")]).unwrap();
    let through = Neighbor { via: path.clone(), mode: Some(il2p), ..Neighbor::direct(vk2aaa()) };
    station.stack.add_neighbor(through).unwrap();
    let mac = station.switch.mac(VHF).unwrap();
    let known = || (mac.path_to(id("VK2AAA")), mac.mode_to(Some(id("VK2AAA")), None));
    let default = mac.mode_to(None, None);
    assert_eq!(known(), (path, Some(il2p)));
    station.stack.remove_neighbor(vk2aaa()).unwrap();
    assert_eq!(known(), (urf::wire::ax25::Path::DIRECT, default));
}

fn rose_station() -> Station {
    rose_station_with_its_tap().0
}

fn rose_station_with_its_tap() -> (Station, crossbeam_channel::Sender<switch::Tapped>) {
    let (management_tx, management) = crossbeam_channel::unbounded();
    let (wire_tx, wire) = crossbeam_channel::unbounded();
    let mac = Arc::new(port::Mac::for_tests("vhf", id("NJ7P-1"), wire_tx));
    let (tap_tx, tap) = crossbeam_channel::bounded(1024);
    let switch =
        switch::Handle::new(Arc::new(BTreeMap::from([(VHF, mac)])), id("NJ7P"), management_tx)
            .with_taps(switch::Taps { netrom: None, rose: Some(tap_tx.clone()) });
    let stack = Stack::new(switch.clone(), None, Some(rose(tap)));
    (Station { stack, switch, wire, management }, tap_tx)
}

fn rose_node() -> Identity {
    let address = urf::types::rose::Address::parse_str("3100123456").expect("an address");
    let node = crate::identity::RoseNode {
        ax25: id("NJ7P-1"),
        address,
        coverage: vec![],
        far_ends: Default::default(),
    };
    Identity { rose: Some(node), ..answering_on_vhf(None) }
}

fn vk2aaa_with(options: NeighborOptions) -> Neighbor {
    Neighbor { options, ..Neighbor::direct(vk2aaa()) }
}

fn long_info_fields() -> NeighborOptions {
    NeighborOptions {
        link: BTreeSet::from([ax25::Workaround::LongInfoFields]),
        ..NeighborOptions::default()
    }
}

fn link_placed_by_rose(station: &Station) -> Option<station::Id> {
    match station.management.recv_timeout(Duration::from_secs(5)) {
        Ok(switch::Command::NewLink(born)) if matches!(born.served, switch::Served::Rose(_)) => {
            Some(born.key.remote)
        }
        _ => None,
    }
}

fn route_through(neighbor: &str) -> RoseRouteEntry {
    let route = RoseRoute {
        prefix: urf::types::rose::Address::parse_str("5050000000").expect("an address"),
        mask: protocol::rose::route::Mask::new(4).expect("a mask"),
        neighbor: id(neighbor),
        port: VHF,
    };
    RoseRouteEntry { route, options: BTreeSet::new() }
}

#[test]
fn a_neighbor_a_rose_route_first_names_has_its_link_placed_by_running_rose() {
    let station = rose_station();
    station.stack.configure(None, rose_node()).expect("configured");
    station.stack.add_neighbor(Neighbor::direct(vk2aaa())).unwrap();
    assert_eq!(new_links(&station), 0, "no route names it");
    station.stack.add_rose(route_through("VK2AAA")).unwrap();
    assert_eq!(link_placed_by_rose(&station), Some(id("VK2AAA")));
    station.stack.shutdown();
}

#[test]
fn a_neighbor_a_rose_route_names_has_its_link_placed_when_rose_starts() {
    let station = rose_station();
    station.stack.add_neighbor(Neighbor::direct(vk2aaa())).unwrap();
    station.stack.add_rose(route_through("VK2AAA")).unwrap();
    assert_eq!(new_links(&station), 0, "ROSE is not running");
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
        link: BTreeSet::from([ax25::Workaround::SegmentUnnegotiated]),
        call: rose::Workaround::iter().collect(),
    };
    station.stack.add_neighbor(vk2aaa_with(others)).unwrap();
    assert_eq!(mac.least_receive_limit(id("VK2AAA")), 256);
    station.stack.add_neighbor(Neighbor::direct(vk2aaa())).unwrap();
    assert_eq!(mac.least_receive_limit(id("VK2AAA")), 256);
}

struct RoseNeighbor {
    link: session::Attachment,
    tap: crossbeam_channel::Sender<switch::Tapped>,
}

impl RoseNeighbor {
    fn up(link: session::Attachment, tap: crossbeam_channel::Sender<switch::Tapped>) -> Self {
        let effective = session::Effective {
            modulus: urf_protocol::ax25::Modulus::Mod8,
            window: 4,
            n1: 256,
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
        self.tap.send(tapped).expect("ROSE is running");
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
    let address = |digits| urf::types::rose::Address::parse_str(digits).expect("an address");
    let from = rose::Station { address: address("3100123456"), ax25: id("NJ7P-1") };
    let dial = rose::Dial {
        destination: address("5050123456"),
        called: Some(id("VK2DOT")),
        via: rose::Path::DIRECT,
        options: urf::wire::Settings::default(),
        user_data: Default::default(),
    };
    station.stack.rose().expect("ROSE is running").connect(from, dial).expect("a call")
}

#[test]
fn a_rose_route_added_again_with_other_options_gives_them_to_the_next_call() {
    let (station, tap) = rose_station_with_its_tap();
    station.stack.configure(None, rose_node()).expect("configured");
    station.stack.add_neighbor(Neighbor::direct(vk2aaa())).unwrap();
    let plain = route_through("VK2AAA");
    station.stack.add_rose(plain.clone()).unwrap();
    let Ok(switch::Command::NewLink(born)) =
        station.management.recv_timeout(Duration::from_secs(5))
    else {
        panic!("a link to VK2AAA");
    };
    let switch::Served::Rose(link) = born.served else { panic!("a link for ROSE") };
    let vk2aaa = RoseNeighbor::up(link, tap);
    let options = BTreeSet::from([rose::Workaround::MessagePerPacket]);
    station.stack.add_rose(RoseRouteEntry { options, ..plain }).unwrap();
    let (_reader, writer) = dial_5050(&station).split();
    let Packet { lci, body: PacketBody::CallRequest { .. } } = vk2aaa.next_heard() else {
        panic!("a CALL REQUEST");
    };
    vk2aaa.sends(&Packet { lci, body: PacketBody::CallAccepted });
    let message = bytes::Bytes::from(vec![b'w'; 600]);
    writer.send(urf_protocol::ax25::Pid::NoLayer3, message.clone()).unwrap();
    let PacketBody::Data { more, data, .. } = vk2aaa.next_heard().body else {
        panic!("a DATA packet");
    };
    assert_eq!((data, more), (message, false));
    station.stack.shutdown();
}
