// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use protocol::netrom::inp3::TargetTime;
use urf::codec::netrom::nodes::{Nodes, NodesEntry};
use urf::types::netrom::routing::{Destination, Obsolescence, Word};
use urf::wire::netrom::NeighborSettings;
use urf::wire::station::{Loopback, Neighbor, RouteRemove, Routes};

use super::neighbors::direct;
use super::*;
use crate::router;

fn quality(worth: u8) -> Quality {
    Quality::new(worth).unwrap()
}

fn alias(name: &str) -> Alias {
    Alias::new(name).unwrap()
}

fn vhf_name() -> port::Name {
    port::Name::parse("vhf").unwrap()
}

fn rose_route(prefix: &str, digits: u32, neighbor: &str) -> rose::RouteEntry {
    let route = rose::Route {
        prefix: X121::parse_str(prefix).unwrap(),
        digits: Bounded::new(digits).unwrap(),
        neighbor: id(neighbor),
        port: vhf_name(),
    };
    route.into()
}

fn nodes_from(node: &str) -> Frame {
    let salem = NodesEntry {
        destination: id("N7LEM"),
        alias: alias("SALEM"),
        best_neighbor: id("W7AAA"),
        quality: Some(quality(100)),
    };
    let nodes = Nodes { alias: alias("GATE"), entries: vec![salem] }.encode();
    Frame::ui(id("NODES"), id(node), &[], Pid::NetRom, &nodes)
}

fn learned(station: &str, alias: Alias, worth: u8) -> Destination {
    Destination {
        station: id(station),
        aliases: vec![alias],
        neighbor: id("W1AW"),
        quality: quality(worth),
        word: Word::Netrom { obsolescence: Obsolescence::count(6).unwrap() },
        port: vhf_name(),
    }
}

impl Station {
    async fn adds_route(&self, client: &Client, route: &rose::RouteEntry) -> Result<(), Status> {
        let request = v1::RouteAddRequest { rose: Some(route.clone().into()) };
        self.service.route_add(from(client, request)).await.map(|_| ())
    }

    async fn removes_route(&self, client: &Client, route: RouteRemove) -> Result<(), Status> {
        self.service.route_remove(from(client, route.into())).await.map(|_| ())
    }

    async fn routes(&self, client: &Client) -> Routes {
        let reply = self.service.route_stat(from(client, v1::RouteStatRequest {})).await;
        reply.unwrap().into_inner().try_into().unwrap()
    }
}

#[tokio::test]
async fn rose_routes_go_through_configured_neighbors_and_are_kept_in_the_order_added() {
    let station = station_with(false, true);
    let client = station.registered().await;
    let [first, second] = ["W1AW", "K1ABC"].map(|by| rose_route("3100000000", 4, by));
    let refused = station.adds_route(&client, &first).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NeighborNotFound);
    for neighbor in ["W1AW", "K1ABC"] {
        station.adds_neighbor(&client, direct(neighbor)).await.unwrap();
    }
    for route in [&first, &second, &first] {
        station.adds_route(&client, route).await.unwrap();
    }
    assert_eq!(station.routes(&client).await.rose, [first.clone(), second.clone()]);

    station.removes_route(&client, RouteRemove::Rose(first.route.clone())).await.unwrap();
    assert_eq!(station.routes(&client).await.rose, [second]);
    let refused = station.removes_route(&client, RouteRemove::Rose(first.route)).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::RouteNotFound);
}

#[tokio::test]
async fn a_rose_route_added_again_is_listed_once_with_its_new_options_and_removed_whatever_they_are()
 {
    let station = station_with(false, true);
    let client = station.registered().await;
    for neighbor in ["W1AW", "K1ABC"] {
        station.adds_neighbor(&client, direct(neighbor)).await.unwrap();
    }
    let plain = rose_route("3100000000", 4, "W1AW");
    let alternate = rose_route("3100000000", 4, "K1ABC");
    let options =
        BTreeSet::from([rose::Workaround::LongDataPackets, rose::Workaround::MessagePerPacket]);
    let optioned = rose::RouteEntry { options, ..plain.clone() };
    for route in [&plain, &alternate, &optioned] {
        station.adds_route(&client, route).await.unwrap();
    }
    assert_eq!(station.routes(&client).await.rose, [optioned, alternate.clone()]);
    station.removes_route(&client, RouteRemove::Rose(plain.route)).await.unwrap();
    assert_eq!(station.routes(&client).await.rose, [alternate]);
}

