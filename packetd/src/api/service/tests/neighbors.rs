// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::time::Instant;

use protocol::ax25::Lesson;
use urf::ax25::wire::Opening;
use urf::netrom::wire::NeighborSettings;
use urf::packet::link::Reception;
use urf::station::wire::{Conditions, Neighbor, NeighborOptions, NeighborRemove, NeighborStatus};

use super::*;

const IL2P: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };

fn port_named(name: &str) -> port::Name {
    name.parse().unwrap()
}

pub(super) fn direct(call: &str) -> Neighbor {
    Neighbor {
        port: port_named("vhf"),
        address: id(call),
        via: Via::DIRECT,
        mode: None,
        netrom: None,
        max_calls: None,
        options: NeighborOptions::default(),
    }
}

impl Station {
    pub(super) async fn adds_neighbor(
        &self,
        client: &Client,
        neighbor: Neighbor,
    ) -> Result<(), Status> {
        let request = v1::NeighborAddRequest { neighbor: Some(neighbor.into()) };
        self.service.neighbor_add(from(client, request)).await.map(|_| ())
    }

    async fn removes_neighbor(&self, client: &Client, call: &str) -> Result<(), Status> {
        let named = NeighborRemove { port: port_named("vhf"), address: id(call) };
        self.service.neighbor_remove(from(client, named.into())).await.map(|_| ())
    }
}

#[tokio::test]
async fn a_call_to_a_neighbor_goes_by_its_port_and_path_and_in_the_next_hops_mode() {
    let station = station();
    let client = station.registered().await;
    let dial = || ax25::wire::Dial { port: None, ..to_w1aw() };
    let nowhere = station.dial_ax25(&client, "KZ2X-7", dial()).await.unwrap();
    drop(nowhere);
    assert!(station.vhf.try_recv().is_err(), "there is no route to it");

    station.switch.modem_lists(VHF, vec![IL2P]);
    let via = Via::new(vec![id("K1ABC")]).unwrap();
    station.adds_neighbor(&client, Neighbor { via, ..direct("W1AW") }).await.unwrap();
    let relay = Neighbor { mode: Some(IL2P), ..direct("K1ABC") };
    station.adds_neighbor(&client, relay).await.unwrap();
    let _dialed = station.dial_ax25(&client, "KZ2X-7", dial()).await.unwrap();
    let sent = station.on_the_air().await;
    let frame = urf::ax25::codec::Addressed::parse(&sent).unwrap();
    let hops: Vec<_> = frame.path().hops().collect();
    assert_eq!((*frame.dst_id(), hops), (id("W1AW"), vec![(id("K1ABC"), false)]));
    assert_eq!(sent.mode, Some(IL2P));
}

#[tokio::test]
async fn a_neighbor_names_a_port_there_is_a_mode_it_offers_and_a_protocol_the_station_does() {
    let station = station();
    let client = station.registered().await;
    let refusals = [
        (Neighbor { port: port_named("hf"), ..direct("W1AW") }, ErrorReason::NoSuchPort),
        (Neighbor { port: port::Name::local(), ..direct("W1AW") }, ErrorReason::NoSuchPort),
        (Neighbor { mode: Some(IL2P), ..direct("W1AW") }, ErrorReason::ModeNotOffered),
        (
            Neighbor { netrom: Some(NeighborSettings::default()), ..direct("W1AW") },
            ErrorReason::ProtocolNotOffered,
        ),
    ];
    for (neighbor, why) in refusals {
        let refused = station.adds_neighbor(&client, neighbor).await.unwrap_err();
        assert_eq!(reason(&refused), why);
    }
    let absent = from(&client, v1::NeighborAddRequest { neighbor: None });
    let refused = station.service.neighbor_add(absent).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::Malformed);
    let refused = station.removes_neighbor(&client, "W1AW").await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NeighborNotFound, "none of them was kept");
}

#[tokio::test]
async fn a_neighbor_a_rose_route_names_is_not_removed() {
    let station = station_with(false, true);
    let client = station.registered().await;
    station.adds_neighbor(&client, direct("W1AW")).await.unwrap();
    let route = crate::identity::RoseRoute {
        prefix: "3100000000".parse::<urf::rose::Address>().unwrap(),
        digits: urf::packet::wire::Bounded::new(4).unwrap(),
        neighbor: id("W1AW"),
        port: VHF,
    };
    station.stack.add_rose(route.clone()).unwrap();
    let refused = station.removes_neighbor(&client, "W1AW").await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NeighborInUse);
    assert_eq!(refused.message(), "ROSE still uses the neighbor W1AW");
    station.stack.remove_rose(&route).unwrap();
    station.removes_neighbor(&client, "W1AW").await.unwrap();
}

