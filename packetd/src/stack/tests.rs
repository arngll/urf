// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use urf::types::netrom::Alias;
use urf::types::netrom::routing::Quality;

use super::*;
use crate::identity::{NetromNode, PortIdentity};
use urf::types::station::testing::id;

const VHF: port::Num = match port::Num::new(1) {
    Some(id) => id,
    None => panic!("a port"),
};

struct Station {
    stack: Stack,
    switch: switch::Handle,
    wire: crossbeam_channel::Receiver<Bytes>,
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
            obsolescence_init: 6,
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
    let port = PortIdentity { callsign: Some(id("NJ7P-1")), digipeat: Vec::new() };
    Identity { netrom, ports: BTreeMap::from([(VHF, port)]), ..Identity::default() }
}

fn node() -> NetromNode {
    NetromNode { callsign: id("NJ7P-1"), alias: Alias::BLANK }
}

fn route_to_vk2aaa() -> StaticRoute {
    StaticRoute {
        neighbor: id("VK2AAA"),
        port: VHF,
        quality: Quality::new(200).expect("a quality"),
        inp3: false,
    }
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
    station.stack.add_netrom(route_to_vk2aaa()).expect("the node does NET/ROM");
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
    station.stack.add_netrom(route_to_vk2aaa()).expect("the node does NET/ROM");

    sabm_from_vk2aaa(&station);
    assert_eq!(new_links(&station), 1, "a link for the network layer");
    station.stack.shutdown();
}