#[tokio::test]
async fn a_route_names_a_port_there_is_and_a_protocol_the_station_does() {
    let station = station();
    let client = station.registered().await;
    station.adds_neighbor(&client, direct("W1AW")).await.unwrap();
    let route = rose_route("3100000000", 4, "W1AW");
    let refused = station.adds_route(&client, &route).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::ProtocolNotOffered);
    for removed in [RouteRemove::Rose(route.route.clone()), RouteRemove::Forget(id("N7LEM"))] {
        let refused = station.removes_route(&client, removed).await.unwrap_err();
        assert_eq!(reason(&refused), ErrorReason::ProtocolNotOffered);
    }
    let mut on_hf = route.clone();
    on_hf.route.port = port::Name::parse("hf").unwrap();
    let refused = station.adds_route(&client, &on_hf).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NoSuchPort);
    assert_eq!(refused.message(), "rose.port: there is no port hf");
    let absent = station.service.route_add(from(&client, v1::RouteAddRequest { rose: None }));
    assert_eq!(reason(&absent.await.unwrap_err()), ErrorReason::Malformed);

    let unknown = Request::new(v1::RouteAddRequest { rose: Some(route.clone().into()) });
    let refused = station.service.route_add(unknown).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NotRegistered);
    let unknown = Request::new(RouteRemove::Rose(route.route).into());
    let refused = station.service.route_remove(unknown).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NotRegistered);
    let unknown = Request::new(v1::RouteStatRequest {});
    let refused = station.service.route_stat(unknown).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NotRegistered);
}

#[tokio::test]
async fn a_learned_node_is_forgotten_until_a_broadcast_names_it_again_and_a_neighbor_is_not() {
    let station = station_with(true, true);
    let client = station.registered().await;
    let early = RouteRemove::Forget(id("N7LEM"));
    let refused = station.removes_route(&client, early).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::RouteNotFound, "NET/ROM has not started");
    station.configure(&client, identity(), None).await.unwrap();
    let settings = NeighborSettings { quality: Some(quality(200)), inp3: false };
    let gate = Neighbor { netrom: Some(settings), ..direct("W1AW") };
    station.adds_neighbor(&client, gate).await.unwrap();

    let salem = learned("N7LEM", alias("SALEM"), 78);
    let configured = Destination {
        word: Word::Netrom { obsolescence: Obsolescence::Locked },
        ..learned("W1AW", alias("GATE"), 200)
    };
    for _ in 0..2 {
        station.hears(&nodes_from("W1AW"));
        let known = tokio::time::timeout(SOON, async {
            loop {
                let known = station.routes(&client).await.destinations;
                if known.iter().any(|known| known.station == id("N7LEM")) {
                    return known;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        let known = known.await.unwrap();
        let of_salem: Vec<_> = known.iter().filter(|known| known.station == id("N7LEM")).collect();
        assert_eq!(of_salem, [&salem]);
        station.removes_route(&client, RouteRemove::Forget(id("N7LEM"))).await.unwrap();
        let left = station.routes(&client).await.destinations;
        assert_eq!(left, std::slice::from_ref(&configured));
    }
    for kept in ["N7LEM", "W1AW"] {
        let refused = station.removes_route(&client, RouteRemove::Forget(id(kept))).await;
        assert_eq!(reason(&refused.unwrap_err()), ErrorReason::RouteNotFound);
    }
}

#[tokio::test]
async fn a_route_is_told_by_its_hops_and_time_when_inp3_measured_it() {
    let station = station();
    let known = router::Destination {
        station: id("N7LEM"),
        aliases: vec![],
        neighbor: id("W1AW"),
        port: VHF,
        quality: quality(78),
        word: router::Word::Inp3 { hops: 2, time: TargetTime::new(150) },
    };
    let expected = Destination {
        aliases: vec![],
        word: Word::Inp3 { hops: 2, rtt: Duration::from_millis(1500) },
        ..learned("N7LEM", alias("SALEM"), 78)
    };
    assert_eq!(station.service.destination(&known), Some(expected));
}

#[tokio::test]
async fn each_bound_name_has_a_loopback_route_until_it_is_closed() {
    let station = station_with(true, true);
    let client = station.registered().await;
    let on_vhf = ax25::Name::new(id("KZ2X-7").into(), vec![vhf_name()]);
    let asked = Bind::<Ax25> { name: on_vhf.clone(), backlog: None, answer_time: None };
    let bound = station.bind_ax25(&client, asked).await.unwrap();
    station.bind_netrom(&client, "KZ2X-8", &["CHAT"]).await.unwrap();
    let at = rose::Station { address: X121::parse_str("2043651001").unwrap(), ax25: id("KZ2X") };
    let asked = Bind::<Rose> { name: rose::Name::new(at), backlog: None, answer_time: None };
    station.bind(&client, v1::bind_request::Protocol::Rose(asked.into())).await.unwrap();

    let advertise = vec![netrom::Advertisement { alias: alias("CHAT"), quality: quality(200) }];
    let chat = Loopback::Netrom(netrom::Name::Station { id: id("KZ2X-8"), advertise });
    let reader = station.registered().await;
    let expected = Routes {
        destinations: vec![],
        rose: vec![],
        loopback: vec![Loopback::Ax25(on_vhf), chat.clone(), Loopback::Rose(rose::Name::new(at))],
    };
    assert_eq!(station.routes(&reader).await, expected);
    station.close_ax25(&client, &bound.endpoint).await.unwrap();
    assert_eq!(station.routes(&reader).await.loopback, [chat, Loopback::Rose(rose::Name::new(at))]);
}
