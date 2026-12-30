// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use urf::netrom::wire::Inp3Settings;
use urf::station::testing::{id, who};
use urf::station::{Ssid, SsidRange};

use super::*;

impl Neighbor {
    pub(crate) fn direct(at: Via<port::Num>) -> Self {
        Self {
            at,
            via: Path::DIRECT,
            mode: None,
            netrom: None,
            max_calls: None,
            options: NeighborOptions::default(),
        }
    }
}

fn node(call: &str) -> Identity {
    Identity {
        netrom: Some(NetromNode { id: id(call), alias: Alias::BLANK, addresses: BTreeSet::new() }),
        ..Identity::default()
    }
}

#[test]
fn a_netrom_node_only_gains_addresses_when_it_loses_none_and_nothing_else_differs() {
    let node = NetromNode {
        id: id("N7LEM"),
        alias: Alias::BLANK,
        addresses: BTreeSet::from([id("N7LEM-5")]),
    };
    let both = BTreeSet::from([id("N7LEM-5"), id("N7LEM-6")]);
    let listed = NetromNode { addresses: both, ..node.clone() };
    assert!(listed.only_gains_addresses_on(&node));
    assert!(!node.only_gains_addresses_on(&listed));
    let other = NetromNode { addresses: BTreeSet::from([id("N7LEM-6")]), ..node.clone() };
    assert!(!other.only_gains_addresses_on(&node));
    let moved = NetromNode { id: id("N7LEM-1"), ..listed.clone() };
    assert!(!moved.only_gains_addresses_on(&node));
    let renamed = NetromNode { alias: Alias::new("SALEM").unwrap(), ..listed };
    assert!(!renamed.only_gains_addresses_on(&node));
}

#[test]
fn a_rose_nodes_addresses_are_its_own_and_those_it_covers() {
    let address = |digits: &str| digits.parse::<Address>().unwrap();
    let node = RoseNode {
        ax25: id("N7LEM-1"),
        address: address("3100123456"),
        coverage: vec![address("3100123457")],
        far_ends: FarEnds::new(),
    };
    let addresses = node.all_addresses();
    assert_eq!(addresses.node(), address("3100123456"));
    assert!(addresses.contains(address("3100123456")));
    assert!(addresses.contains(address("3100123457")));
    assert!(!addresses.contains(address("3100123458")));
}

#[test]
fn the_first_identity_is_generation_one() {
    let mut configured = Configured::default();
    assert_eq!(configured.configure(None, node("N7LEM")), Ok(Applied::Changed(1)));
    assert_eq!(configured.identity(), &node("N7LEM"));
}

#[test]
fn the_same_identity_again_changes_nothing() {
    let mut configured = Configured::default();
    configured.configure(None, node("N7LEM")).unwrap();
    assert_eq!(configured.configure(None, node("N7LEM")), Ok(Applied::Unchanged(1)));
}

#[test]
fn a_configure_that_expected_another_generation_is_refused() {
    let mut configured = Configured::default();
    configured.configure(None, node("N7LEM")).unwrap();
    configured.configure(None, node("NJ7P")).unwrap();
    assert_eq!(configured.configure(Some(1), node("VK2DOT")), Err(Changed { generation: 2 }));
    assert_eq!(configured.identity(), &node("NJ7P"));
}

#[test]
fn a_configure_that_expected_the_generation_in_force_replaces_it() {
    let mut configured = Configured::default();
    configured.configure(None, node("N7LEM")).unwrap();
    assert_eq!(configured.configure(Some(1), node("NJ7P")), Ok(Applied::Changed(2)));
}