#[tokio::test]
async fn a_neighbor_the_flexnet_node_names_is_not_removed() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    let vhf = "vhf".parse::<port::Name>().unwrap();
    let w1aw = flexnet::wire::Neighbor { port: vhf, passive: true, relaxed: false };
    let node = flexnet::wire::Node { neighbors: [(id("W1AW"), w1aw)].into(), ..flexnet_node() };
    let identity = station_wire::Identity { flexnet: Some(node), ..Default::default() };
    station.configure(&client, identity, None).await.unwrap();
    let refused = station.removes_neighbor(&client, "W1AW").await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NeighborNotFound);

    station.adds_neighbor(&client, direct("W1AW")).await.unwrap();
    let refused = station.removes_neighbor(&client, "W1AW").await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NeighborInUse);
    assert_eq!(refused.message(), "FlexNet still uses the neighbor W1AW");
    station.configure(&client, Default::default(), None).await.unwrap();
    station.removes_neighbor(&client, "W1AW").await.unwrap();
}

#[tokio::test]
async fn a_neighbor_a_rose_route_names_is_listed_with_its_rose_state_and_another_without() {
    let station = station_with(false, true);
    let client = station.registered().await;
    let rose_alone = station_wire::Identity { netrom: None, arngll: None, ..identity() };
    station.configure(&client, rose_alone, None).await.unwrap();
    for call in ["K1ABC", "W1AW"] {
        station.adds_neighbor(&client, direct(call)).await.unwrap();
    }
    let route = crate::identity::RoseRoute {
        prefix: "3100000000".parse::<urf::rose::Address>().unwrap(),
        digits: urf::packet::wire::Bounded::new(4).unwrap(),
        neighbor: id("W1AW"),
        port: VHF,
    };
    station.stack.add_rose(route).unwrap();
    let not_restarted = rose::wire::NeighborState {
        restarted: false,
        role: rose::wire::Role::Dte,
        restart_again_in: None,
        out_of_order_for: None,
        calls: 0,
    };
    let expected = [
        unobserved(direct("K1ABC")),
        NeighborStatus { rose: Some(not_restarted), ..unobserved(direct("W1AW")) },
    ];
    let mut listed = station.neighbors(&client).await;
    for status in &mut listed {
        (status.frames_sent, status.bytes_sent) = (0, 0);
    }
    assert_eq!(listed, expected);
}

#[tokio::test]
async fn a_neighbor_is_listed_with_its_options() {
    let station = station();
    let client = station.registered().await;
    let options = NeighborOptions {
        link: BTreeSet::from([ax25::wire::Workaround::LongInfoFields]),
        call: BTreeSet::from([rose::wire::Workaround::LongDataPackets]),
        no_diagnostics: true,
        dce_when_restarts_cross: true,
        calls_survive_link_reset: true,
    };
    let optioned = Neighbor { options, ..direct("W1AW") };
    station.adds_neighbor(&client, optioned.clone()).await.unwrap();
    assert_eq!(station.neighbors(&client).await, [unobserved(optioned)]);
    station.adds_neighbor(&client, direct("W1AW")).await.unwrap();
    assert_eq!(station.neighbors(&client).await, [unobserved(direct("W1AW"))]);
}

#[tokio::test]
async fn a_neighbor_is_listed_with_its_channel_limit_and_its_port_has_it() {
    let station = station();
    let client = station.registered().await;
    let limit = urf::rose::MaxCalls::try_from(254).ok();
    let limited = Neighbor { max_calls: limit, ..direct("W1AW") };
    station.adds_neighbor(&client, limited.clone()).await.unwrap();
    assert_eq!(station.neighbors(&client).await, [unobserved(limited)]);
    let vhf = station.switch.mac(VHF).unwrap();
    assert_eq!(vhf.max_calls(id("W1AW")), limit);
    station.adds_neighbor(&client, direct("W1AW")).await.unwrap();
    assert_eq!(vhf.max_calls(id("W1AW")), None);
}

#[tokio::test]
async fn a_station_is_a_neighbor_on_two_ports_with_its_own_settings_on_each() {
    let station = station();
    let client = station.registered().await;
    let through = |relay: &str| Via::new(vec![id(relay)]).unwrap();
    let on_vhf = Neighbor { via: through("K1ABC"), ..direct("W1AW") };
    let on_uhf = Neighbor { port: port_named("uhf"), via: through("K2ABC"), ..direct("W1AW") };
    station.adds_neighbor(&client, on_vhf).await.unwrap();
    station.adds_neighbor(&client, on_uhf).await.unwrap();
    let path = |port| station.switch.mac(port).unwrap().path_to(id("W1AW"));
    assert_eq!((path(VHF), path(UHF)), (through("K1ABC"), through("K2ABC")));
    station.removes_neighbor(&client, "W1AW").await.unwrap();
    assert_eq!((path(VHF), path(UHF)), (Via::DIRECT, through("K2ABC")));
}

fn cq(from: &str, through: &[(&str, bool)]) -> Bytes {
    let mut frame = Frame::ui(id("CQ"), id(from), &[], Pid::NoLayer3, b"hello");
    let hops: Vec<_> = through.iter().map(|&(hop, repeated)| (id(hop), repeated)).collect();
    frame.along(&hops);
    frame.encode()
}

impl Station {
    async fn neighbors(&self, client: &Client) -> Vec<NeighborStatus> {
        let reply = self.service.neighbor_stat(from(client, v1::NeighborStatRequest {})).await;
        let listed = reply.unwrap().into_inner().neighbors.into_iter();
        listed.map(|status| status.try_into().unwrap()).collect()
    }

