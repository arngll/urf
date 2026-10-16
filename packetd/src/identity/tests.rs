// SPDX-License-Identifier: ISC

use super::*;

fn id(call: &str) -> station::Id {
    station::Id::try_from(call).unwrap()
}

fn node(call: &str) -> Identity {
    Identity {
        netrom: Some(NetromNode { callsign: id(call), alias: Alias::BLANK }),
        ..Identity::default()
    }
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
    let vhf = port::Id::num(1);
    let hf = port::Id::num(2);
    let mut identity = node("N7LEM-1");
    identity
        .ports
        .insert(vhf, PortIdentity { callsign: Some(id("N7LEM")), digipeat: vec![id("WIDE1-1")] });
    assert_eq!(
        identity.answers_on(vhf),
        port::Answers { callsign: Some(id("N7LEM")), digipeat: vec![id("WIDE1-1")], hamaddr: None }
    );
    assert_eq!(identity.answers_on(hf).callsign, Some(id("N7LEM-1")));
    assert_eq!(Identity::default().answers_on(hf), port::Answers::default());
}

fn route(call: &str, quality: u8, inp3: bool) -> StaticRoute {
    StaticRoute {
        neighbor: id(call),
        port: port::Id::num(1),
        quality: Quality::new(quality).unwrap(),
        inp3,
    }
}

#[test]
fn a_netrom_route_added_again_takes_its_new_quality_and_is_not_doubled() {
    let mut routes = Routes::default();
    routes.add_netrom(route("VK2DOT", 100, false));
    routes.add_netrom(route("VK2DOT", 200, true));
    assert_eq!(routes.netrom(), &[route("VK2DOT", 200, true)]);
    assert!(routes.remove_netrom(route("VK2DOT", 1, false).via()));
    assert!(!routes.remove_netrom(route("VK2DOT", 1, false).via()));
}

#[test]
fn rose_routes_keep_the_order_they_were_added_in() {
    let rose = |neighbor: &str| RoseRoute {
        prefix: Address::parse_str("3100000000").unwrap(),
        mask: Mask::new(4).unwrap(),
        neighbor: id(neighbor),
        port: port::Id::num(1),
    };
    let mut routes = Routes::default();
    routes.add_rose(rose("K2ABC-7"));
    routes.add_rose(rose("W1AW-7"));
    routes.add_rose(rose("K2ABC-7"));
    assert_eq!(routes.rose(), &[rose("K2ABC-7"), rose("W1AW-7")]);
    assert!(routes.remove_rose(&rose("K2ABC-7")));
    assert_eq!(routes.rose(), &[rose("W1AW-7")]);
}