#[test]
fn a_port_answers_as_its_own_callsign_else_the_nodes_else_none() {
    let vhf = port::num(1);
    let hf = port::num(2);
    let mut identity = node("N7LEM-1");
    identity
        .ports
        .insert(vhf, PortIdentity { address: Some(id("N7LEM")), digipeat: vec![id("WIDE1-1")] });
    assert_eq!(
        identity.answers_on(vhf),
        port::Answers {
            address: Some(id("N7LEM")),
            layer3: [(Owner::Netrom, id("N7LEM-1"))].into(),
            digipeat: vec![id("WIDE1-1")],
            flexnet: None,
            hamaddr: None
        }
    );
    assert_eq!(identity.answers_on(hf).address, Some(id("N7LEM-1")));
    assert_eq!(Identity::default().answers_on(hf), port::Answers::default());
}

#[test]
fn every_port_answers_at_the_rose_nodes_link_address_beside_its_own() {
    let vhf = port::num(1);
    let hf = port::num(2);
    let own = PortIdentity { address: Some(id("KZ2X-1")), digipeat: vec![id("RELAY")] };
    let identity = Identity {
        rose: Some(RoseNode {
            ax25: id("KZ2X-9"),
            address: "3100123456".parse::<Address>().unwrap(),
            coverage: vec![],
            far_ends: FarEnds::new(),
        }),
        ports: BTreeMap::from([(vhf, own)]),
        ..Identity::default()
    };
    assert_eq!(
        identity.answers_on(vhf),
        port::Answers {
            address: Some(id("KZ2X-1")),
            layer3: [(Owner::Rose, id("KZ2X-9"))].into(),
            digipeat: vec![id("RELAY")],
            flexnet: None,
            hamaddr: None
        }
    );
    assert_eq!(
        identity.answers_on(hf),
        port::Answers {
            address: Some(id("KZ2X-9")),
            layer3: [(Owner::Rose, id("KZ2X-9"))].into(),
            digipeat: vec![],
            flexnet: None,
            hamaddr: None
        }
    );
}

#[test]
fn every_port_answers_at_the_flexnet_nodes_lowest_address_and_knows_its_range() {
    let own = PortIdentity { address: Some(id("KZ2X-1")), digipeat: vec![] };
    let range = flexnet::Addresses {
        callsign: who("KZ2X"),
        ssids: SsidRange::new(Ssid::S3, Ssid::S9).expect("the lowest first"),
    };
    let identity = Identity {
        flexnet: Some(FlexnetNode { addresses: range, neighbors: vec![] }),
        ports: BTreeMap::from([(port::num(1), own)]),
        ..Identity::default()
    };
    let answers = |address| port::Answers {
        address: Some(id(address)),
        layer3: [(Owner::Flexnet, id("KZ2X-3"))].into(),
        flexnet: Some(range),
        ..port::Answers::default()
    };
    assert_eq!(identity.answers_on(port::num(1)), answers("KZ2X-1"));
    assert_eq!(identity.answers_on(port::num(2)), answers("KZ2X-3"));
}

fn at(call: &str) -> Via<port::Num> {
    Via { id: id(call), port: port::num(1) }
}

fn rose(neighbor: &str) -> RoseRoute {
    RoseRoute {
        prefix: "3100000000".parse::<Address>().unwrap(),
        digits: urf::packet::wire::Bounded::new(4).unwrap(),
        neighbor: id(neighbor),
        port: port::num(1),
    }
}

fn with_neighbors(calls: &[&str]) -> Routes {
    let mut routes = Routes::default();
    for call in calls {
        routes.add_neighbor(Neighbor::direct(at(call)));
    }
    routes
}

#[test]
fn a_neighbor_added_again_takes_its_new_settings_and_is_not_doubled() {
    let netrom = |quality, inp3: bool| {
        let inp3 = inp3.then(Inp3Settings::default);
        let netrom = Some(NeighborSettings { quality: Quality::new(quality), inp3 });
        Neighbor { netrom, ..Neighbor::direct(at("VK2DOT")) }
    };
    let mut routes = Routes::default();
    assert_eq!(routes.add_neighbor(netrom(100, false)), None);
    assert_eq!(routes.add_neighbor(netrom(200, true)), Some(netrom(100, false)));
    let elsewhere = Via { port: port::num(2), ..at("VK2DOT") };
    assert_eq!(routes.add_neighbor(Neighbor::direct(elsewhere)), None);
    assert_eq!(routes.neighbors().count(), 2);
    let (quality, inp3) = (Quality::new(200), Some(Inp3Settings::default()));
    let route = StaticRoute { neighbor: id("VK2DOT"), port: port::num(1), quality, inp3 };
    assert_eq!(routes.static_routes(), [route]);
    let nameless = Identity::default();
    assert_eq!(routes.remove_neighbor(at("VK2DOT"), &nameless), Ok(netrom(200, true)));
    assert_eq!(routes.remove_neighbor(at("VK2DOT"), &nameless), Err(NotRemoved::Unknown));
}