    fn hears_well(&self, frame: &Bytes) {
        let reception = Reception {
            mode: Some(IL2P),
            level: 0.5,
            noise_floor: 0.1,
            snr_db: 14.0,
            corrected: Some(2),
        };
        self.switch.route_frame_at(VHF, frame, Some(reception), Instant::now());
    }
}

fn unobserved(neighbor: Neighbor) -> NeighborStatus {
    NeighborStatus {
        neighbor,
        configured: true,
        heard_in: None,
        last_heard: None,
        frames_sent: 0,
        frames_received: 0,
        bytes_sent: 0,
        bytes_received: 0,
        conditions: None,
        quality: None,
        rose: None,
        opening: None,
    }
}

#[tokio::test]
async fn a_neighbor_is_listed_with_how_its_ports_switch_remembers_its_links_to_open() {
    for (remembered, listed) in [
        (protocol::ax25::Opening::V20, Opening::V20),
        (protocol::ax25::Opening::V20Plus, Opening::V20Plus),
        (protocol::ax25::Opening::V22Minus, Opening::V22Minus),
        (protocol::ax25::Opening::V22, Opening::V22),
    ] {
        let station = station();
        let client = station.registered().await;
        let on_uhf = Neighbor { port: port_named("uhf"), ..direct("W1AW") };
        for neighbor in [direct("W1AW"), on_uhf.clone()] {
            station.adds_neighbor(&client, neighbor).await.unwrap();
        }
        station.switch.remember(VHF, id("W1AW"), Lesson::Negotiated(remembered), Instant::now());
        let expected = [
            NeighborStatus { opening: Some(listed), ..unobserved(direct("W1AW")) },
            unobserved(on_uhf),
        ];
        assert_eq!(station.neighbors(&client).await, expected);
    }
}

#[tokio::test]
async fn the_neighbor_table_is_the_stations_configured_and_heard_with_what_was_observed_of_each() {
    let station = station_with(true, true);
    let client = station.registered().await;
    station.configure(&client, identity(), None).await.unwrap();
    let settings = NeighborSettings { quality: Quality::new(150), inp3: None };
    let via = Via::new(vec![id("K1ABC")]).unwrap();
    let relayed = Neighbor { via, netrom: Some(settings), ..direct("N7LEM") };
    let on_uhf = Neighbor { port: port_named("uhf"), ..direct("W1AW") };
    for neighbor in [&relayed, &on_uhf] {
        station.adds_neighbor(&client, neighbor.clone()).await.unwrap();
    }
    let called = async || {
        station.vhf.try_iter().for_each(|leaving| station.gives_the_modem(&leaving));
        let listed = station.neighbors(&client).await;
        listed
            .iter()
            .any(|status| status.neighbor == relayed && status.frames_sent == 1)
            .then_some(())
    };
    station.until("the router calls the neighbor its route names", called).await;

    let before = jiff::Timestamp::now();
    station.hears_well(&cq("W1AW", &[]));
    station.hears_well(&cq("N7LEM", &[("K1ABC", true)]));
    station.hears_well(&cq("W7AAA", &[("NJ7P", true)]));
    station.hears_well(&cq("W7AAA", &[("WIDE1", true)]));
    let reply = Frame::ui(id("N7LEM"), id("NJ7P"), &[id("K1ABC")], Pid::NoLayer3, b"hi");
    station.switch.transmit_on_port(VHF, &reply, None);
    let cq_from_us = Frame::ui(id("CQ"), id("NJ7P"), &[], Pid::NoLayer3, b"hello");
    station.switch.transmit_on_port(VHF, &cq_from_us, None);
    station.vhf.try_iter().for_each(|leaving| station.gives_the_modem(&leaving));

    let mut listed = station.neighbors(&client).await;
    for status in &mut listed {
        let heard = status.last_heard.take();
        assert_eq!(heard.is_some(), status.frames_received > 0);
        assert!(heard.is_none_or(|at| at.as_second() >= before.as_second()));
        if let Some(conditions) = &mut status.conditions {
            conditions.over = Duration::ZERO;
        }
    }
    let conditions = Conditions {
        over: Duration::ZERO,
        frames: 1,
        level: 0.5,
        snr_db: 14.0,
        corrected: 2,
        retransmissions: 0,
    };
    let heard = |call, bytes_received| NeighborStatus {
        configured: false,
        heard_in: Some(IL2P),
        frames_received: 1,
        bytes_received,
        conditions: Some(conditions),
        ..unobserved(direct(call))
    };
    let expected = [
        NeighborStatus { frames_sent: 1, bytes_sent: 25, ..heard("K1ABC", 28) },
        NeighborStatus {
            frames_sent: 2,
            bytes_sent: 78,
            frames_received: 1,
            bytes_received: 28,
            quality: Some(150),
            rose: None,
            ..unobserved(relayed)
        },
        heard("W1AW", 21),
        unobserved(on_uhf),
    ];
    assert_eq!(listed, expected);
}
