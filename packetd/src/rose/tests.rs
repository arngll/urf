// SPDX-License-Identifier: MIT

use protocol::rose::facility::Failed;

use super::{Cause, Lci, Packet, PacketBody, RoseAddress, refused_here, station};

/// A ROSE thread for this node at `address`, with no neighbors.
fn rose_at(address: &str) -> (super::Rose, crate::switch::Handle) {
    let node = station::Id::try_from("NJ7P-3").expect("a station");
    let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
    let switch = crate::switch::Handle::new(
        std::sync::Arc::new(std::collections::BTreeMap::new()),
        node,
        mgmt_tx,
    );
    let (_tap_tx, tap) = crossbeam_channel::unbounded();
    let (_commands_tx, commands) = crossbeam_channel::unbounded();
    let setup = super::Setup {
        switch: switch.clone(),
        address: RoseAddress::parse_str(address).expect("an address"),
        node,
        routes: protocol::rose::route::Routes::default(),
        params: protocol::rose::state::Params::default(),
        max_calls: protocol::rose::neighbor::MaxCalls::LINUX,
        tap,
    };
    (super::Rose::new(setup, commands), switch)
}

/// A call to this node's own address is served here.
///
/// It used to go to `routes.neighbors_for`, which either found no
/// route or sent the call out to come straight back.
#[test]
fn a_call_to_our_own_address_is_served_over_the_loopback() {
    let here = "2043651001";
    let (mut rose, switch) = rose_at(here);
    let (_listener, calls) = switch.listeners().register(
        crate::listener::Kind::Rose,
        crate::listener::Address::X121(RoseAddress::parse_str(here).expect("an address")),
        crate::listener::Ports::Every,
        std::num::NonZeroUsize::new(4).unwrap(),
    );

    let (attachment, mut caller) = crate::session::attach();
    let user = station::Id::try_from("N7LEM").expect("a station");
    rose.connect(
        RoseAddress::parse_str(here).expect("an address"),
        user,
        station::Id::try_from("NJ7P-3").expect("a station"),
        attachment,
    );

    let crate::listener::Incoming::Rose { port, called, .. } = calls
        .try_take()
        .expect("offered to the listener for our address")
    else {
        panic!("a ROSE call over the loopback is a Rose");
    };
    assert_eq!(port, crate::port::LOCAL, "it arrived on the loopback");
    assert_eq!(called, RoseAddress::parse_str(here).expect("an address"));

    // And the caller is connected, not refused.
    let connected = testkit::polled(std::time::Duration::from_secs(5), || caller.try_recv())
        .expect("nothing was said");
    assert_eq!(connected, crate::session::Received::Connected);
}

/// A node that refuses a call says where it failed: itself.  A
/// caller told only the cause learns nothing about how far the call
/// got.
#[test]
fn a_refusal_says_the_call_failed_at_this_node() {
    let at = Failed {
        call: station::Id::try_from("NJ7P-3").expect("a station"),
        address: RoseAddress::parse_str("2043651001").expect("an address"),
    };
    let packet = refused_here(
        Lci::try_from(9).expect("a channel"),
        Cause::NotObtainable,
        &at,
    );
    let PacketBody::ClearRequest {
        cause,
        diagnostic,
        facilities,
    } = &packet.body
    else {
        panic!("a clear, got {:?}", packet.body);
    };
    assert_eq!(*cause, Cause::NotObtainable);
    assert_eq!(*diagnostic, 0);
    assert_eq!(Failed::parse(facilities), Ok(Some(at)));

    // And it survives the wire.
    let there = Packet::parse(&packet.encode()).expect("our own packet");
    assert_eq!(there, packet);
}
