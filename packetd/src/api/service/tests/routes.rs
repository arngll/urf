// SPDX-License-Identifier: ISC

use urf::netrom::codec::nodes::{Nodes, NodesEntry};
use urf::netrom::routing::{Destination, Obsolescence, Word};
use urf::netrom::testing::alias;
use urf::netrom::wire::NeighborSettings;
use urf::station::wire::{Loopback, Neighbor, RouteAdd, RouteRemove, Routes};
use urf_protocol::ax25::Seq;

use super::neighbors::direct;
use super::*;
use crate::router;

fn quality(worth: u8) -> Quality {
    Quality::new(worth).unwrap()
}

fn vhf_name() -> port::Name {
    "vhf".parse().unwrap()
}

fn rose_route(prefix: &str, digits: u32, neighbor: &str) -> rose::wire::Route {
    rose::wire::Route {
        prefix: prefix.parse::<X121>().unwrap(),
        digits: Bounded::new(digits).unwrap(),
        neighbor: id(neighbor),
        port: vhf_name(),
    }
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
    async fn adds_route(&self, client: &Client, route: &rose::wire::Route) -> Result<(), Status> {
        self.adds(client, RouteAdd::Rose(route.clone())).await
    }

    async fn adds(&self, client: &Client, route: RouteAdd) -> Result<(), Status> {
        self.service.route_add(from(client, route.into())).await.map(|_| ())
    }

    async fn removes_route(&self, client: &Client, route: RouteRemove) -> Result<(), Status> {
        self.service.route_remove(from(client, route.into())).await.map(|_| ())
    }

    pub(super) async fn routes(&self, client: &Client) -> Routes {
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

    station.removes_route(&client, RouteRemove::Rose(first.clone())).await.unwrap();
    assert_eq!(station.routes(&client).await.rose, [second]);
    let refused = station.removes_route(&client, RouteRemove::Rose(first)).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::RouteNotFound);
}

#[tokio::test]
async fn a_rose_route_added_again_is_listed_once_in_its_place() {
    let station = station_with(false, true);
    let client = station.registered().await;
    for neighbor in ["W1AW", "K1ABC"] {
        station.adds_neighbor(&client, direct(neighbor)).await.unwrap();
    }
    let first = rose_route("3100000000", 4, "W1AW");
    let alternate = rose_route("3100000000", 4, "K1ABC");
    let past_the_mask = rose_route("3100999999", 4, "W1AW");
    for route in [&first, &alternate, &past_the_mask] {
        station.adds_route(&client, route).await.unwrap();
    }
    assert_eq!(station.routes(&client).await.rose, [first, alternate.clone()]);
    station.removes_route(&client, RouteRemove::Rose(past_the_mask)).await.unwrap();
    assert_eq!(station.routes(&client).await.rose, [alternate]);
}

fn named_node(ax25: &str, address: &str) -> rose::wire::NamedNode {
    rose::wire::NamedNode { ax25: id(ax25), address: address.parse::<X121>().unwrap() }
}

#[tokio::test]
async fn a_named_rose_node_is_listed_until_it_is_removed() {
    let station = station_with(false, true);
    let client = station.registered().await;
    let ten = named_node("F6BVP-10", "2080175526");
    let eight = named_node("F6BVP-8", "2080175520");
    for node in [ten, eight] {
        station.adds(&client, RouteAdd::RoseNode(node)).await.unwrap();
    }
    let expected = Routes { rose_nodes: vec![ten, eight], ..Routes::default() };
    assert_eq!(station.routes(&client).await, expected);

    let elsewhere = named_node("F6BVP-10", "2080175520");
    let refused = station.removes_route(&client, RouteRemove::RoseNode(elsewhere)).await;
    let refused = refused.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::RouteNotFound);
    assert_eq!(refused.message(), "there is no ROSE node F6BVP-10 at 2080175520");
    station.removes_route(&client, RouteRemove::RoseNode(ten)).await.unwrap();
    assert_eq!(station.routes(&client).await.rose_nodes, [eight]);
}

#[tokio::test]
async fn a_station_that_does_no_rose_is_given_no_named_rose_node() {
    let station = station();
    let client = station.registered().await;
    let node = named_node("F6BVP-10", "2080175526");
    let refused = station.adds(&client, RouteAdd::RoseNode(node)).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::ProtocolNotOffered);
    let refused = station.removes_route(&client, RouteRemove::RoseNode(node)).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::ProtocolNotOffered);
}

#[tokio::test]
async fn a_route_names_a_port_there_is_and_a_protocol_the_station_does() {
    let station = station();
    let client = station.registered().await;
    station.adds_neighbor(&client, direct("W1AW")).await.unwrap();
    let route = rose_route("3100000000", 4, "W1AW");
    let refused = station.adds_route(&client, &route).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::ProtocolNotOffered);
    for removed in [RouteRemove::Rose(route.clone()), RouteRemove::Forget(id("N7LEM"))] {
        let refused = station.removes_route(&client, removed).await.unwrap_err();
        assert_eq!(reason(&refused), ErrorReason::ProtocolNotOffered);
    }
    let mut on_hf = route.clone();
    on_hf.port = "hf".parse::<port::Name>().unwrap();
    let refused = station.adds_route(&client, &on_hf).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::NoSuchPort);
    assert_eq!(refused.message(), "rose.port: there is no port hf");
    let absent = station.service.route_add(from(&client, v1::RouteAddRequest::default()));
    assert_eq!(reason(&absent.await.unwrap_err()), ErrorReason::Malformed);
}