#[test]
fn a_rose_route_goes_by_a_configured_neighbor_which_stays_while_a_route_names_it() {
    let mut routes = Routes::default();
    assert_eq!(routes.add_rose(rose("K2ABC-7")), Err(UnknownNeighbor));
    routes.add_neighbor(Neighbor::direct(at("K2ABC-7")));
    assert_eq!(routes.add_rose(rose("K2ABC-7")), Ok(()));
    let nameless = Identity::default();
    let refused = routes.remove_neighbor(at("K2ABC-7"), &nameless);
    assert_eq!(refused, Err(NotRemoved::InUse(Owner::Rose)));
    assert!(routes.remove_rose(&rose("K2ABC-7")));
    assert!(routes.remove_neighbor(at("K2ABC-7"), &nameless).is_ok());
}

#[test]
fn rose_routes_keep_the_order_they_were_added_in() {
    let mut routes = with_neighbors(&["K2ABC-7", "W1AW-7"]);
    for call in ["K2ABC-7", "W1AW-7", "K2ABC-7"] {
        routes.add_rose(rose(call)).unwrap();
    }
    assert_eq!(routes.rose(), &[rose("K2ABC-7"), rose("W1AW-7")]);
    assert!(routes.remove_rose(&rose("K2ABC-7")));
    assert_eq!(routes.rose(), &[rose("W1AW-7")]);
}

fn named(ax25: &str, address: &str) -> NamedNode {
    NamedNode { ax25: id(ax25), address: address.parse::<Address>().unwrap() }
}

#[test]
fn named_rose_nodes_need_no_neighbor_and_keep_the_order_they_were_added_in() {
    let mut routes = Routes::default();
    let [ten, eight] = [named("F6BVP-10", "2080175526"), named("F6BVP-8", "2080175520")];
    for node in [&ten, &eight, &ten] {
        routes.add_rose_node(*node);
    }
    assert_eq!(routes.rose_nodes(), &[ten, eight]);
    assert!(routes.remove_rose_node(&ten));
    assert!(!routes.remove_rose_node(&ten));
    assert_eq!(routes.rose_nodes(), &[eight]);
}

#[test]
fn a_rose_node_named_again_at_another_address_is_moved_there() {
    let mut routes = Routes::default();
    let [there, other, moved] = [
        named("F6BVP-10", "2080175526"),
        named("F6BVP-8", "2080175526"),
        named("F6BVP-10", "2080175520"),
    ];
    for node in [&there, &other, &moved] {
        routes.add_rose_node(*node);
    }
    assert_eq!(routes.rose_nodes(), &[moved, other]);
    assert!(!routes.remove_rose_node(&there));
}

#[test]
fn rose_routes_that_differ_only_past_the_mask_are_one() {
    let mut routes = with_neighbors(&["K2ABC-7"]);
    let past_the_mask =
        RoseRoute { prefix: "3100999999".parse::<Address>().unwrap(), ..rose("K2ABC-7") };
    routes.add_rose(rose("K2ABC-7")).unwrap();
    routes.add_rose(past_the_mask.clone()).unwrap();
    assert_eq!(routes.rose(), &[rose("K2ABC-7")]);
    assert!(routes.remove_rose(&past_the_mask));
    assert_eq!(routes.rose(), &[]);
}