#[tokio::test]
async fn a_learned_node_is_forgotten_until_a_broadcast_names_it_again_and_a_neighbor_is_not() {
    let station = station_with(true, true);
    let client = station.registered().await;
    let early = RouteRemove::Forget(id("N7LEM"));
    let refused = station.removes_route(&client, early).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::RouteNotFound, "NET/ROM has not started");
    station.configure(&client, identity(), None).await.unwrap();
    let settings = NeighborSettings { quality: Some(quality(200)), inp3: None };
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
        word: router::Word::Inp3 { hops: 2, time: Duration::from_millis(1500) },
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
    station.configure(&client, further(&["KZ2X-8"]), None).await.unwrap();
    let on_vhf = ax25::wire::Name::new(id("KZ2X-7").into(), vec![vhf_name()]);
    let asked = Bind::<Ax25> { name: on_vhf.clone(), backlog: None, answer_time: None };
    let bound = station.bind_ax25(&client, asked).await.unwrap();
    station.bind_netrom(&client, "KZ2X-8", &["CHAT"]).await.unwrap();
    let at =
        rose::wire::Station { address: "2043651001".parse::<X121>().unwrap(), ax25: id("KZ2X") };
    let asked = Bind::<Rose> { name: rose::wire::Name::new(at), backlog: None, answer_time: None };
    station.bind(&client, v1::bind_request::Protocol::Rose(asked.into())).await.unwrap();

    let advertise =
        vec![netrom::wire::Advertisement { alias: alias("CHAT"), quality: quality(200) }];
    let chat = Loopback::Netrom(netrom::wire::Name::Station { id: id("KZ2X-8"), advertise });
    let reader = station.registered().await;
    let expected = Routes {
        loopback: vec![
            Loopback::Ax25(on_vhf),
            chat.clone(),
            Loopback::Rose(rose::wire::Name::new(at)),
        ],
        ..Routes::default()
    };
    assert_eq!(station.routes(&reader).await, expected);
    station.close_ax25(&client, &bound.endpoint).await.unwrap();
    assert_eq!(
        station.routes(&reader).await.loopback,
        [chat, Loopback::Rose(rose::wire::Name::new(at))]
    );
}

impl Station {
    pub(super) async fn is_joined_to_db0fhn(&self, client: &Client) {
        let db0fhn = flexnet::wire::Neighbor { port: vhf_name(), passive: true, relaxed: false };
        let node =
            flexnet::wire::Node { neighbors: [(id("DB0FHN"), db0fhn)].into(), ..flexnet_node() };
        let identity = station_wire::Identity { flexnet: Some(node), ..Default::default() };
        self.configure(client, identity, None).await.unwrap();
        self.hears(&sabm("DB0FHN", "NJ7P-3"));
        self.greets_db0fhn().await;
        self.hears_from_db0fhn(0, b"0?   \r");
    }

    async fn greets_db0fhn(&self) {
        let is_hello = |frame: &Frame| {
            frame.pid() == Some(Pid::FlexNet) && frame.info().as_ref() == b"08   \r"
        };
        let greeted = async {
            while !self.vhf.try_iter().any(|sent| is_hello(&Frame::parse(&sent).unwrap())) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(SOON, greeted).await.expect("our hello");
    }

    pub(super) fn hears_from_db0fhn(&self, ns: u8, message: &'static [u8]) {
        let [ns, nr] = [ns, 0].map(|n| Seq::new(n, Modulus::Mod8).unwrap());
        let (to, from) = (id("NJ7P-3"), id("DB0FHN"));
        self.hears(&Frame::command_i(to, from, ns, nr, Poll::NoPoll, Pid::FlexNet, message.into()));
    }
}

#[tokio::test]
async fn the_flexnet_destinations_are_listed_with_their_range_cost_and_neighbor() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    assert_eq!(station.routes(&client).await.flexnet, []);
    station.is_joined_to_db0fhn(&client).await;
    station.hears_from_db0fhn(1, b"3HB9AJ 45450 VK2DOT07123 \r");
    station.hears_from_db0fhn(2, b"3VK2DOT07150 \r");

    let through_db0fhn = |call, (lowest, highest), cost, held_down| flexnet::wire::Destination {
        addresses: flexnet::Addresses {
            callsign: id(call).callsign(),
            ssids: SsidRange::new(lowest, highest).unwrap(),
        },
        cost: std::num::NonZeroU32::new(cost).unwrap(),
        neighbor: id("DB0FHN"),
        port: vhf_name(),
        held_down,
    };
    let expected = [
        through_db0fhn("HB9AJ", (Ssid::S4, Ssid::S5), 450, false),
        through_db0fhn("VK2DOT", (Ssid::S0, Ssid::S7), 150, true),
    ];
    let listed = async {
        while station.routes(&client).await.flexnet != expected {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(SOON, listed).await.expect("the destinations DB0FHN announced");
}
