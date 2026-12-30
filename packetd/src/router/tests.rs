// SPDX-License-Identifier: ISC

use super::*;
use crate::api::rings;
use crate::identity::StaticRoute;
use crate::served::Thread as _;
use crate::switch::CameUp;
use protocol::netrom::routing::Hop;
use urf::netrom::wire::{Inp3Settings, NegativeLimit};
use urf::packet::calls::{Cause, Netrom};
use urf::station::testing::id;

fn test_mac(
    name: &str,
    max_info_len: u16,
) -> (std::sync::Arc<port::Mac>, crossbeam_channel::Receiver<crate::port::Leaving>) {
    test_mac_with_paclen(name, max_info_len, max_info_len)
}

fn test_mac_with_paclen(
    name: &str,
    max_info_len: u16,
    paclen: u16,
) -> (std::sync::Arc<port::Mac>, crossbeam_channel::Receiver<crate::port::Leaving>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let params = protocol::ax25::state::NegotiatedParams::from(protocol::ax25::state::Configured {
        max_info_len: std::num::NonZeroU16::new(max_info_len).expect("a frame holds something"),
        ..Default::default()
    });
    let mac = port::Mac::for_tests(name, id("NJ7P-1"), tx).with_params(params).with_paclen(paclen);
    (std::sync::Arc::new(mac), rx)
}

/// A router whose two ports hold 60 and 500 bytes of information,
/// with NET/ROM told 236, and four neighbors on the small port so
/// that what it has to say will not fit one frame.
fn test_router() -> (Router, port::Num, port::Num, crossbeam_channel::Receiver<crate::port::Leaving>)
{
    test_router_holding(400)
}

/// [`test_router`], with room for `max_destinations`.
fn test_router_holding(
    max_destinations: u16,
) -> (Router, port::Num, port::Num, crossbeam_channel::Receiver<crate::port::Leaving>) {
    test_router_with(|config, _| {
        config.max_destinations =
            std::num::NonZeroU16::new(max_destinations).expect("room for one");
    })
}

fn test_router_with(
    configure: impl FnOnce(&mut NetromConfig, &mut Vec<StaticRoute>),
) -> (Router, port::Num, port::Num, crossbeam_channel::Receiver<crate::port::Leaving>) {
    let Commanded { router, small, large, frames, commands: _ } = commanded_router_with(configure);
    (router, small, large, frames)
}

struct Commanded {
    router: Router,
    small: port::Num,
    large: port::Num,
    frames: crossbeam_channel::Receiver<crate::port::Leaving>,
    commands: crossbeam_channel::Sender<Command>,
}

fn commanded_router_with(
    configure: impl FnOnce(&mut NetromConfig, &mut Vec<StaticRoute>),
) -> Commanded {
    commanded_router_over(test_mac("hf", 60), configure)
}

fn commanded_router_over(
    (small_mac, small_rx): (
        std::sync::Arc<port::Mac>,
        crossbeam_channel::Receiver<crate::port::Leaving>,
    ),
    configure: impl FnOnce(&mut NetromConfig, &mut Vec<StaticRoute>),
) -> Commanded {
    let small = port::Num::new(1).expect("a port");
    let large = port::Num::new(2).expect("a port");
    let (large_mac, _large_rx) = test_mac("vhf", 500);
    let ports: BTreeMap<port::Num, std::sync::Arc<port::Mac>> =
        BTreeMap::from([(small, small_mac), (large, large_mac)]);
    let (switch, _mgmt_rx) = switch::Handle::new(std::sync::Arc::new(ports), id("NJ7P-1"));
    let (commands, commands_rx) = crossbeam_channel::unbounded();
    let mut routes: Vec<StaticRoute> = ["VK2AAA", "VK2BBB", "VK2CCC", "VK2DDD"]
        .into_iter()
        .map(|call| StaticRoute {
            neighbor: call.parse::<station::Id>().expect("a station"),
            port: small,
            quality: Some(Quality::new(200).expect("a quality")),
            inp3: None,
        })
        .collect();
    let mut config = test_config();
    configure(&mut config, &mut routes);
    let setup = Setup {
        switch,
        node: id("NJ7P-1"),
        alias: Alias::BLANK,
        addresses: BTreeSet::from([id("NJ7P-6")]),
        config,
        routes,
        ports: BTreeMap::from([(small, PortNetrom::default()), (large, PortNetrom::default())]),
        tap: crossbeam_channel::never(),
    };
    let router = Router::new(setup, commands_rx, Instant::now());
    Commanded { router, small, large, frames: small_rx, commands }
}

fn link_to(via: Via<port::Num>) -> LinkKey {
    LinkKey { port: via.port, remote: via.id, local: id("NJ7P-1") }
}

fn calling(node: station::Id, user: station::Id) -> Call {
    let called = netrom::wire::Called::Node(node);
    Call { called, from: None, user, through: None, settings: Settings::default() }
}

fn test_config() -> NetromConfig {
    NetromConfig {
        quality: Quality::new(192).expect("a quality"),
        broadcast_interval: Duration::from_secs(300),
        ttl: 7,
        min_quality: 10,
        max_destinations: std::num::NonZeroU16::new(400).expect("room for one"),
        obsolescence_init: std::num::NonZeroU8::new(6).unwrap(),
        window: protocol::netrom::transport::Window::new(4).expect("a window"),
        paclen: std::num::NonZeroU16::new(236).unwrap(),
        n2: 5,
        ack_delay: Duration::from_millis(1000),
        inp3: None,
    }
}

#[test]
fn a_configured_neighbor_is_taken_for_netrom_as_soon_as_the_router_is_built() {
    let vhf = port::Num::new(1).expect("a port");
    let node = id("NJ7P-1");
    let neighbor = id("VK2AAA");
    let (mac, wire) = test_mac("vhf", 256);
    let (tap, tapped) = crossbeam_channel::bounded(1);
    let (switch, mgmt_rx) =
        switch::Handle::new(std::sync::Arc::new(BTreeMap::from([(vhf, mac)])), node);
    let switch = switch.with_taps(switch::Taps([(Owner::Netrom, tap.into())].into()));
    let setup = Setup {
        switch: switch.clone(),
        node,
        alias: Alias::BLANK,
        addresses: BTreeSet::new(),
        config: test_config(),
        routes: vec![StaticRoute {
            neighbor,
            port: vhf,
            quality: Some(Quality::new(200).expect("a quality")),
            inp3: None,
        }],
        ports: BTreeMap::from([(vhf, PortNetrom::default())]),
        tap: tapped,
    };
    let (_handle, _router) = build(setup, Instant::now());

    let sabm = urf::ax25::codec::Frame::command_u(
        node,
        neighbor,
        urf::ax25::codec::Unnumbered::Sabm,
        urf_protocol::ax25::Poll::Poll,
    );
    switch.route_frame(vhf, &sabm.encode());
    assert!(wire.try_recv().is_err(), "no DM");
    assert!(matches!(mgmt_rx.try_recv(), Ok(switch::Command::NewLink(_))));
}

#[test]
fn a_destination_with_a_circuit_up_is_not_evicted_from_a_full_table() {
    // Four locked neighbors and room for two more: a better node
    // heard must push one out, and it is not the one in use.
    let (mut router, small, _large, _frames) = test_router_holding(6);
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let via = Via { id: call("VK2AAA"), port: small };
    let policy = PortPolicy { quality: Quality::new(200).expect("a quality"), normalize: false };
    let heard = |router: &mut Router, entries: &[(&str, u8)]| {
        let nodes = Nodes {
            alias: Alias::BLANK,
            entries: entries
                .iter()
                .map(|&(node, quality)| urf::netrom::codec::nodes::NodesEntry {
                    destination: call(node),
                    alias: Alias::BLANK,
                    best_neighbor: via.id,
                    quality: Some(Quality::new(quality).expect("a quality")),
                })
                .collect(),
        };
        router.table.heard_nodes(via, policy, &nodes);
    };
    heard(&mut router, &[("W1AW", 50), ("K1ABC", 150)]);
    let (session, _user_end) = session::attach();
    let (routing, _routed) = tokio::sync::oneshot::channel();
    router.on_command(Command::Connect {
        call: calling(call("W1AW"), call("N7LEM")),
        session: Box::new(session),
        placed: routing,
    });

    heard(&mut router, &[("N0NEW", 250)]);

    let known = |node: &str| router.table.find(node).is_some();
    assert_eq!((known("W1AW"), known("K1ABC"), known("N0NEW")), (true, false, true));
}

#[test]
fn a_node_is_evicted_after_its_circuit_is_ended_from_another_of_its_addresses() {
    let (mut router, small, _large, _frames) = test_router_holding(6);
    let via = Via { id: id("VK2AAA"), port: small };
    hears_nodes(&mut router, via, &[("W1AW-7", "BBS", 50), ("K1ABC", "CHAT", 150)]);
    let (placed, _caller) = places(&mut router, calling(id("W1AW-7"), id("N7LEM")));
    assert_eq!(placed, Ok(id("W1AW-7")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let ack = TransportHeader::new(circuit.index, circuit.id, 5, 9, Opcode::ConnectAck);
    let goodbye = TransportHeader::new(circuit.index, circuit.id, 0, 0, Opcode::DisconnectRequest);
    for (origin, header, info) in [("W1AW-7", ack, &[2][..]), ("W1AW", goodbye, &[][..])] {
        let network = NetworkHeader::new(id(origin).into(), id("NJ7P-1").into(), 7);
        router.on_local(via, &Frame::new(network, &header, info));
    }
    assert!(router.circuits.is_empty());

    hears_nodes(&mut router, via, &[("N0NEW", "NEW", 250)]);

    let known = |node: &str| router.table.find(node).is_some();
    assert_eq!((known("W1AW-7"), known("K1ABC"), known("N0NEW")), (false, true, true));
}

#[test]
fn a_node_is_evicted_after_it_asks_anew_for_a_circuit_that_is_dropped() {
    let (mut router, small, _large, _frames) = test_router_holding(6);
    let via = Via { id: id("VK2AAA"), port: small };
    hears_nodes(&mut router, via, &[("W1AW", "BBS", 50), ("K1ABC", "CHAT", 150)]);
    router.switch.listeners().bind(
        Kind::Netrom,
        crate::listener::Address::Station(id("NJ7P-1")),
        crate::listener::Ports::Every,
        crate::listener::Takes::Rest,
    );
    let (_, _caller) = places(&mut router, calling(id("W1AW"), id("N7LEM")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let ack = TransportHeader::new(circuit.index, circuit.id, 5, 9, Opcode::ConnectAck);
    let asking = TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest);
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: id("W1AW-3"),
        node: id("W1AW"),
        t1: None,
    };
    for (header, info) in [(ack, vec![2]), (asking, request.encode().to_vec())] {
        let network = NetworkHeader::new(id("W1AW").into(), id("NJ7P-1").into(), 7);
        router.on_local(via, &Frame::new(network, &header, &info));
    }
    assert!(router.circuits.is_empty());

    hears_nodes(&mut router, via, &[("N0NEW", "NEW", 250)]);

    let known = |node: &str| router.table.find(node).is_some();
    assert_eq!((known("W1AW"), known("K1ABC"), known("N0NEW")), (false, true, true));
}

/// A session that lets go of its circuit brings the circuit down.
/// An integration test reaches this only when its caller happens
/// to go before its circuit does, so it is asserted here.
#[test]
fn a_call_tells_its_session_each_attempt_the_first_neighbors_link_and_what_was_established() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let policy = PortPolicy { quality: Quality::new(200).expect("a quality"), normalize: false };
    let nodes = Nodes {
        alias: Alias::BLANK,
        entries: vec![urf::netrom::codec::nodes::NodesEntry {
            destination: id("W1AW"),
            alias: Alias::BLANK,
            best_neighbor: via.id,
            quality: Some(Quality::new(150).expect("a quality")),
        }],
    };
    router.table.heard_nodes(via, policy, &nodes);
    let (session, mut caller) = session::attach();
    let (routing, _routed) = tokio::sync::oneshot::channel();
    router.on_command(Command::Connect {
        call: calling(id("W1AW"), id("N7LEM")),
        session: Box::new(session),
        placed: routing,
    });
    let circuit = *router.served.keys().next().expect("the circuit is served");
    router.link_up(via);
    router.drive(circuit, |c| c.t1_expired(Instant::now()));
    router.on_local(
        via,
        &Frame::new(
            NetworkHeader::new(id("W1AW").into(), id("NJ7P-1").into(), 7),
            &TransportHeader::new(1, 1, 5, 9, Opcode::ConnectAck),
            &[2],
        ),
    );
    let told: Vec<Received> = std::iter::from_fn(|| caller.try_recv()).collect();
    let window = std::num::NonZeroU8::new(2).expect("a window");
    assert_eq!(
        told,
        [
            Received::Progress(Progress::Attempt { number: 1, of: 6 }),
            Received::Progress(Progress::Linked(link_to(via))),
            Received::Progress(Progress::Attempt { number: 2, of: 6 }),
            Received::Connected(Established::Netrom { window, through: Some(link_to(via)) }),
        ]
    );
}

#[test]
fn a_session_that_lets_go_of_its_circuit_brings_it_down() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let via = Via { id: call("VK2AAA"), port: small };
    let policy = PortPolicy { quality: Quality::new(200).expect("a quality"), normalize: false };
    let nodes = Nodes {
        alias: Alias::BLANK,
        entries: vec![urf::netrom::codec::nodes::NodesEntry {
            destination: call("W1AW"),
            alias: Alias::BLANK,
            best_neighbor: via.id,
            quality: Some(Quality::new(150).expect("a quality")),
        }],
    };
    router.table.heard_nodes(via, policy, &nodes);
    let (session, user_end) = session::attach();
    let (routing, _routed) = tokio::sync::oneshot::channel();
    router.on_command(Command::Connect {
        call: calling(call("W1AW"), call("N7LEM")),
        session: Box::new(session),
        placed: routing,
    });
    let id = *router.served.keys().next().expect("the circuit is served");

    drop(user_end);
    assert_eq!(
        router.served[&id].attachment().expect("served").asked(),
        Err(crossbeam_channel::TryRecvError::Disconnected),
        "the session is gone"
    );
    router.session_gone(id);

    assert!(!router.served.contains_key(&id), "served no more");
    assert!(
        router.circuits.get(id).is_none(),
        "a circuit still waiting for its ack closes and is dropped"
    );
}

/// A circuit to a callsign this node answers at is served here.
///
/// It used to be refused as "no route": the connect path only ever
/// asked the table for a hop, and a local callsign has none.
#[test]
fn a_circuit_to_a_callsign_we_answer_at_is_served_over_the_loopback() {
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let (mut router, _small, _large, _frames) = test_router();
    router.table.addresses_are([call("NJ7P-2")].into());
    // A service of ours, advertised as this node answers for it.
    router.table.advertise(
        call("NJ7P-2"),
        Alias::new("CHAT").expect("an alias"),
        Quality::new(200).expect("a quality"),
    );
    let (_listener, calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(call("NJ7P-2")),
        crate::listener::Ports::Every,
    );

    let (session, mut caller) = session::attach();
    let (routing, routed) = tokio::sync::oneshot::channel();
    router.on_command(Command::Connect {
        call: calling(call("NJ7P-2"), call("N7LEM")),
        session: Box::new(session),
        placed: routing,
    });

    assert_eq!(
        routed.blocking_recv().expect("the caller is answered"),
        Ok(Reached { node: call("NJ7P-2"), origin: call("NJ7P-1"), window: router.params.window }),
        "the node the circuit goes to"
    );

    let crate::listener::Incoming::Circuit { through, node, user, dialled, held, .. } =
        calls.try_take().expect("offered to the service's listener")
    else {
        panic!("a circuit over the loopback is a Circuit");
    };
    assert_eq!(through.port, port::LOCAL, "it arrived on the loopback");
    assert_eq!(node, call("NJ7P-1"), "this node is the one asking");
    assert_eq!(user, call("N7LEM"));
    assert_eq!(dialled, call("NJ7P-2"));

    // And the caller is connected, not refused.
    let _callee = held.answer().blocking_recv().expect("answered").expect("accepted");
    let connected = testkit::polled(std::time::Duration::from_secs(5), || caller.try_recv())
        .expect("nothing said");
    assert_eq!(connected, session::Received::Connected(session::Established::Loopback));
}

/// A service that answers on no advertised alias is still ours.
#[test]
fn a_circuit_to_a_service_we_answer_for_but_do_not_advertise_is_served_here() {
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let (mut router, _small, _large, _frames) = test_router();
    router.table.addresses_are([call("NJ7P-4")].into());
    assert_eq!(router.table.advertised_here(Alias::new("CHAT").unwrap()), None);
    let (_listener, calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(call("NJ7P-4")),
        crate::listener::Ports::Every,
    );

    let (session, _caller) = session::attach();
    let (routing, _routed) = tokio::sync::oneshot::channel();
    router.on_command(Command::Connect {
        call: calling(call("NJ7P-4"), call("N7LEM")),
        session: Box::new(session),
        placed: routing,
    });

    let crate::listener::Incoming::Circuit { through, dialled, .. } =
        calls.try_take().expect("offered to the listener that answers there")
    else {
        panic!("a circuit over the loopback is a Circuit");
    };
    assert_eq!(through.port, port::LOCAL);
    assert_eq!(dialled, call("NJ7P-4"));
}

fn listening_at(router: &Router, address: &str) -> crate::listener::Arrivals {
    let at = crate::listener::Address::Station(id(address));
    router.switch.listeners().open(Kind::Netrom, at, crate::listener::Ports::Every).1
}

#[test]
fn a_circuit_to_an_address_not_the_stations_is_not_served_here_though_a_listener_names_it() {
    let (mut router, _small, _large, _frames) = test_router();
    let calls = listening_at(&router, "NJ7P-4");
    let (session, _caller) = session::attach();
    let (placed, routed) = tokio::sync::oneshot::channel();
    let call = calling(id("NJ7P-4"), id("N7LEM"));
    router.on_command(Command::Connect { call, session: Box::new(session), placed });
    assert_eq!(routed.blocking_recv().expect("answered"), Err(NotPlaced::NoRoute));
    assert!(calls.try_take().is_none());
}

#[test]
fn a_frame_for_an_address_not_the_stations_is_sent_on_though_a_listener_names_it() {
    let (mut router, small, _large, _frames) = test_router();
    let calls = listening_at(&router, "VK2BBB");
    let (to_vk2bbb, link) = session::attach();
    router.links.adopt(link_to(Via { id: id("VK2BBB"), port: small }), link);
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: id("VK2AAA-3"),
        node: id("VK2AAA"),
        t1: None,
    };
    let asking = |ttl| {
        Frame::new(
            NetworkHeader::new(id("VK2AAA").into(), id("VK2BBB").into(), ttl),
            &TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest),
            &request.encode(),
        )
    };
    router.route(Via { id: id("VK2AAA"), port: small }, asking(7));
    assert_eq!(netrom_frames_sent(&to_vk2bbb), [asking(6)]);
    assert!(calls.try_take().is_none());
}

#[test]
fn a_broadcast_is_framed_at_the_smaller_of_the_ports_room_and_netroms() {
    // A NODES or RIF frame is neither the port's to overrun nor
    // NET/ROM's, so it is framed at whichever says less.  The
    // splitters honor what they are given, which routing.rs
    // asserts; this is what they are given.
    let (router, small, large, _frames) = test_router();
    assert_eq!(router.broadcast_paclen(small), 60, "the port says less");
    assert_eq!(router.broadcast_paclen(large), 236, "NET/ROM says less");
    let gone = port::Num::new(9).expect("a port");
    assert_eq!(router.broadcast_paclen(gone), 236, "a port that has gone leaves NET/ROM's own");
}

fn broadcasts(router: &mut Router) {
    router.announced_on.clear();
    router.announce();
}

/// NODES names the node by the callsign it is sent from, and a
/// neighbor that hears it will place circuits there: so while nothing
/// answers at the node's NET/ROM callsign, the node says nothing.
#[test]
fn a_node_nothing_answers_at_sends_no_nodes() {
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let (mut router, _small, _large, frames) = test_router();
    broadcasts(&mut router);
    assert_eq!(frames.try_iter().count(), 0, "nothing listens at NJ7P-1");

    let bound = router.switch.listeners().bind(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(call("NJ7P-1")),
        crate::listener::Ports::Every,
        crate::listener::Takes::Rest,
    );
    broadcasts(&mut router);
    assert_eq!(frames.try_iter().count(), 0, "it is bound, and nothing listens");

    let _calls = router.switch.listeners().listen(bound).expect("nobody listens on it yet");
    broadcasts(&mut router);
    assert!(frames.try_iter().count() > 0, "the node answers now, so it says so");
}

#[test]
fn a_nodes_broadcast_is_from_the_nodes_address_whatever_the_ports_is() {
    let (mut router, _small, _large, frames) = test_router();
    router.node = id("NJ7P-9");
    let (_listener, _calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(id("NJ7P-9")),
        crate::listener::Ports::Every,
    );
    broadcasts(&mut router);
    let sent = frames.try_recv().expect("a NODES broadcast");
    let sent = urf::ax25::codec::Frame::parse(&sent).expect("a frame");
    assert_eq!((*sent.src_id(), *sent.dst_id()), (id("NJ7P-9"), id("NODES")));
}

#[test]
fn a_nodes_broadcast_is_split_to_fit_the_port_it_goes_out_on() {
    // What the port says beats what NET/ROM says, and it is the
    // frames on the air that must fit, not only the number the
    // splitter was handed.
    let (mut router, small, _large, frames) = test_router();
    let (_listener, _calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(id("NJ7P-1")),
        crate::listener::Ports::Every,
    );
    broadcasts(&mut router);
    let sent: std::vec::Vec<urf::ax25::codec::Frame> = frames
        .try_iter()
        .map(|bytes| urf::ax25::codec::Frame::parse(&bytes).expect("a frame"))
        .collect();
    assert!(sent.len() > 1, "four neighbors do not fit one 60-byte frame: {} frames", sent.len());
    for frame in &sent {
        assert_eq!(frame.pid(), Some(Pid::NetRom));
        assert!(
            frame.info().len() <= router.broadcast_paclen(small),
            "a NODES frame of {} bytes on a port that holds 60",
            frame.info().len()
        );
    }
}

fn announces_its_own(router: &mut Router, port: port::Num) {
    router.ports.insert(port, PortNetrom { broadcast: Broadcast::Own, ..PortNetrom::default() });
    router.table.advertise(id("NJ7P-6"), Alias::new("BBS").expect("an alias"), quality(200));
}

#[test]
fn a_port_that_broadcasts_its_own_names_no_neighbor_in_its_nodes() {
    let (mut router, small, _large, frames) = test_router();
    announces_its_own(&mut router, small);
    let (_listener, _calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(id("NJ7P-1")),
        crate::listener::Ports::Every,
    );
    broadcasts(&mut router);
    let sent: Vec<Nodes> = frames
        .try_iter()
        .map(|bytes| urf::ax25::codec::Frame::parse(&bytes).expect("a frame"))
        .map(|frame| Nodes::parse(frame.info()).expect("a NODES broadcast"))
        .collect();
    let bbs = urf::netrom::codec::nodes::NodesEntry {
        destination: id("NJ7P-6"),
        alias: Alias::new("BBS").expect("an alias"),
        best_neighbor: id("NJ7P-1"),
        quality: Some(quality(200)),
    };
    assert_eq!(sent, [Nodes { alias: Alias::BLANK, entries: vec![bbs] }]);
}

#[test]
fn a_neighbor_heard_on_a_port_that_broadcasts_its_own_is_learned() {
    let (mut router, small, _large, _frames) = test_router();
    announces_its_own(&mut router, small);
    let nodes = Nodes { alias: Alias::new("RAZOR").expect("an alias"), entries: vec![] };
    let via = Via { id: id("VK2EEE"), port: small };
    router.on_nodes(via, &nodes.encode());
    assert_eq!(qualities(&router, via, "VK2EEE"), (quality(192), quality(192)));
}

#[test]
fn a_nodes_broadcast_heard_on_a_port_wakes_the_router_and_is_in_its_table_after_that_step() {
    let vhf = port::Num::new(1).expect("a port");
    let node = id("NJ7P-1");
    let (mac, _wire) = test_mac("vhf", 256);
    let (tap, tapped) = crossbeam_channel::bounded(1);
    let (switch, _mgmt_rx) =
        switch::Handle::new(std::sync::Arc::new(BTreeMap::from([(vhf, mac)])), node);
    let switch = switch.with_taps(switch::Taps([(Owner::Netrom, tap.into())].into()));
    let setup = Setup {
        switch: switch.clone(),
        node,
        alias: Alias::BLANK,
        addresses: BTreeSet::new(),
        config: test_config(),
        routes: vec![],
        ports: BTreeMap::from([(vhf, PortNetrom::default())]),
        tap: tapped,
    };
    let now = Instant::now();
    let (_handle, mut router) = build(setup, now);
    let nodes = Nodes { alias: Alias::new("RAZOR").expect("an alias"), entries: vec![] }.encode();
    let broadcast =
        urf::ax25::codec::Frame::ui(id("NODES"), id("VK2EEE"), &[], Pid::NetRom, &nodes);

    switch.route_frame(vhf, &broadcast.encode());
    let picked = router.poll();
    assert!(matches!(picked, Picked::Tap(_)), "the broadcast wakes the router");
    assert!(router.step(picked, now));

    let via = Via { id: id("VK2EEE"), port: vhf };
    assert_eq!(qualities(&router, via, "VK2EEE"), (quality(192), quality(192)));
}

/// What a neighbor's link had no room for goes down it on a later
/// turn, once the link has taken what it held, with nothing more
/// sent to that neighbor meanwhile.
#[test]
fn what_a_link_did_not_take_goes_down_it_on_a_later_turn() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(via), session);
    for n in 0..10u8 {
        router.send_via(via, Bytes::from(vec![n]));
    }
    let taken = |attachment: &session::Attachment| -> Vec<u8> {
        attachment
            .all_asked()
            .into_iter()
            .map(|request| match request {
                Request::Data { data, .. } => data[0],
                request => panic!("not a frame for its neighbor: {request:?}"),
            })
            .collect()
    };
    assert_eq!(taken(&attachment), (0..8).collect::<Vec<u8>>());
    let now = router.now;
    assert!(router.step(Picked::Nothing, now));
    assert_eq!(taken(&attachment), vec![8, 9]);
}

/// What a neighbor's link has not taken waits for it up to
/// `LINK_QUEUE` frames; one more is dropped, and the rest go down the
/// link as it takes them.
#[test]
fn a_neighbor_is_held_what_its_link_has_no_room_for_up_to_the_queue() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(via), session);
    for n in 0..73u8 {
        router.send_via(via, Bytes::from(vec![n]));
    }
    let mut taken = Vec::new();
    loop {
        let before = taken.len();
        taken.extend(attachment.all_asked().into_iter().map(|request| match request {
            Request::Data { data, .. } => data[0],
            request => panic!("not a frame for its neighbor: {request:?}"),
        }));
        if taken.len() == before {
            break;
        }
        let now = router.now;
        assert!(router.step(Picked::Nothing, now));
    }
    assert_eq!(taken, (0..72).collect::<Vec<u8>>());
}

/// A frame for a circuit this node does not have is answered with a
/// reset naming the pair it named, from the callsign it dialled.
#[test]
fn a_frame_for_no_circuit_is_answered_with_a_reset() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let via = Via { id: call("VK2AAA"), port: small };
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(via), session);
    router.on_local(
        Via { id: call("VK2AAA"), port: small },
        &Frame::new(
            NetworkHeader::new(call("VK2AAA").into(), call("NJ7P-1").into(), 7),
            &TransportHeader::new(5, 9, 0, 0, Opcode::Information),
            b"hello",
        ),
    );
    let sent = netrom_frames_sent(&attachment);
    assert_eq!(
        sent,
        vec![Frame::new(
            NetworkHeader::new(call("NJ7P-1").into(), call("VK2AAA").into(), 7),
            &TransportHeader::new(5, 9, 5, 9, Opcode::Reset),
            b""
        )]
    );
}

#[test]
fn a_transit_frame_goes_on_as_it_came_whatever_its_transport_says() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let to = |neighbor: &str| Via { id: call(neighbor), port: small };
    let nodes = Nodes {
        alias: Alias::BLANK,
        entries: vec![urf::netrom::codec::nodes::NodesEntry {
            destination: call("W1AW"),
            alias: Alias::BLANK,
            best_neighbor: call("VK2BBB"),
            quality: Some(Quality::new(150).expect("a quality")),
        }],
    };
    let policy = router.policy(small).expect("NET/ROM on the port");
    router.table.heard_nodes(to("VK2BBB"), policy, &nodes);
    let (onward, session) = session::attach();
    router.links.adopt(link_to(to("VK2BBB")), session);
    let (back, session) = session::attach();
    router.links.adopt(link_to(to("VK2AAA")), session);
    let heard = |router: &mut Router, destination: &str, ttl: u8| {
        let mut data = NetworkHeader::new(call("VK2AAA").into(), call(destination).into(), ttl)
            .encode()
            .to_vec();
        data.extend_from_slice(&[5, 9, 0x57, 0x00, 0x08, 0xde, 0xad, 0xbe, 0xef]);
        router.on_tapped(Tapped {
            key: LinkKey::between(small, "VK2AAA", "NJ7P-1"),
            data: Bytes::from(data.clone()),
            session: None,
        });
        data
    };
    let mut expected = heard(&mut router, "W1AW", 5);
    expected[14] = 4;
    assert_eq!(raw_sent(&onward), vec![Bytes::from(expected)]);
    let _ = heard(&mut router, "NJ7P-1", 5);
    assert_eq!(raw_sent(&back), Vec::<Bytes>::new());
    assert_eq!(raw_sent(&onward), Vec::<Bytes>::new());
    assert!(router.circuits.is_empty());
    let mut short =
        NetworkHeader::new(call("VK2AAA").into(), call("W1AW").into(), 5).encode().to_vec();
    short.extend_from_slice(&[5, 9, 0, 0]);
    router.on_tapped(Tapped {
        key: LinkKey::between(small, "VK2AAA", "NJ7P-1"),
        data: Bytes::from(short),
        session: None,
    });
    assert_eq!(raw_sent(&onward), Vec::<Bytes>::new());
}

fn raw_sent(attachment: &Attachment) -> Vec<Bytes> {
    attachment
        .all_asked()
        .into_iter()
        .map(|request| match request {
            Request::Data { data, .. } => data,
            request => panic!("not a frame for its neighbor: {request:?}"),
        })
        .collect()
}

fn netrom_frames_sent(attachment: &Attachment) -> Vec<Frame> {
    attachment
        .all_asked()
        .into_iter()
        .map(|request| match request {
            Request::Data { data, .. } => Frame::parse(&data).expect("a NET/ROM frame"),
            request => panic!("not a frame for its neighbor: {request:?}"),
        })
        .collect()
}

fn hold_every_circuit_name(router: &mut Router, node: station::Id) {
    for _ in 0..65280 {
        let _ = router
            .circuits
            .connect(node, node, router.node, router.params.clone())
            .expect("a free name");
    }
}

#[test]
fn with_every_circuit_name_held_a_circuit_is_not_placed_and_a_request_is_refused() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let via = Via { id: call("VK2AAA"), port: small };
    hold_every_circuit_name(&mut router, call("VK2AAA"));
    let (session, _caller) = session::attach();
    let (routing, routed) = tokio::sync::oneshot::channel();
    router.on_command(Command::Connect {
        call: calling(call("VK2AAA"), call("N7LEM")),
        session: Box::new(session),
        placed: routing,
    });
    assert_eq!(routed.blocking_recv().expect("the caller is answered"), Err(NotPlaced::Full));
    assert!(router.served.is_empty());

    let (attachment, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: call("VK2AAA-3"),
        node: call("VK2AAA"),
        t1: None,
    };
    router.on_local(
        Via { id: call("VK2AAA"), port: small },
        &Frame::new(
            NetworkHeader::new(call("VK2AAA").into(), call("NJ7P-1").into(), 7),
            &TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest),
            &request.encode(),
        ),
    );
    let sent = netrom_frames_sent(&attachment);
    assert_eq!(
        sent,
        vec![Frame::new(
            NetworkHeader::new(call("NJ7P-1").into(), call("VK2AAA").into(), 7),
            &TransportHeader::new(5, 9, 0, 0, Opcode::ConnectAck).with_flags(false, false, true),
            b""
        )]
    );
}

/// Hang up the link `via` was adopted on, from the far end, and give
/// the router a turn to hear of it.
fn lose_link(router: &mut Router, via: Via<port::Num>) {
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(via), session);
    attachment.send_closed(session::Closed::Timeout);
    let now = router.now;
    assert!(router.step(Picked::Nothing, now));
}

/// Our quality to the neighbor at `via`, and to `node` through it.
fn qualities(router: &Router, via: Via<port::Num>, node: &str) -> (Quality, Quality) {
    let neighbor = router.table.neighbors().find(|n| n.via == via).expect("a neighbor").quality;
    let route = router
        .table
        .find(node)
        .expect("a destination")
        .routes()
        .iter()
        .find(|r| r.via == via)
        .expect("a route through the neighbor")
        .quality;
    (neighbor, route)
}

/// A neighbor learned on a port whose link goes is worth two thirds of
/// what it was, 192 to 128, and so is the route through it, so that
/// another way is preferred until NODES restores this one; and the
/// link is forgotten, so there is none to queue for.
#[test]
fn a_lost_link_derates_a_learned_neighbor_and_the_routes_through_it() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2EEE"), port: small };
    let policy = router.policy(small).expect("NET/ROM on the port");
    router.table.learn(id("VK2FFF"), via, policy);
    let quality = |q| Quality::new(q).expect("a quality");
    assert_eq!(qualities(&router, via, "VK2FFF"), (quality(192), quality(192)));

    lose_link(&mut router, via);
    assert_eq!(qualities(&router, via, "VK2FFF"), (quality(128), quality(128)));
    assert!(!router.links.queue(via, Bytes::from_static(b"x")));
}

/// A configured neighbor's link going derates nothing: it and its
/// route stay at the quality configured.
#[test]
fn a_lost_link_leaves_a_configured_neighbor_as_configured() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let quality = Quality::new(200).expect("a quality");
    assert_eq!(qualities(&router, via, "VK2AAA"), (quality, quality));

    lose_link(&mut router, via);
    assert_eq!(qualities(&router, via, "VK2AAA"), (quality, quality));
    assert!(!router.links.queue(via, Bytes::from_static(b"x")));
}

fn netrom_frames(link: &session::Attachment) -> Vec<Bytes> {
    link.all_asked()
        .into_iter()
        .filter_map(|request| match request {
            Request::Data { data, .. } => Some(data),
            _ => None,
        })
        .collect()
}

fn rifs_in(frames: &[Bytes]) -> Vec<Rif> {
    frames
        .iter()
        .filter(|data| data.first() == Some(&inp3::RIF_SIGNATURE))
        .map(|data| Rif::parse(data).expect("a RIF"))
        .collect()
}

#[test]
fn the_inp3_neighbors_are_told_at_once_of_a_destination_that_packetd_drops() {
    use protocol::netrom::inp3::Rip;
    let (mut router, small, _large, _frames) = test_router_with(|config, _| {
        config.inp3 = Some(Inp3Config::default());
    });
    let (_listener, _calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(id("NJ7P-1")),
        crate::listener::Ports::Every,
    );
    let (a, b) = (Via { id: id("VK2AAA"), port: small }, Via { id: id("VK2BBB"), port: small });
    let (_to_a, link) = session::attach();
    router.links.adopt(link_to(a), link);
    let (to_b, link) = session::attach();
    router.links.adopt(link_to(b), link);
    let policy = PortPolicy { quality: quality(200), normalize: false };
    for via in [a, b] {
        let peer = Peer::new(Duration::from_millis(100), None, None);
        router.table.measured(via, peer, policy);
    }
    let rip = |node: &str, hops, ticks: u64| Rip {
        node: id(node),
        metric: Metric::new(Duration::from_millis(10 * ticks), hops),
        options: vec![],
    };
    let rips = ["W1AW", "NJ7P-5"].map(|node| rip(node, 1, 100)).to_vec();
    router.table.heard_rif(a, &Rif { rips });
    router.table.advertise(id("NJ7P-3"), Alias::new("BBS").expect("an alias"), Quality::MAX);
    router.owe_all(News::New);
    assert!(!rifs_in(&netrom_frames(&to_b)).is_empty());

    let gone = |node| vec![Rif { rips: vec![rip(node, 31, 60_000)] }];
    let (reply, _replied) = tokio::sync::oneshot::channel();
    let forget = RouteCommand::Forget { node: id("W1AW"), reply };
    assert!(router.step(Picked::Command(Command::Route(forget)), router.now));
    assert_eq!(rifs_in(&netrom_frames(&to_b)), gone("W1AW"));

    let further = BTreeSet::from([id("NJ7P-5")]);
    assert!(
        router.step(Picked::Command(Command::Addresses(Addresses::Further(further))), router.now)
    );
    assert_eq!(rifs_in(&netrom_frames(&to_b)), gone("NJ7P-5"));

    let (address, alias) = (id("NJ7P-3"), Alias::new("BBS").expect("an alias"));
    assert!(router.step(
        Picked::Command(Command::Addresses(Addresses::Withdraw { address, alias })),
        router.now
    ));
    assert_eq!(rifs_in(&netrom_frames(&to_b)), gone("NJ7P-3"));
}

#[test]
fn an_inp3_neighbor_on_a_port_that_broadcasts_its_own_is_told_no_learned_route() {
    use protocol::netrom::inp3::{Rip, RipOption};
    let (mut router, small, _large, _frames) = test_router_with(|config, _| {
        config.inp3 = Some(Inp3Config::default());
    });
    announces_its_own(&mut router, small);
    let (_listener, _calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(id("NJ7P-1")),
        crate::listener::Ports::Every,
    );
    let (a, b) = (Via { id: id("VK2AAA"), port: small }, Via { id: id("VK2BBB"), port: small });
    let (to_b, link) = session::attach();
    router.links.adopt(link_to(b), link);
    let policy = PortPolicy { quality: quality(200), normalize: false };
    for via in [a, b] {
        router.table.measured(via, Peer::new(Duration::from_millis(100), None, None), policy);
    }
    let w1aw =
        Rip { node: id("W1AW"), metric: Metric::new(Duration::from_secs(1), 1), options: vec![] };
    router.table.heard_rif(a, &Rif { rips: vec![w1aw] });

    router.owe(b, News::New);
    let node = Rip { node: id("NJ7P-1"), metric: Metric::OWN, options: vec![] };
    let bbs = Rip {
        node: id("NJ7P-6"),
        metric: Metric::OWN,
        options: vec![RipOption::Alias(Alias::new("BBS").expect("an alias"))],
    };
    assert_eq!(rifs_in(&netrom_frames(&to_b)), [Rif { rips: vec![node, bbs] }]);
}

#[test]
fn a_neighbor_measured_before_the_node_answers_is_told_the_node_once_it_does() {
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let large = port::Num::new(2).expect("a port");
    let via = Via { id: call("VK2EEE"), port: large };
    let (mut router, _small, _large, _frames) = test_router_with(|config, routes| {
        config.inp3 = Some(Inp3Config::default());
        routes.push(StaticRoute {
            neighbor: via.id,
            port: large,
            quality: Some(Quality::new(200).expect("a quality")),
            inp3: Some(Default::default()),
        });
    });
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    router.start_probe(via);
    let ours = netrom_frames(&link);
    assert_eq!(ours.len(), 1, "our RTT message");
    router.on_rtt(via, Frame::parse(&ours[0]).expect("a NET/ROM frame"));
    assert!(
        router.table.neighbors().any(|n| n.via == via && n.inp3.is_some()),
        "the interlink is measured"
    );
    assert_eq!(
        rifs_in(&netrom_frames(&link)),
        vec![],
        "nothing answers at NJ7P-1, so nothing is told"
    );

    let (_listener, _calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(call("NJ7P-1")),
        crate::listener::Ports::Every,
    );
    router.now += Inp3Config::default().negative_delay;
    router.fire_timers();
    assert_eq!(
        rifs_in(&netrom_frames(&link)),
        vec![Rif {
            rips: vec![protocol::netrom::inp3::Rip {
                node: call("NJ7P-1"),
                metric: Metric::OWN,
                options: vec![],
            }],
        }]
    );
}

#[test]
fn a_node_and_its_inp3_neighbor_say_their_90_second_limits_in_units_of_10_ms() {
    let via = Via { id: id("VK2EEE"), port: port::num(2) };
    let (mut router, _small, _large, _frames) = test_router_with(|config, routes| {
        config.inp3 = Some(Inp3Config { max_rtt: Duration::from_secs(90), ..Default::default() });
        routes.push(StaticRoute { inp3: Some(Default::default()), ..route_to("VK2EEE") });
    });
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    router.start_probe(via);
    let [ours] = &netrom_frames(&link)[..] else {
        panic!("one RTT message");
    };
    let ours = Frame::parse(ours).expect("a NET/ROM frame");
    assert_eq!(&ours.info()[79..89], b"$M9000 $N ");

    let mut text =
        b"L3RTT:        100          0          0          7 RAZOR  LEVEL3_V2.1 BPQ32004 $M9000 $N $H30"
            .to_vec();
    text.resize(236, b' ');
    let theirs = Frame::new(
        NetworkHeader::new(via.id.into(), inp3::l3rtt().into(), inp3::RTT_TTL),
        &TransportHeader::new(0, 0, 0, 0, Opcode::Information),
        &text,
    );
    router.on_rtt(via, theirs);
    let limits: Vec<_> = router
        .table
        .neighbors()
        .filter_map(|n| n.peer().map(|peer| (n.via, peer.max_hops, peer.max_time)))
        .collect();
    assert_eq!(limits, [(via, Some(30), Some(Duration::from_secs(90)))]);
}

struct Inp3Node {
    router: Router,
    mgmt: crossbeam_channel::Receiver<switch::Command>,
    end: Option<session::Attachment>,
    linked: Option<switch::Registered>,
    _listening: (crate::listener::Id, crate::listener::Arrivals),
}

fn inp3_node(node: &str, neighbor: &str) -> Inp3Node {
    node_with_route(node, StaticRoute { inp3: Some(Default::default()), ..route_to(neighbor) })
}

fn route_to(neighbor: &str) -> StaticRoute {
    StaticRoute {
        neighbor: id(neighbor),
        port: port::num(2),
        quality: Some(quality(200)),
        inp3: None,
    }
}

fn node_with_route(node: &str, route: StaticRoute) -> Inp3Node {
    node_with_route_over(switch::Handle::new, node, route)
}

type OverPorts = fn(
    std::sync::Arc<BTreeMap<port::Num, std::sync::Arc<port::Mac>>>,
    station::Id,
) -> (switch::Handle, crossbeam_channel::Receiver<switch::Command>);

fn node_with_route_over(over: OverPorts, node: &str, route: StaticRoute) -> Inp3Node {
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let port = port::Num::new(2).expect("a port");
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac = std::sync::Arc::new(port::Mac::for_tests("uhf", call(node), tx));
    let (switch, mgmt_rx) = over(std::sync::Arc::new(BTreeMap::from([(port, mac)])), call(node));
    let (_commands, commands_rx) = crossbeam_channel::unbounded();
    let setup = Setup {
        switch,
        node: call(node),
        alias: Alias::BLANK,
        addresses: BTreeSet::new(),
        config: NetromConfig {
            quality: Quality::new(200).expect("a quality"),
            broadcast_interval: Duration::from_secs(3600),
            ttl: 7,
            min_quality: 10,
            max_destinations: std::num::NonZeroU16::new(200).expect("room"),
            obsolescence_init: std::num::NonZeroU8::new(6).unwrap(),
            window: protocol::netrom::transport::Window::new(4).expect("a window"),
            paclen: std::num::NonZeroU16::new(236).unwrap(),
            n2: 5,
            ack_delay: Duration::from_millis(1000),
            inp3: Some(Inp3Config::default()),
        },
        routes: vec![route],
        ports: BTreeMap::from([(port, PortNetrom::default())]),
        tap: crossbeam_channel::never(),
    };
    let router = Router::new(setup, commands_rx, Instant::now());
    let listening = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(call(node)),
        crate::listener::Ports::Every,
    );
    Inp3Node { router, mgmt: mgmt_rx, end: None, linked: None, _listening: listening }
}

impl Inp3Node {
    fn call(&self) -> station::Id {
        self.router.node
    }

    fn placed(&mut self) {
        while let Ok(command) = self.mgmt.try_recv() {
            if let switch::Command::NewLink(born) = command
                && let switch::Served::Layer3(switch::Owner::Netrom, end) = *born.served
            {
                end.say(Received::Connected(session::Established::Loopback));
                self.end = Some(end);
                self.linked = Some(*born.registered);
            }
        }
    }

    fn written(&mut self) -> Vec<Request> {
        self.end.as_ref().map(|end| end.all_asked()).unwrap_or_default()
    }

    fn hears(&mut self, from: station::Id, data: Bytes, now: Instant) {
        let session = if self.end.is_none() {
            let (end, session) = session::attach();
            self.end = Some(end);
            Some(session)
        } else {
            None
        };
        let tapped = Tapped { key: self.key(from), data, session };
        assert!(self.router.step(Picked::Tap(FromLink::Frame(tapped)), now));
    }

    fn key(&self, remote: station::Id) -> LinkKey {
        LinkKey { port: port::num(2), remote, local: self.call() }
    }

    fn aborted(&self) -> bool {
        self.end.as_ref().is_some_and(|end| end.aborts().try_recv().is_ok())
    }

    fn link_gone(&mut self) {
        self.linked = None;
        if let Some(end) = self.end.take() {
            end.send_closed(session::Closed::LinkFailure);
        }
    }

    fn inp3_hop(&self, node: &str) -> bool {
        matches!(
            self.router.table.hop(node.parse::<station::Id>().expect("a station")),
            Some(Hop::Inp3(_))
        )
    }
}

fn reflection_of_its_own_rtt(to: station::Id, data: &Bytes) -> bool {
    Frame::parse(data).is_ok_and(|frame| {
        frame.network.destination().id() == inp3::l3rtt() && frame.network.origin().id() == to
    })
}

fn carry(
    from: &mut Inp3Node,
    to: &mut Inp3Node,
    now: Instant,
    lose: impl Fn(station::Id, &Bytes) -> bool,
) -> bool {
    let mut moved = false;
    for request in from.written() {
        moved = true;
        match request {
            Request::Data { data, .. } if lose(to.call(), &data) => {}
            Request::Data { data, .. } => to.hears(from.call(), data, now),
            request @ (Request::Qualified(_)
            | Request::Flush
            | Request::Ax25(_)
            | Request::Netrom(_)
            | Request::Rose(_)
            | Request::Interrupt(_)
            | Request::Reset { .. }) => panic!("not for an AX.25 link's data: {request:?}"),
            Request::Disconnect(_) => {
                from.link_gone();
                to.link_gone();
            }
        }
    }
    if from.aborted() {
        moved = true;
        from.link_gone();
        to.link_gone();
    }
    moved
}

fn run(
    b: &mut Inp3Node,
    c: &mut Inp3Node,
    from: Instant,
    seconds: u64,
    lose: impl Fn(station::Id, &Bytes) -> bool + Copy,
) {
    for second in 0..=seconds {
        let now = from + Duration::from_secs(second);
        for node in [&mut *b, &mut *c] {
            assert!(node.router.step(Picked::Nothing, now));
            node.placed();
        }
        while carry(b, c, now, lose) | carry(c, b, now, lose) {}
    }
}

#[test]
fn a_neighbors_own_route_comes_back_after_our_interlink_to_it_is_lost_and_measured_again() {
    let start = Instant::now();
    let mut b = inp3_node("VK2DOT", "VK3XX");
    let mut c = inp3_node("VK3XX", "VK2DOT");
    b.router.begin();
    c.router.begin();
    let delivered = |_: station::Id, _: &Bytes| false;
    run(&mut b, &mut c, start, 5, delivered);
    assert!(c.inp3_hop("VK2DOT"), "C learns B over INP3");

    let c_call = c.call();
    let cs_reflections_lost = move |to: station::Id, data: &Bytes| {
        to == c_call && reflection_of_its_own_rtt(c_call, data)
    };
    let lost_from = start + Duration::from_secs(6);
    let found_gone = (0..600).find(|second| {
        run(&mut b, &mut c, lost_from + Duration::from_secs(*second), 0, cs_reflections_lost);
        !c.inp3_hop("VK2DOT")
    });
    assert!(found_gone.is_some(), "C's probe finds B gone");

    run(&mut b, &mut c, lost_from + Duration::from_secs(601), 900, delivered);
    assert!(
        c.router.table.neighbors().any(|n| n.via.id == b.call() && n.inp3.is_some()),
        "C has B as an INP3 neighbor again"
    );
    assert!(c.inp3_hop("VK2DOT"), "once C measures B again, it knows B over INP3 again");
}

fn calls_placed(node: &Inp3Node) -> Vec<Option<std::num::NonZeroU8>> {
    node.mgmt
        .try_iter()
        .filter_map(|command| match command {
            switch::Command::NewLink(born) => Some(born.link_params.call_tries),
            _ => None,
        })
        .collect()
}

#[test]
fn a_configured_inp3_neighbor_is_called_with_two_tries_at_start_and_30_s_after_its_link_goes() {
    let two = std::num::NonZeroU8::new(2);
    let mut c = inp3_node("VK3XX", "VK2DOT");
    let start = c.router.now;
    c.router.begin();
    assert_eq!(calls_placed(&c), vec![two]);
    assert!(c.router.step(Picked::Nothing, start));
    assert!(c.router.step(Picked::Nothing, start + Duration::from_secs(29)));
    assert_eq!(calls_placed(&c), vec![]);
    assert!(c.router.step(Picked::Nothing, start + Duration::from_secs(30)));
    assert_eq!(calls_placed(&c), vec![two]);
}

#[test]
fn an_inp3_neighbor_that_takes_and_answers_nothing_is_given_up_without_stopping_the_router() {
    let mut c = inp3_node("VK3XX", "VK2DOT");
    let via = Via { id: id("VK2DOT"), port: port::num(2) };
    let start = c.router.now;
    c.router.begin();
    c.placed();
    assert!(c.router.step(Picked::Nothing, start));
    for _ in 0..session::DOWN_CAPACITY {
        c.router.send_via(via, Bytes::from_static(b"unread"));
    }
    assert_eq!(c.router.links.queued(via), 1, "the RTT message has a place, so one waits");

    let probing = std::thread::spawn(move || {
        let lost = (1..=600).find(|&seconds| {
            assert!(c.router.step(Picked::Nothing, start + Duration::from_secs(seconds)));
            !c.router.links.is_up(via)
        });
        (c, lost)
    });
    testkit::polled(Duration::from_secs(5), || probing.is_finished().then_some(()))
        .expect("the router does not wait for room on one neighbor's link");
    let (mut c, lost) = probing.join().unwrap();
    assert_eq!(lost, Some(180), "three RTT messages, each given 60 s");
    let written = c.written();
    assert_eq!(written.len(), session::DOWN_CAPACITY);
    assert!(c.aborted());
}

#[test]
fn a_router_places_its_neighbors_links_once_the_ports_are_started() {
    let mut c = node_with_route_over(switch::Handle::waiting, "VK3XX", route_to("VK2DOT"));
    let start = c.router.now;
    c.router.begin();
    assert_eq!(calls_placed(&c), vec![]);
    let (told, _locked) = crossbeam_channel::bounded(1);
    let lock = RouteCommand::Lock { route: route_to("W1AW"), told };
    assert!(c.router.step(Picked::Command(Command::Route(lock)), start));
    let started = start + Duration::from_secs(3600);
    assert!(c.router.step(Picked::Nothing, started));
    assert_eq!(calls_placed(&c), vec![], "no link however long the ports wait");

    c.router.switch.start_ports();
    assert!(c.router.step(Picked::Command(Command::PortsStarted), started));
    let two = std::num::NonZeroU8::new(2);
    assert_eq!(calls_placed(&c), vec![two, two], "a link to each neighbor");
}

struct Modem {
    up: tokio::sync::watch::Sender<bool>,
    frames: crossbeam_channel::Receiver<crate::port::Leaving>,
}

impl Modem {
    fn down(name: &str) -> (Self, std::sync::Arc<port::Mac>) {
        let (up, modem_up) = tokio::sync::watch::channel(false);
        let (tx, frames) = crossbeam_channel::unbounded();
        let mac = port::Mac::for_tests(name, id("KZ2X-10"), tx).with_modem(modem_up);
        (Self { up, frames }, std::sync::Arc::new(mac))
    }

    fn nodes_sent(&self) -> Vec<Nodes> {
        let frames =
            self.frames.try_iter().map(|bytes| urf::ax25::codec::Frame::parse(&bytes).unwrap());
        frames
            .inspect(|frame| assert_eq!(*frame.dst_id(), id("NODES")))
            .map(|frame| Nodes::parse(frame.info()).unwrap())
            .collect()
    }
}

struct Announcing {
    router: Router,
    start: Instant,
    vhf: Modem,
    uhf: Modem,
}

impl Announcing {
    fn over(over: OverPorts) -> Self {
        Self::with_vhf_every(over, None)
    }

    fn with_vhf_every(over: OverPorts, broadcast_interval: Option<Duration>) -> Self {
        let (vhf, vhf_mac) = Modem::down("vhf");
        let (uhf, uhf_mac) = Modem::down("uhf");
        let macs = BTreeMap::from([(port::num(1), vhf_mac), (port::num(2), uhf_mac)]);
        let (switch, _mgmt_rx) = over(std::sync::Arc::new(macs), id("KZ2X-10"));
        let (_commands, commands_rx) = crossbeam_channel::unbounded();
        let setup = Setup {
            switch,
            node: id("KZ2X-10"),
            alias: Alias::new("KZNODE").unwrap(),
            addresses: BTreeSet::from([id("KZ2X-7")]),
            config: test_config(),
            routes: vec![],
            ports: BTreeMap::from([
                (port::num(1), PortNetrom { broadcast_interval, ..PortNetrom::default() }),
                (port::num(2), PortNetrom::default()),
            ]),
            tap: crossbeam_channel::never(),
        };
        let start = Instant::now();
        let mut router = Router::new(setup, commands_rx, start);
        router.table.advertise(id("KZ2X-7"), Alias::new("KZBBS").unwrap(), quality(200));
        Self { router, start, vhf, uhf }
    }

    fn answered(over: OverPorts) -> (Self, crate::listener::Arrivals) {
        let node = Self::over(over);
        let calls = listening_at(&node.router, "KZ2X-10");
        (node, calls)
    }

    fn answered_with_vhf_every(seconds: u64) -> (Self, crate::listener::Arrivals) {
        let every = Some(Duration::from_secs(seconds));
        let node = Self::with_vhf_every(switch::Handle::new, every);
        let calls = listening_at(&node.router, "KZ2X-10");
        (node, calls)
    }

    fn hears_w1aa_on_uhf(&mut self) {
        let via = Via { id: id("K7ABC"), port: port::num(2) };
        hears_nodes(&mut self.router, via, &[("W1AA", "HQ", 200)]);
    }

    fn sent_at(&mut self, seconds: u64) -> [Vec<Nodes>; 2] {
        let now = self.start + Duration::from_secs(seconds);
        assert!(self.router.step(Picked::Nothing, now));
        [self.vhf.nodes_sent(), self.uhf.nodes_sent()]
    }
}

fn nodes_of_kz2x() -> Vec<Nodes> {
    let bbs = urf::netrom::codec::nodes::NodesEntry {
        destination: id("KZ2X-7"),
        alias: Alias::new("KZBBS").unwrap(),
        best_neighbor: id("KZ2X-10"),
        quality: Some(quality(200)),
    };
    vec![Nodes { alias: Alias::new("KZNODE").unwrap(), entries: vec![bbs] }]
}

#[test]
fn nodes_first_goes_out_on_each_port_when_its_modem_is_there_and_once() {
    let (mut node, _calls) = Announcing::answered(switch::Handle::new);
    assert_eq!(node.sent_at(0), [vec![], vec![]]);
    assert_eq!(node.sent_at(59), [vec![], vec![]], "no modem yet");

    node.vhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(60), [nodes_of_kz2x(), vec![]]);
    assert_eq!(node.sent_at(61), [vec![], vec![]]);

    node.uhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(90), [vec![], nodes_of_kz2x()]);
    assert_eq!(node.sent_at(91), [vec![], vec![]]);
}

#[test]
fn nodes_goes_out_again_on_a_port_whose_modem_went_away_and_came_back() {
    let (mut node, _calls) = Announcing::answered(switch::Handle::new);
    node.vhf.up.send(true).unwrap();
    node.uhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(0), [nodes_of_kz2x(), nodes_of_kz2x()]);

    node.vhf.up.send(false).unwrap();
    assert_eq!(node.sent_at(10), [vec![], vec![]]);
    node.vhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(20), [nodes_of_kz2x(), vec![]]);
}

#[test]
fn nodes_goes_out_every_interval_on_the_ports_whose_modems_are_there() {
    let (mut node, _calls) = Announcing::answered(switch::Handle::new);
    node.vhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(1), [nodes_of_kz2x(), vec![]]);
    assert_eq!(node.sent_at(299), [vec![], vec![]]);
    assert_eq!(node.sent_at(300), [nodes_of_kz2x(), vec![]]);
    assert_eq!(node.sent_at(599), [vec![], vec![]]);
    assert_eq!(node.sent_at(600), [nodes_of_kz2x(), vec![]]);
}

#[test]
fn nodes_goes_out_at_a_ports_own_interval_and_at_the_nodes_on_a_port_without_one() {
    let (mut node, _calls) = Announcing::answered_with_vhf_every(100);
    node.vhf.up.send(true).unwrap();
    node.uhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(0), [nodes_of_kz2x(), nodes_of_kz2x()]);
    assert_eq!(node.sent_at(99), [vec![], vec![]]);
    assert_eq!(node.sent_at(100), [nodes_of_kz2x(), vec![]]);
    assert_eq!(node.sent_at(199), [vec![], vec![]]);
    assert_eq!(node.sent_at(200), [nodes_of_kz2x(), vec![]]);
    assert_eq!(node.sent_at(300), [nodes_of_kz2x(), nodes_of_kz2x()]);
    assert_eq!(node.sent_at(400), [nodes_of_kz2x(), vec![]]);
}

#[test]
fn nodes_first_goes_out_at_once_on_a_port_with_its_own_interval_when_its_modem_is_there() {
    let (mut node, _calls) = Announcing::answered_with_vhf_every(100);
    assert_eq!(node.sent_at(59), [vec![], vec![]]);
    node.vhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(60), [nodes_of_kz2x(), vec![]]);
    assert_eq!(node.sent_at(61), [vec![], vec![]]);
    assert_eq!(node.sent_at(100), [nodes_of_kz2x(), vec![]]);
}

#[test]
fn nodes_goes_out_once_on_a_port_whose_modem_comes_as_its_interval_ends() {
    let (mut node, _calls) = Announcing::answered_with_vhf_every(100);
    node.vhf.up.send(true).unwrap();
    node.uhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(300), [nodes_of_kz2x(), nodes_of_kz2x()]);
}

#[test]
fn nodes_goes_out_on_every_port_at_once_when_the_node_is_to_be_announced_again() {
    let (mut node, _calls) = Announcing::answered_with_vhf_every(100);
    node.vhf.up.send(true).unwrap();
    node.uhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(0), [nodes_of_kz2x(), nodes_of_kz2x()]);
    let asked = node.start + Duration::from_secs(10);
    assert!(node.router.step(Picked::Command(Command::Announce), asked));
    assert_eq!(node.sent_at(11), [nodes_of_kz2x(), nodes_of_kz2x()]);
    assert_eq!(node.sent_at(12), [vec![], vec![]]);
}

#[test]
fn routes_age_at_the_nodes_interval_and_not_at_a_ports_own() {
    let (mut node, _calls) = Announcing::answered_with_vhf_every(50);
    node.vhf.up.send(true).unwrap();
    node.hears_w1aa_on_uhf();
    let mut left_at = |seconds| {
        node.sent_at(seconds);
        let route = node.router.table.find("W1AA")?.routes().first()?;
        match route.obsolescence {
            Obsolescence::Count(left) => Some(left.get()),
            Obsolescence::Locked => None,
        }
    };
    let expected = [
        (50, Some(6)),
        (100, Some(6)),
        (299, Some(6)),
        (300, Some(5)),
        (350, Some(5)),
        (600, Some(4)),
        (900, Some(3)),
        (1200, Some(2)),
        (1500, Some(1)),
        (1799, Some(1)),
        (1800, None),
    ];
    for (seconds, left) in expected {
        assert_eq!(left_at(seconds), left, "{seconds} s");
    }
}

#[test]
fn a_route_dropped_as_a_broadcast_falls_due_is_not_in_the_broadcast() {
    let (mut node, _calls) = Announcing::answered_with_vhf_every(1800);
    node.vhf.up.send(true).unwrap();
    node.hears_w1aa_on_uhf();
    let [on_vhf, _] = node.sent_at(0);
    assert_ne!(on_vhf, nodes_of_kz2x(), "W1AA is in it");
    for seconds in [300, 600, 900, 1200, 1500] {
        assert_eq!(node.sent_at(seconds)[0], vec![]);
    }
    assert_eq!(node.sent_at(1800)[0], nodes_of_kz2x());
}

#[test]
fn nodes_first_goes_out_once_the_ports_are_started_when_the_modem_was_there_before() {
    let (mut node, _calls) = Announcing::answered(switch::Handle::waiting);
    node.vhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(0), [vec![], vec![]]);
    node.router.switch.start_ports();
    assert_eq!(node.sent_at(1), [nodes_of_kz2x(), vec![]]);
}

#[test]
fn nodes_first_goes_out_once_something_answers_at_the_node_when_the_modem_was_there_before() {
    let mut node = Announcing::over(switch::Handle::new);
    node.vhf.up.send(true).unwrap();
    assert_eq!(node.sent_at(0), [vec![], vec![]]);
    let _calls = listening_at(&node.router, "KZ2X-10");
    assert_eq!(node.sent_at(1), [nodes_of_kz2x(), vec![]]);
}

fn switch_with_no_room(node: station::Id) -> switch::Handle {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mac = std::sync::Arc::new(port::Mac::for_tests("uhf", node, tx));
    let ports = std::sync::Arc::new(BTreeMap::from([(port::num(2), mac)]));
    let (switch, _mgmt_rx) = switch::Handle::with_max_links(ports, 0);
    switch.start_ports();
    switch
}

#[test]
fn an_inp3_neighbor_whose_link_there_was_no_room_for_is_called_again_30_s_later() {
    let mut c = inp3_node("VK3XX", "VK2DOT");
    let start = c.router.now;
    let with_room = std::mem::replace(&mut c.router.switch, switch_with_no_room(id("VK3XX")));
    c.router.begin();
    c.router.switch = with_room;
    assert!(c.router.step(Picked::Nothing, start + Duration::from_secs(29)));
    assert_eq!(calls_placed(&c), vec![]);
    assert!(c.router.step(Picked::Nothing, start + Duration::from_secs(30)));
    assert_eq!(calls_placed(&c), vec![std::num::NonZeroU8::new(2)]);
}

#[test]
fn an_inp3_neighbor_removed_after_its_link_goes_is_not_called_again() {
    let mut c = inp3_node("VK3XX", "VK2DOT");
    let start = c.router.now;
    c.router.begin();
    assert_eq!(calls_placed(&c), vec![std::num::NonZeroU8::new(2)]);
    assert!(c.router.step(Picked::Nothing, start));
    let removed = RouteCommand::Unlock(Via { id: id("VK2DOT"), port: port::num(2) });
    assert!(c.router.step(Picked::Command(Command::Route(removed)), start));
    assert!(c.router.step(Picked::Nothing, start + Duration::from_secs(30)));
    assert_eq!(calls_placed(&c), vec![]);
}

#[test]
fn a_neighbor_a_route_names_is_called_with_two_tries_at_start_and_30_s_after_its_link_goes() {
    let two = std::num::NonZeroU8::new(2);
    let mut c = node_with_route("VK3XX", route_to("VK2DOT"));
    let start = c.router.now;
    c.router.begin();
    assert_eq!(calls_placed(&c), vec![two]);
    assert!(c.router.step(Picked::Nothing, start));
    assert!(c.router.step(Picked::Nothing, start + Duration::from_secs(29)));
    assert_eq!(calls_placed(&c), vec![]);
    assert!(c.router.step(Picked::Nothing, start + Duration::from_secs(30)));
    assert_eq!(calls_placed(&c), vec![two]);
}

#[test]
fn a_neighbor_a_route_first_names_while_the_router_runs_is_called_at_once() {
    let mut c = inp3_node("VK3XX", "VK2DOT");
    let (told, _switch_told) = crossbeam_channel::bounded(1);
    c.router.on_command(Command::Route(RouteCommand::Lock { route: route_to("N0L"), told }));
    assert_eq!(calls_placed(&c), vec![std::num::NonZeroU8::new(2)]);
}

#[test]
fn a_neighbor_whose_route_is_removed_is_let_go_after_five_quiet_minutes() {
    let mut c = node_with_route("VK3XX", route_to("VK2DOT"));
    let start = c.router.now;
    let at = |seconds| start + Duration::from_secs(seconds);
    c.router.begin();
    c.placed();
    assert!(c.router.step(Picked::Nothing, at(0)));
    assert!(c.router.step(Picked::Nothing, at(3600)));
    assert_eq!(c.written(), vec![]);

    let removed = RouteCommand::Unlock(Via { id: id("VK2DOT"), port: port::num(2) });
    assert!(c.router.step(Picked::Command(Command::Route(removed)), at(3600)));
    assert!(c.router.step(Picked::Nothing, at(3899)));
    assert_eq!(c.written(), vec![]);
    assert!(c.router.step(Picked::Nothing, at(3900)));
    assert_eq!(c.written(), [Request::Disconnect(None)]);
}

#[test]
fn a_neighbor_whose_route_no_longer_asks_for_inp3_is_kept_up_all_the_same() {
    let mut c = inp3_node("VK3XX", "VK2DOT");
    let (vk2dot, session) = session::attach();
    c.router.links.adopt(c.key(id("VK2DOT")), session);
    let (told, _switch_told) = crossbeam_channel::bounded(1);
    c.router.on_command(Command::Route(RouteCommand::Lock { route: route_to("VK2DOT"), told }));
    left_quiet(&mut c.router);
    assert!(!let_go(&vk2dot));
    let known: Vec<_> =
        c.router.snapshot().neighbors.iter().map(|n| (n.station, n.locked, n.inp3)).collect();
    assert_eq!(known, [(id("VK2DOT"), true, false)]);
}

#[test]
fn a_neighbor_made_an_inp3_one_while_its_link_is_up_is_measured_at_once() {
    let mut c = inp3_node("VK3XX", "VK2DOT");
    let via = Via { id: id("N0L"), port: port::num(2) };
    let (n0l, session) = session::attach();
    c.router.links.adopt(c.key(via.id), session);
    let route = StaticRoute {
        neighbor: via.id,
        port: via.port,
        quality: None,
        inp3: Some(Default::default()),
    };
    let (told, _switch_told) = crossbeam_channel::bounded(1);
    c.router.on_command(Command::Route(RouteCommand::Lock { route, told }));
    let asked: Vec<station::Id> =
        netrom_frames_sent(&n0l).iter().map(|frame| frame.network.destination().id()).collect();
    assert_eq!(asked, [inp3::l3rtt()]);
}

#[test]
fn a_neighbor_a_route_names_as_its_quiet_link_ends_is_called_at_once() {
    let mut c = inp3_node("VK3XX", "VK2DOT");
    let start = c.router.now;
    let via = Via { id: id("N0L"), port: port::num(2) };
    let (n0l, session) = session::attach();
    c.router.links.adopt(c.key(via.id), session);
    assert!(c.router.step(Picked::Nothing, start));
    let quiet = start + Duration::from_secs(300);
    assert!(c.router.step(Picked::Nothing, quiet));
    assert_eq!(n0l.all_asked(), [Request::Disconnect(None)]);
    let route = StaticRoute {
        neighbor: via.id,
        port: via.port,
        quality: None,
        inp3: Some(Default::default()),
    };
    let (told, _switch_told) = crossbeam_channel::bounded(1);
    n0l.send_closed(session::Closed::Normal);
    c.router.on_command(Command::Route(RouteCommand::Lock { route, told }));
    assert!(c.router.step(Picked::Nothing, quiet));
    assert!(c.router.step(Picked::Nothing, quiet + Duration::from_secs(30)));
    assert_eq!(calls_placed(&c), vec![std::num::NonZeroU8::new(2)]);
}

#[test]
fn a_circuit_asked_for_where_nobody_listens_yet_is_not_answered_until_asked_for_again() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let bound = router.switch.listeners().bind(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(call("NJ7P-1")),
        crate::listener::Ports::Every,
        crate::listener::Takes::Rest,
    );
    let (attachment, session) = session::attach();
    let neighbor = Via { id: call("VK2AAA"), port: small };
    router.links.adopt(link_to(neighbor), session);
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: call("VK2AAA-3"),
        node: call("VK2AAA"),
        t1: None,
    };
    let asking = Frame::new(
        NetworkHeader::new(call("VK2AAA").into(), call("NJ7P-1").into(), 7),
        &TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest),
        &request.encode(),
    );
    router.on_local(neighbor, &asking);
    assert_eq!(netrom_frames_sent(&attachment), vec![]);
    assert_eq!(router.circuits.iter().count(), 0);

    let calls = router.switch.listeners().listen(bound).expect("nobody listens on it yet");
    router.on_local(neighbor, &asking);
    assert!(calls.try_take().is_some());
    assert_eq!(router.circuits.iter().count(), 1);
}

#[test]
fn a_circuit_asked_for_at_an_address_only_the_identity_names_is_refused_and_not_sent_on() {
    let (mut router, small, _large, _frames) = test_router();
    let (attachment, session) = session::attach();
    let neighbor = Via { id: id("VK2AAA"), port: small };
    router.links.adopt(link_to(neighbor), session);
    router.on_command(Command::Addresses(Addresses::Further([id("NJ7P-5")].into())));
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: id("VK2AAA-3"),
        node: id("VK2AAA"),
        t1: None,
    };
    let asking = Frame::new(
        NetworkHeader::new(id("VK2AAA").into(), id("NJ7P-5").into(), 7),
        &TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest),
        &request.encode(),
    );
    router.route(neighbor, asking);
    assert_eq!(
        netrom_frames_sent(&attachment),
        [Frame::new(
            NetworkHeader::new(id("NJ7P-5").into(), id("VK2AAA").into(), 7),
            &TransportHeader::new(5, 9, 1, 1, Opcode::ConnectAck).with_flags(false, false, true),
            b""
        )]
    );
}

#[test]
fn the_addresses_the_router_starts_with_are_the_stations_own() {
    let (router, _small, _large, _frames) = test_router();
    assert!(router.table.is_our_own(id("NJ7P-1")));
    assert!(router.table.is_our_own(id("NJ7P-6")));
    assert!(!router.table.is_our_own(id("NJ7P-5")));
}

#[tokio::test]
async fn a_node_that_disconnects_a_circuit_held_abandons_it() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let (_listener, calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(call("NJ7P-2")),
        crate::listener::Ports::Every,
    );
    let (_attachment, session) = session::attach();
    let neighbor = Via { id: call("VK2BBB"), port: small };
    router.links.adopt(link_to(neighbor), session);
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: call("VK2AAA-3"),
        node: call("VK2AAA"),
        t1: None,
    };
    let from_vk2aaa = |transport: TransportHeader, info: &[u8]| {
        Frame::new(
            NetworkHeader::new(call("VK2AAA").into(), call("NJ7P-2").into(), 7),
            &transport,
            info,
        )
    };
    let asking = TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest);
    router.on_local(neighbor, &from_vk2aaa(asking, &request.encode()));
    let Some(crate::listener::Incoming::Circuit { window, through, mut held, .. }) =
        calls.try_take()
    else {
        panic!("a NET/ROM call is offered held");
    };
    assert_eq!((window, through), (4, LinkKey::between(small, "VK2BBB", "NJ7P-1")));
    let leaving = TransportHeader::new(1, 1, 5, 9, Opcode::DisconnectRequest);
    router.on_local(neighbor, &from_vk2aaa(leaving, b""));
    assert_eq!(held.abandoned().await, session::Closed::Normal);
}

fn asked_by(user: &str, dialled: &str) -> Frame {
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: id(user),
        node: id("VK2AAA"),
        t1: None,
    };
    Frame::new(
        NetworkHeader::new(id("VK2AAA").into(), id(dialled).into(), 7),
        &TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest),
        &request.encode(),
    )
}

fn answers(
    router: &mut Router,
    calls: &crate::listener::Arrivals,
) -> (station::Id, session::Session) {
    let Some(Incoming::Circuit { user, held, .. }) = calls.try_take() else {
        panic!("a NET/ROM call is offered held");
    };
    let mut answered = held.answer();
    assert!(router.step(Picked::Nothing, router.now));
    let mut session = answered.try_recv().expect("answered").expect("accepted");
    assert!(matches!(session.try_recv(), Some(Received::Connected(_))));
    (user, session)
}

fn acknowledgment_of_the_request(local: CircuitId) -> Frame {
    Frame::new(
        NetworkHeader::new(id("NJ7P-1").into(), id("VK2AAA").into(), 7),
        &TransportHeader::new(5, 9, local.index, local.id, Opcode::ConnectAck),
        &[4],
    )
}

#[test]
fn a_connect_request_repeated_is_acknowledged_again_and_changes_nothing() {
    let (mut router, small, _large, _frames) = test_router();
    let calls = listening_at(&router, "NJ7P-1");
    let via = Via { id: id("VK2AAA"), port: small };
    let (to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-1"));
    let (user, mut session) = answers(&mut router, &calls);
    assert_eq!(user, id("VK2AAA-3"));
    let first = CircuitId::new(1, 1);
    let banner = Request::Data { pid: Pid::NetRom, data: Bytes::from_static(b"hello") };
    assert!(router.step(Picked::Session(first, Ok(banner)), router.now));
    let sent = netrom_frames_sent(&to_a);
    assert_eq!(sent.len(), 2, "the acknowledgment and the banner");
    assert_eq!(sent[0], acknowledgment_of_the_request(first));

    router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-1"));
    assert_eq!(netrom_frames_sent(&to_a), [acknowledgment_of_the_request(first)]);
    assert!(calls.try_take().is_none());
    assert_eq!(session.try_recv(), None);
    assert_eq!(router.circuits.len(), 1);
}

#[test]
fn a_connect_request_from_another_user_ends_the_circuit_of_that_name_and_rings() {
    let (mut router, small, _large, _frames) = test_router();
    let calls = listening_at(&router, "NJ7P-1");
    let via = Via { id: id("VK2AAA"), port: small };
    let (to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-1"));
    let (_, mut session) = answers(&mut router, &calls);
    let _ = netrom_frames_sent(&to_a);

    router.on_local(via, &asked_by("VK2AAA-4", "NJ7P-1"));
    assert_eq!(session.try_recv(), Some(Received::Closed(session::Closed::Reset)));
    let (user, _second) = answers(&mut router, &calls);
    assert_eq!(user, id("VK2AAA-4"));
    let second = CircuitId::new(2, 2);
    assert_eq!(netrom_frames_sent(&to_a), [acknowledgment_of_the_request(second)]);
    assert_eq!(router.circuits.len(), 1);
}

#[test]
fn a_connect_request_to_another_address_ends_the_circuit_of_that_name_and_rings() {
    let (mut router, small, _large, _frames) = test_router();
    let calls = listening_at(&router, "NJ7P-1");
    let calls_to_another = listening_at(&router, "NJ7P-6");
    let via = Via { id: id("VK2AAA"), port: small };
    let (_to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-1"));
    let (_, mut session) = answers(&mut router, &calls);

    router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-6"));
    assert_eq!(session.try_recv(), Some(Received::Closed(session::Closed::Reset)));
    let (user, _second) = answers(&mut router, &calls_to_another);
    assert_eq!(user, id("VK2AAA-3"));
    assert_eq!(router.circuits.len(), 1);
}

#[test]
fn a_connect_request_after_information_ends_the_circuit_of_that_name_and_rings() {
    let (mut router, small, _large, _frames) = test_router();
    let calls = listening_at(&router, "NJ7P-1");
    let via = Via { id: id("VK2AAA"), port: small };
    let (to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-1"));
    let (_, mut session) = answers(&mut router, &calls);
    let first = CircuitId::new(1, 1);
    router.on_local(via, &said_on(first, via, Opcode::Information, (0, 0), b"list"));
    let typed = Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"list") };
    assert_eq!(session.try_recv(), Some(typed));
    let _ = netrom_frames_sent(&to_a);

    router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-1"));
    assert_eq!(session.try_recv(), Some(Received::Closed(session::Closed::Reset)));
    let (user, _second) = answers(&mut router, &calls);
    assert_eq!(user, id("VK2AAA-3"));
    let second = CircuitId::new(2, 2);
    assert_eq!(netrom_frames_sent(&to_a), [acknowledgment_of_the_request(second)]);
}

#[test]
fn a_connect_request_after_our_information_was_acknowledged_ends_the_circuit_and_rings() {
    let (mut router, small, _large, _frames) = test_router();
    let calls = listening_at(&router, "NJ7P-1");
    let via = Via { id: id("VK2AAA"), port: small };
    let (_to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-1"));
    let (_, mut session) = answers(&mut router, &calls);
    let first = CircuitId::new(1, 1);
    let banner = Request::Data { pid: Pid::NetRom, data: Bytes::from_static(b"hello") };
    assert!(router.step(Picked::Session(first, Ok(banner)), router.now));
    router.on_local(via, &said_on(first, via, Opcode::InformationAck, (0, 1), b""));

    router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-1"));
    assert_eq!(session.try_recv(), Some(Received::Closed(session::Closed::Reset)));
    let (user, _second) = answers(&mut router, &calls);
    assert_eq!(user, id("VK2AAA-3"));
}

#[tokio::test]
async fn a_connect_request_from_another_user_takes_the_place_of_one_not_answered_yet() {
    let (mut router, small, _large, _frames) = test_router();
    let calls = listening_at(&router, "NJ7P-1");
    let via = Via { id: id("VK2AAA"), port: small };
    let (_to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-1"));
    let Some(Incoming::Circuit { mut held, .. }) = calls.try_take() else {
        panic!("a NET/ROM call is offered held");
    };

    router.on_local(via, &asked_by("VK2AAA-4", "NJ7P-1"));
    assert_eq!(held.abandoned().await, session::Closed::Normal);
    let (user, _second) = answers(&mut router, &calls);
    assert_eq!(user, id("VK2AAA-4"));
    assert_eq!(router.circuits.len(), 1);
}

#[test]
fn a_circuit_asked_of_us_at_an_application_callsign_is_answered_from_it() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let (_listener, calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(call("NJ7P-2")),
        crate::listener::Ports::Every,
    );
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(Via { id: call("VK2AAA"), port: small }), session);
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: call("VK2AAA-3"),
        node: call("VK2AAA"),
        t1: None,
    };
    for (dialled, index, id) in [("NJ7P-2", 5, 9), ("NJ7P-3", 6, 10)] {
        router.on_local(
            Via { id: call("VK2AAA"), port: small },
            &Frame::new(
                NetworkHeader::new(call("VK2AAA").into(), call(dialled).into(), 7),
                &TransportHeader::new(index, id, 0, 0, Opcode::ConnectRequest),
                &request.encode(),
            ),
        );
    }
    let crate::listener::Incoming::Circuit { held, .. } =
        calls.try_take().expect("offered to the application's listener")
    else {
        panic!("a NET/ROM call is offered held");
    };
    let mut answered = held.answer();
    assert!(router.step(Picked::Nothing, router.now));
    let mut session = answered.try_recv().expect("answered").expect("accepted");
    assert_eq!(
        session.try_recv(),
        Some(Received::Connected(Established::Netrom {
            window: std::num::NonZeroU8::new(4).expect("a window"),
            through: Some(LinkKey::between(small, "VK2AAA", "NJ7P-1")),
        }))
    );
    assert_eq!(
        netrom_frames_sent(&attachment),
        vec![
            Frame::new(
                NetworkHeader::new(call("NJ7P-3").into(), call("VK2AAA").into(), 7),
                &TransportHeader::new(6, 10, 2, 2, Opcode::ConnectAck)
                    .with_flags(false, false, true),
                b""
            ),
            Frame::new(
                NetworkHeader::new(call("NJ7P-2").into(), call("VK2AAA").into(), 7),
                &TransportHeader::new(5, 9, 1, 1, Opcode::ConnectAck),
                &[4]
            ),
        ]
    );

    let now = router.now;
    let data = Request::Data { pid: Pid::NetRom, data: Bytes::from_static(b"hi") };
    assert!(router.step(Picked::Session(CircuitId::new(1, 1), Ok(data)), now));
    assert_eq!(
        netrom_frames_sent(&attachment),
        vec![Frame::new(
            NetworkHeader::new(call("NJ7P-2").into(), call("VK2AAA").into(), 7),
            &TransportHeader::new(5, 9, 0, 0, Opcode::Information),
            b"hi"
        )]
    );
}

#[test]
fn a_frame_off_a_port_with_netrom_off_is_neither_passed_on_nor_offered_and_its_link_is_let_go() {
    let (mut router, small, large, _frames) = test_router();
    router.ports.remove(&large);
    let calls = listening_at(&router, "NJ7P-1");
    let (to_vk2bbb, onward) = session::attach();
    router.links.adopt(link_to(Via { id: id("VK2BBB"), port: small }), onward);
    let off_the_port = |frame: &Frame| {
        let (link, session) = session::attach();
        let key = LinkKey::between(large, "VK2AAA", "NJ7P-1");
        (link, Tapped { key, data: Bytes::from(frame.encode()), session: Some(session) })
    };

    for dialled in ["VK2BBB", "NJ7P-1"] {
        let (link, tapped) = off_the_port(&asked_by("VK2AAA-3", dialled));
        router.on_tapped(tapped);
        assert!(link.gone(), "to {dialled}");
    }

    assert_eq!(netrom_frames_sent(&to_vk2bbb), []);
    assert!(calls.try_take().is_none());
    assert!(router.circuits.is_empty());
}

#[test]
fn a_call_by_a_first_neighbor_on_a_port_with_netrom_off_has_no_route() {
    let (mut router, _small, large, _frames) = test_router();
    router.ports.remove(&large);
    let through = Some(FirstHop { neighbor: id("VK2AAA"), port: Some(large) });
    let (placed, _caller) =
        places(&mut router, Call { through, ..calling(id("VK2AAA"), id("N7LEM")) });
    assert_eq!(placed, Err(NotPlaced::NoRoute));
    assert!(router.circuits.is_empty());
}

fn quality(q: u8) -> Quality {
    Quality::new(q).expect("a quality")
}

fn hears_nodes(router: &mut Router, from: Via<port::Num>, nodes: &[(&str, &str, u8)]) {
    let entries = nodes.iter().map(|&(node, alias, q)| urf::netrom::codec::nodes::NodesEntry {
        destination: id(node),
        alias: Alias::new(alias).expect("an alias"),
        best_neighbor: from.id,
        quality: Quality::new(q),
    });
    let nodes = Nodes { alias: Alias::BLANK, entries: entries.collect() };
    let policy = PortPolicy { quality: quality(200), normalize: false };
    router.table.heard_nodes(from, policy, &nodes);
}

fn places(router: &mut Router, call: Call) -> (Result<station::Id, NotPlaced>, session::Session) {
    let (attachment, session) = session::attach();
    let (place, mut placed) = tokio::sync::oneshot::channel();
    router.on_command(Command::Connect { call, session: Box::new(attachment), placed: place });
    (placed.try_recv().expect("answered").map(|reached| reached.node), session)
}

fn to_alias(alias: &str, through: Option<FirstHop>) -> Call {
    let called = netrom::wire::Called::Alias(Alias::new(alias).expect("an alias"));
    Call { called, through, ..calling(id("W1AW"), id("N7LEM")) }
}

#[test]
fn an_alias_is_the_best_routed_node_that_advertises_it() {
    let (mut router, small, _large, _frames) = test_router();
    let (a, b) = (Via { id: id("VK2AAA"), port: small }, Via { id: id("VK2BBB"), port: small });
    hears_nodes(&mut router, a, &[("W1AW", "BBS", 100), ("K7ABC", "BBS", 150)]);
    hears_nodes(&mut router, b, &[("W1AW", "BBS", 120), ("K1ABC", "BBS", 150)]);
    let placed = |router: &mut Router, call| places(router, call).0;
    assert_eq!(placed(&mut router, to_alias("BBS", None)), Ok(id("K1ABC")), "a tie: the lowest");
    let through = |neighbor: &str| Some(FirstHop { neighbor: id(neighbor), port: None });
    assert_eq!(placed(&mut router, to_alias("BBS", through("VK2AAA"))), Ok(id("K7ABC")));
    assert_eq!(placed(&mut router, to_alias("CHAT", None)), Err(NotPlaced::NoRoute));
    let nowhere = placed(&mut router, to_alias("BBS", through("VK2CCC")));
    assert_eq!(nowhere, Err(NotPlaced::NoRoute));
}

#[test]
fn an_alias_of_this_node_is_called_here_unless_a_first_neighbor_is_given() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    router.on_command(Command::Addresses(Addresses::Further([id("NJ7P-2")].into())));
    router.table.advertise(id("NJ7P-2"), Alias::new("BBS").expect("an alias"), quality(200));
    hears_nodes(&mut router, via, &[("W1AW", "BBS", 100)]);
    assert_eq!(places(&mut router, to_alias("BBS", None)).0, Ok(id("NJ7P-2")));
    assert_eq!(router.circuits.len(), 0);
    let through = Some(FirstHop { neighbor: via.id, port: Some(small) });
    assert_eq!(places(&mut router, to_alias("BBS", through)).0, Ok(id("W1AW")));
    assert_eq!(router.circuits.len(), 1);
}

#[test]
fn a_call_comes_from_the_address_it_is_placed_at_if_that_is_the_stations_own_else_from_the_node() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    hears_nodes(&mut router, via, &[("W1AW", "BBS", 100)]);
    let (to_neighbor, link) = session::attach();
    router.links.adopt(link_to(via), link);
    for (from, origin) in
        [(None, "NJ7P-1"), (Some(id("NJ7P-6")), "NJ7P-6"), (Some(id("NJ7P-5")), "NJ7P-1")]
    {
        let call = Call { from, ..calling(id("W1AW"), id("N7LEM")) };
        let (_placed, _caller) = places(&mut router, call);
        let sent = netrom_frames_sent(&to_neighbor);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].network, NetworkHeader::new(id(origin).into(), id("W1AW").into(), 7));
        let asked = urf::netrom::codec::header::ConnectRequestInfo::parse(sent[0].info()).unwrap();
        assert_eq!((asked.user, asked.node), (id("N7LEM"), id(origin)));
    }
}

#[test]
fn a_call_names_the_link_its_first_neighbor_placed_to_another_of_our_addresses() {
    let (mut router, small, _large, _frames) = test_router();
    let key = LinkKey::between(small, "VK2AAA", "NJ7P-5");
    let (_link, session) = session::attach();
    let data = Bytes::from_static(&[inp3::RIF_SIGNATURE]);
    let tapped = Tapped { key, data, session: Some(session) };
    assert!(router.step(Picked::Tap(FromLink::Frame(tapped)), router.now));
    let (placed, mut caller) = places(&mut router, calling(id("VK2AAA"), id("N7LEM")));
    assert_eq!(placed, Ok(id("VK2AAA")));
    let told: Vec<Received> = std::iter::from_fn(|| caller.try_recv()).collect();
    assert_eq!(
        told,
        [
            Received::Progress(Progress::Linked(key)),
            Received::Progress(Progress::Attempt { number: 1, of: 6 }),
        ]
    );
}

#[test]
fn a_call_goes_by_the_first_neighbor_it_names_whatever_the_table_says() {
    let (mut router, small, large, _frames) = test_router();
    let (a, b) = (Via { id: id("VK2AAA"), port: small }, Via { id: id("VK2BBB"), port: small });
    hears_nodes(&mut router, a, &[("W1AW", "BBS", 100)]);
    let (to_a, link_a) = session::attach();
    router.links.adopt(link_to(a), link_a);
    let (to_b, link_b) = session::attach();
    router.links.adopt(link_to(b), link_b);
    let through = Some(FirstHop { neighbor: b.id, port: None });
    let call = Call { through, ..calling(id("W1AW"), id("N7LEM")) };
    let (placed, mut caller) = places(&mut router, call);
    assert_eq!(placed, Ok(id("W1AW")));
    assert_eq!(netrom_frames_sent(&to_a), vec![]);
    let sent = netrom_frames_sent(&to_b);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].transport().unwrap().0.opcode(), Opcode::ConnectRequest);
    while caller.try_recv().is_some() {}
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let ack = TransportHeader::new(circuit.index, circuit.id, 5, 9, Opcode::ConnectAck);
    let network = NetworkHeader::new(id("W1AW").into(), id("NJ7P-1").into(), 7);
    router.on_local(b, &Frame::new(network, &ack, &[2]));
    let window = std::num::NonZeroU8::new(2).expect("a window");
    let up = Received::Connected(Established::Netrom { window, through: Some(link_to(b)) });
    assert_eq!(caller.try_recv(), Some(up));

    lose_link(&mut router, b);
    assert_eq!(router.hop(circuit, id("W1AW")), Some(a), "another route carries it on");

    router.table.lock(Via { id: b.id, port: large }, quality(200));
    let call = Call { through, ..calling(id("W1AW"), id("N7LEM")) };
    assert_eq!(places(&mut router, call).0, Err(NotPlaced::SeveralPorts));
}

fn bounded<const LEAST: u32, const MOST: u32>(n: u32) -> urf::packet::wire::Bounded<LEAST, MOST> {
    urf::packet::wire::Bounded::new(n).unwrap()
}

fn asked_for() -> Settings<Setting> {
    Settings::new(vec![
        Setting::Window(bounded(3)),
        Setting::T1(Duration::from_secs(900)),
        Setting::N2(bounded(2)),
        Setting::Busy(Duration::from_secs(30)),
        Setting::Idle(Some(Duration::from_secs(60))),
        Setting::Paclen(bounded(100)),
    ])
    .unwrap()
}

#[test]
fn a_circuit_is_run_by_the_options_it_is_asked_for_with() {
    let (router, _small, _large, _frames) = test_router();
    let expected = transport::Params {
        window: transport::Window::new(3).unwrap(),
        paclen: NonZeroUsize::new(100).unwrap(),
        n2: 2,
        ack_delay: Duration::from_secs(1),
        min_rto: Duration::from_secs(900),
        max_rto: Duration::from_secs(900),
        busy: Some(Duration::from_secs(30)),
        idle: Some(Duration::from_secs(60)),
    };
    assert_eq!(tuned(&router.params, &asked_for()), expected);
    let long = Settings::new(vec![Setting::Paclen(bounded(1000))]).unwrap();
    assert_eq!(tuned(&router.params, &long), router.params, "never more than a frame carries");
}

#[test]
fn a_circuit_idle_for_as_long_as_its_option_allows_is_disconnected() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    let call = Call { settings: asked_for(), ..calling(via.id, id("N7LEM")) };
    let (_, mut caller) = places(&mut router, call);
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let network = NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7);
    let says = |opcode| {
        Frame::new(
            network.clone(),
            &TransportHeader::new(circuit.index, circuit.id, 5, 9, opcode),
            &[2],
        )
    };
    router.on_local(via, &says(Opcode::ConnectAck));
    let _ = netrom_frames_sent(&to_a);
    while caller.try_recv().is_some() {}
    router.now += Duration::from_secs(60);
    router.fire_timers();
    let sent = netrom_frames_sent(&to_a);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].transport().unwrap().0.opcode(), Opcode::DisconnectRequest);
    router.on_local(via, &says(Opcode::DisconnectAck));
    assert_eq!(caller.try_recv(), Some(Received::Closed(session::Closed::Idle)));
}

#[test]
fn a_session_that_aborts_its_circuit_is_closed_at_once_and_the_far_end_asked_to_disconnect() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    let (_, caller) = places(&mut router, calling(via.id, id("N7LEM")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let says = |opcode| {
        Frame::new(
            NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7),
            &TransportHeader::new(circuit.index, circuit.id, 5, 9, opcode),
            &[2],
        )
    };
    router.on_local(via, &says(Opcode::ConnectAck));
    let (mut reader, writer) = caller.split();
    while let Ok(Some(_)) = reader.try_recv() {}
    let data = Bytes::from_static(b"never acknowledged");
    let now = router.now;
    let written = Request::Data { pid: Pid::NoLayer3, data };
    assert!(router.step(Picked::Session(circuit, Ok(written)), now));
    let _ = netrom_frames_sent(&to_a);

    writer.abort(None);
    assert!(router.step(Picked::Nothing, now));
    assert_eq!(reader.try_recv(), Ok(Some(Received::Closed(session::Closed::Local))));
    let sent = netrom_frames_sent(&to_a);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].transport().unwrap().0.opcode(), Opcode::DisconnectRequest);
    router.on_local(via, &says(Opcode::DisconnectAck));
    assert!(router.served.is_empty());
    assert!(router.circuits.get(circuit).is_none());
}

#[test]
fn a_circuit_reads_whole_packets_and_one_the_far_end_resets_says_so() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (_to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    let (_, mut caller) = places(&mut router, calling(via.id, id("N7LEM")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let says = |tx, opcode, more, info: &[u8]| {
        let header = TransportHeader::new(circuit.index, circuit.id, tx, 0, opcode);
        Frame::new(
            NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7),
            &header.with_flags(more, false, false),
            info,
        )
    };
    let ack = TransportHeader::new(circuit.index, circuit.id, 5, 9, Opcode::ConnectAck);
    let network = NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7);
    router.on_local(via, &Frame::new(network, &ack, &[2]));
    while caller.try_recv().is_some() {}

    router.on_local(via, &says(0, Opcode::Information, true, b"in two "));
    assert_eq!(caller.try_recv(), None);
    router.on_local(via, &says(1, Opcode::Information, false, b"pieces"));
    let whole = Received::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"in two pieces") };
    assert_eq!(caller.try_recv(), Some(whole));

    router.on_local(via, &says(2, Opcode::Information, true, b"cut "));
    let reset = TransportHeader::new(5, 9, 0, 0, Opcode::Reset);
    let network = NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7);
    router.on_local(via, &Frame::new(network, &reset, &[]));
    assert_eq!(caller.try_recv(), Some(Received::Lost(session::Loss::Reassembly)));
    assert_eq!(caller.try_recv(), Some(Received::Closed(session::Closed::Reset)));
}

#[test]
fn a_call_given_up_is_disconnected_if_it_is_answered_after_all() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    let through = Some(FirstHop { neighbor: via.id, port: None });
    let call = Call { through, ..calling(id("W1AW"), id("N7LEM")) };
    let (_, caller) = places(&mut router, call);
    let circuit = *router.served.keys().next().expect("the circuit is served");
    drop(caller);
    router.session_gone(circuit);
    assert!(router.first_hops.is_empty());
    let _ = netrom_frames_sent(&to_a);
    let (here, there) = (id("NJ7P-1").into(), id("W1AW").into());
    let late = TransportHeader::new(circuit.index, circuit.id, 5, 9, Opcode::ConnectAck);
    router.on_local(via, &Frame::new(NetworkHeader::new(there, here, 7), &late, &[2]));
    let goodbye = TransportHeader::new(5, 9, 0, 0, Opcode::DisconnectRequest);
    let expected = Frame::new(NetworkHeader::new(here, there, 7), &goodbye, b"");
    assert_eq!(netrom_frames_sent(&to_a), vec![expected]);
}

#[test]
fn a_circuit_is_answered_as_its_answer_asks() {
    use futures_util::FutureExt;
    let (mut router, small, _large, _frames) = test_router();
    let (_listener, calls) = router.switch.listeners().open(
        Kind::Netrom,
        crate::listener::Address::Station(id("NJ7P-2")),
        crate::listener::Ports::Every,
    );
    let via = Via { id: id("VK2AAA"), port: small };
    let (to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 100,
        user: id("VK2AAA-3"),
        node: via.id,
        t1: None,
    };
    let asks = TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest);
    let network = NetworkHeader::new(via.id.into(), id("NJ7P-2").into(), 7);
    router.on_local(via, &Frame::new(network, &asks, &request.encode()));
    let Some(Incoming::Circuit { window, held, .. }) = calls.try_take() else {
        panic!("offered to its listener");
    };
    assert_eq!(window, 100, "as proposed");
    let mut accepting = Box::pin(held.accept(asked_for()));
    assert!(accepting.as_mut().now_or_never().is_none());
    assert!(router.step(Picked::Nothing, router.now));
    let mut session = accepting.now_or_never().expect("answered").expect("accepted");
    let window = std::num::NonZeroU8::new(3).expect("a window");
    let up = Received::Connected(Established::Netrom { window, through: Some(link_to(via)) });
    assert_eq!(session.try_recv(), Some(up));
    let sent = netrom_frames_sent(&to_a);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].info(), [3], "the window accepted");
    router.now += Duration::from_secs(60);
    router.fire_timers();
    let sent = netrom_frames_sent(&to_a);
    assert_eq!(sent.len(), 1, "idle for a minute");
    assert_eq!(sent[0].transport().unwrap().0.opcode(), Opcode::DisconnectRequest);
}

#[test]
fn an_option_set_on_a_circuit_is_answered_with_what_is_in_effect() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    let (_, _caller) = places(&mut router, calling(via.id, id("N7LEM")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let network = NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7);
    let header = TransportHeader::new(circuit.index, circuit.id, 5, 9, Opcode::ConnectAck);
    router.on_local(via, &Frame::new(network, &header, &[2]));
    let _ = netrom_frames_sent(&to_a);
    let secs = Duration::from_secs;
    for (asked, in_effect) in [
        (Setting::Window(bounded(1)), Setting::Window(bounded(1))),
        (Setting::Window(bounded(127)), Setting::Window(bounded(2))),
        (Setting::T1(secs(900)), Setting::T1(secs(900))),
        (Setting::T1(secs(20)), Setting::T1(secs(20))),
        (Setting::N2(bounded(7)), Setting::N2(bounded(7))),
        (Setting::Busy(secs(30)), Setting::Busy(secs(30))),
        (Setting::Idle(Some(secs(60))), Setting::Idle(Some(secs(60)))),
        (Setting::Paclen(bounded(10)), Setting::Paclen(bounded(10))),
        (Setting::Paclen(bounded(1000)), Setting::Paclen(bounded(40))),
    ] {
        let name = urf::packet::wire::Setting::name(&asked);
        for ask in [session::Ask::Set(asked), session::Ask::Get(name)] {
            let (tuning, mut replied) = session::Tuning::new(ask);
            let now = router.now;
            router.step(Picked::Session(circuit, Ok(Request::Netrom(tuning))), now);
            assert_eq!(replied.try_recv(), Ok(Some(in_effect.clone())));
        }
    }
    assert_eq!(router.circuits.get(circuit).unwrap().params().max_rto, router.params.max_rto);
}

#[test]
fn a_static_route_is_worth_what_it_was_given_else_its_ports_quality_else_the_nodes() {
    let [given, on_port, node] = [90, 150, 200].map(|worth| Quality::new(worth).unwrap());
    let port = PortNetrom { quality: Some(on_port), ..PortNetrom::default() };
    let ports = BTreeMap::from([(port::num(1), port), (port::num(2), PortNetrom::default())]);
    let route = |port, quality| StaticRoute { neighbor: id("VK2AAA"), port, quality, inp3: None };
    assert_eq!(worth(&route(port::num(1), Some(given)), &ports, node), given);
    assert_eq!(worth(&route(port::num(1), None), &ports, node), on_port);
    assert_eq!(worth(&route(port::num(2), None), &ports, node), node);
}

#[test]
fn a_session_is_told_the_link_its_circuit_is_on_when_its_route_changes_and_keeps_the_last() {
    let (mut router, small, _large, _frames) = test_router();
    let (a, b) = (Via { id: id("VK2AAA"), port: small }, Via { id: id("VK2BBB"), port: small });
    hears_nodes(&mut router, a, &[("W1AW", "BBS", 150)]);
    hears_nodes(&mut router, b, &[("W1AW", "BBS", 100)]);
    let (_to_a, link) = session::attach();
    router.links.adopt(link_to(a), link);
    let (_, caller) = places(&mut router, calling(id("W1AW"), id("N7LEM")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let ack = TransportHeader::new(circuit.index, circuit.id, 5, 9, Opcode::ConnectAck);
    let network = NetworkHeader::new(id("W1AW").into(), id("NJ7P-1").into(), 7);
    router.on_local(a, &Frame::new(network, &ack, &[2]));
    assert!(router.step(Picked::Nothing, router.now));
    assert_eq!(caller.figures().through, Some(link_to(a)));

    hears_nodes(&mut router, a, &[("W1AW", "BBS", 0)]);
    assert!(router.step(Picked::Nothing, router.now));
    assert_eq!(caller.figures().through, Some(link_to(b)));

    hears_nodes(&mut router, b, &[("W1AW", "BBS", 0)]);
    assert!(router.step(Picked::Nothing, router.now));
    assert_eq!(router.hop(circuit, id("W1AW")), None);
    assert_eq!(caller.figures().through, Some(link_to(b)));
}

#[test]
fn a_session_is_told_the_link_its_circuit_is_on_when_the_neighbor_links_to_another_address() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (_first, link) = session::attach();
    router.links.adopt(link_to(via), link);
    let (_, caller) = places(&mut router, calling(via.id, id("N7LEM")));
    assert!(router.step(Picked::Nothing, router.now));
    assert_eq!(caller.figures().through, Some(link_to(via)));

    let at_the_other = LinkKey { local: id("NJ7P-6"), ..link_to(via) };
    let (_second, link) = session::attach();
    router.links.adopt(at_the_other, link);
    assert!(router.step(Picked::Nothing, router.now));
    assert_eq!(caller.figures().through, Some(at_the_other));
}

#[test]
fn a_session_is_given_the_figures_of_its_circuit() {
    use urf::packet::calls::SequenceNumbers;

    use session::{Call, Figures, Frames, NetromCall, Sending};
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (_to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    let (_, caller) = places(&mut router, calling(via.id, id("N7LEM")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let start = router.now;
    let hears = |router: &mut Router, after, header: TransportHeader, info: &[u8]| {
        router.now = start + Duration::from_secs(after);
        let network = NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7);
        router.on_local(via, &Frame::new(network, &header, info));
    };
    let says = |tx, rx, opcode| TransportHeader::new(circuit.index, circuit.id, tx, rx, opcode);
    let writes = |router: &mut Router, data: &'static [u8]| {
        let data = Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(data) };
        let now = router.now;
        assert!(router.step(Picked::Session(circuit, Ok(data)), now));
    };

    hears(&mut router, 0, says(5, 9, Opcode::ConnectAck), &[2]);
    for data in [&b"one"[..], b"two", b"three"] {
        writes(&mut router, data);
    }
    let window_full = Figures {
        taken: 3,
        acknowledged: 0,
        frames: Frames { sent: 3, again: 0, received: 1, rejects: 0, heard: Some(start) },
        sending: Sending {
            round_trip: None,
            window: std::num::NonZeroU8::new(2),
            unsent: 1,
            unacknowledged: 2,
            sequence: SequenceNumbers { send: 2, receive: 0, acknowledged: 0 },
        },
        link: None,
        paclen: None,
        effective_packet_size: None,
        call: Some(Call::Netrom(NetromCall {
            t1: Some(start + Duration::from_secs(10)),
            tries: 1,
            ..NetromCall::default()
        })),
        through: Some(link_to(via)),
        resets: 0,
        closed: None,
    };
    assert_eq!(caller.figures(), window_full);

    hears(&mut router, 3, says(0, 2, Opcode::InformationAck), &[]);
    let at = |seconds| Some(start + Duration::from_secs(seconds));
    let all_out = Figures {
        acknowledged: 2,
        frames: Frames { sent: 4, received: 2, heard: at(3), ..window_full.frames },
        sending: Sending {
            round_trip: Some(Duration::from_secs(3)),
            unsent: 0,
            unacknowledged: 1,
            sequence: SequenceNumbers { send: 3, receive: 0, acknowledged: 2 },
            ..window_full.sending
        },
        call: Some(Call::Netrom(NetromCall { t1: at(13), tries: 1, ..NetromCall::default() })),
        ..window_full
    };
    assert_eq!(caller.figures(), all_out);

    hears(&mut router, 4, says(1, 2, Opcode::Information), b"ahead");
    hears(&mut router, 4, says(0, 2, Opcode::InformationAck).with_flags(false, true, false), &[]);
    let frames = Frames { sent: 6, again: 1, received: 4, rejects: 1, heard: at(4) };
    assert_eq!(caller.figures(), Figures { frames, ..all_out });

    hears(&mut router, 5, says(0, 3, Opcode::Information), b"next");
    let numbers = SequenceNumbers { send: 3, receive: 2, acknowledged: 3 };
    assert_eq!(caller.figures().sending.sequence, numbers);
}

#[test]
fn an_acknowledgment_that_rides_on_what_t1_sends_again_does_not_go_a_second_time() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, link, _caller) = circuit_up_to(&mut router, via);
    let start = router.now;
    let written = Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"73") };
    assert!(router.step(Picked::Session(circuit, Ok(written)), start));
    let carrying_73 = |rx| {
        let network = NetworkHeader::new(id("NJ7P-1").into(), via.id.into(), 7);
        Frame::new(network, &TransportHeader::new(5, 9, 0, rx, Opcode::Information), b"73")
    };
    assert_eq!(netrom_frames_sent(&link), [carrying_73(0)]);

    router.now = start + Duration::from_secs(9);
    router.on_local(via, &said_on(circuit, via, Opcode::Information, (0, 0), b"hello"));
    let due = start + Duration::from_secs(10);
    assert_eq!(router.timers.deadline(Timer::T1(circuit)), Some(due));
    assert_eq!(router.timers.deadline(Timer::T2(circuit)), Some(due));
    assert_eq!(netrom_frames_sent(&link), []);

    router.now = due;
    router.fire_timers();
    assert_eq!(netrom_frames_sent(&link), [carrying_73(1)]);
    assert_eq!(router.timers.deadline(Timer::T2(circuit)), None);
}

#[test]
fn a_session_is_given_the_timers_that_run_on_its_circuit_and_the_tries_of_what_awaits_an_answer() {
    use session::{Call as Status, NetromCall};
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (_to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    let settings = Settings::new(vec![
        Setting::T1(Duration::from_secs(20)),
        Setting::Busy(Duration::from_secs(30)),
        Setting::Idle(Some(Duration::from_secs(60))),
    ])
    .unwrap();
    let start = router.now;
    let at = |seconds| Some(start + Duration::from_secs(seconds));
    let call = Call { settings, ..calling(via.id, id("N7LEM")) };
    let (_, caller) = places(&mut router, call);
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let given = || match caller.figures().call {
        Some(Status::Netrom(call)) => call,
        other => panic!("a NET/ROM circuit's timers, not {other:?}"),
    };
    let none = NetromCall::default();
    assert_eq!(given(), NetromCall { t1: at(20), tries: 1, ..none });

    let hears = |router: &mut Router, seconds, header: TransportHeader, info: &[u8]| {
        router.now = start + Duration::from_secs(seconds);
        let network = NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7);
        router.on_local(via, &Frame::new(network, &header, info));
    };
    let says = |tx, rx, opcode| TransportHeader::new(circuit.index, circuit.id, tx, rx, opcode);
    hears(&mut router, 1, says(5, 9, Opcode::ConnectAck), &[2]);
    assert_eq!(given(), NetromCall { idle: at(61), ..none });

    let one = Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"one") };
    let written = start + Duration::from_secs(2);
    assert!(router.step(Picked::Session(circuit, Ok(one)), written));
    assert_eq!(given(), NetromCall { t1: at(22), idle: at(62), tries: 1, ..none });

    router.now = start + Duration::from_secs(22);
    router.fire_timers();
    assert_eq!(given(), NetromCall { t1: at(62), idle: at(62), tries: 2, ..none });

    let choked = says(0, 1, Opcode::InformationAck).with_flags(false, false, true);
    hears(&mut router, 23, choked, &[]);
    assert_eq!(given(), NetromCall { busy: at(53), idle: at(62), ..none });

    hears(&mut router, 24, says(0, 1, Opcode::Information), b"hello");
    assert_eq!(given(), NetromCall { t2: at(25), idle: at(84), ..none });

    router.now = start + Duration::from_secs(25);
    router.fire_timers();
    assert_eq!(given(), NetromCall { idle: at(84), ..none });
}

#[test]
fn the_figures_a_session_ends_with_count_the_frames_that_ended_its_circuit() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (_to_a, link) = session::attach();
    router.links.adopt(link_to(via), link);
    let (_, mut caller) = places(&mut router, calling(via.id, id("N7LEM")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    let network = NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7);
    let ack = TransportHeader::new(circuit.index, circuit.id, 5, 9, Opcode::ConnectAck);
    router.on_local(via, &Frame::new(network.clone(), &ack, &[2]));
    let disc = TransportHeader::new(circuit.index, circuit.id, 0, 0, Opcode::DisconnectRequest);
    router.on_local(via, &Frame::new(network, &disc, &[]));
    let last = std::iter::from_fn(|| caller.try_recv()).last();
    assert_eq!(last, Some(Received::Closed(session::Closed::Normal)));
    let session::Frames { sent, received, .. } = caller.figures().frames;
    assert_eq!((sent, received), (2, 2));
}

#[test]
fn a_neighbor_no_route_goes_through_is_forgotten_as_the_table_ages_unless_it_has_a_link() {
    let (mut router, small, large, _frames) = test_router();
    let (linked, unused) =
        (Via { id: id("VK2EEE"), port: large }, Via { id: id("VK2FFF"), port: large });
    let policy = router.policy(large).expect("NET/ROM on the port");
    for via in [linked, unused] {
        router.table.learn(via.id, via, policy);
        assert!(router.table.forget(via.id));
    }
    let (_attachment, session) = session::attach();
    router.links.adopt(link_to(linked), session);
    let start = router.now;
    let configured =
        ["VK2AAA", "VK2BBB", "VK2CCC", "VK2DDD"].map(|call| Via { id: id(call), port: small });
    let with = |learned: &[Via<port::Num>]| -> BTreeSet<Via<port::Num>> {
        configured.iter().chain(learned).copied().collect()
    };

    assert!(router.step(Picked::Nothing, start + Duration::from_secs(299)));
    assert_eq!(router.told_switch, with(&[linked, unused]));
    assert!(router.step(Picked::Nothing, start + Duration::from_secs(300)));
    assert_eq!(router.told_switch, with(&[linked]));
}

fn left_quiet(router: &mut Router) {
    let start = router.now;
    assert!(router.step(Picked::Nothing, start));
    assert!(router.step(Picked::Nothing, start + Duration::from_secs(300)));
}

fn let_go(link: &session::Attachment) -> bool {
    link.all_asked().contains(&Request::Disconnect(None))
}

#[test]
fn a_link_no_circuit_rides_is_let_go_once_quiet_and_its_neighbor_is_not_derated() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2EEE"), port: small };
    let policy = router.policy(small).expect("NET/ROM on the port");
    router.table.learn(id("VK2FFF"), via, policy);
    let before = qualities(&router, via, "VK2FFF");
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(via), session);

    left_quiet(&mut router);
    assert!(let_go(&attachment));
    attachment.send_closed(session::Closed::Normal);
    let now = router.now;
    assert!(router.step(Picked::Nothing, now));
    assert!(!router.links.is_up(via));
    assert_eq!(qualities(&router, via, "VK2FFF"), before);
}

#[test]
fn a_frame_passed_on_for_another_node_keeps_its_link_for_five_minutes_more() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2EEE"), port: small };
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let start = router.now;
    let at = |seconds| start + Duration::from_secs(seconds);
    assert!(router.step(Picked::Nothing, start));
    let network = NetworkHeader::new(via.id.into(), id("W1AW").into(), 7);
    let header = TransportHeader::new(5, 9, 0, 0, Opcode::InformationAck);
    let tapped = Tapped {
        key: link_to(via),
        data: Bytes::from(Frame::new(network, &header, b"").encode()),
        session: None,
    };
    assert!(router.step(Picked::Tap(FromLink::Frame(tapped)), at(299)));
    assert!(router.step(Picked::Nothing, at(598)));
    assert!(!let_go(&attachment));
    assert!(router.step(Picked::Nothing, at(599)));
    assert!(let_go(&attachment));
}

#[test]
fn a_link_a_circuit_rides_is_kept_however_quiet_it_is() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2EEE"), port: small };
    let policy = router.policy(small).expect("NET/ROM on the port");
    router.table.learn(via.id, via, policy);
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let circuit = router
        .circuits
        .connect(via.id, id("N7LEM"), router.node, router.params.clone())
        .expect("a free name")
        .0;
    left_quiet(&mut router);
    assert!(!let_go(&attachment));

    let _ = router.circuits.drive(circuit, Circuit::abort).expect("the circuit");
    let now = router.now;
    assert!(router.step(Picked::Nothing, now));
    assert!(let_go(&attachment));
}

#[test]
fn a_link_to_a_neighbor_a_route_names_is_kept_however_quiet_it_is() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(via), session);
    left_quiet(&mut router);
    assert!(!let_go(&attachment));
}

fn datagram_from_vk2aaa(family: urf::netrom::codec::header::Family, info: &[u8]) -> Frame {
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    Frame::new(
        NetworkHeader::new(call("VK2AAA").into(), call("NJ7P-1").into(), 7),
        &TransportHeader::datagram(family, 0, 0),
        info,
    )
}

fn datagrams_at_the_node(router: &Router) -> crate::listener::Arrivals {
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let takes = crate::listener::Takes::Families([urf::netrom::wire::ClientFamily::IP].into());
    router
        .switch
        .listeners()
        .open_taking(
            crate::listener::Kind::Netrom,
            crate::listener::Address::Station(call("NJ7P-1")),
            crate::listener::Ports::Every,
            takes,
        )
        .1
}

#[test]
fn a_datagram_for_this_node_goes_to_the_endpoint_that_lists_its_family() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let datagrams = datagrams_at_the_node(&router);
    let via = Via { id: call("VK2AAA"), port: small };
    router.on_local(via, &datagram_from_vk2aaa(urf::netrom::codec::header::Family::IP, b"ip"));
    let received = datagrams.try_datagram().expect("the datagram is delivered");
    assert_eq!(
        (received.source, received.destination, received.family, &received.info[..]),
        (call("VK2AAA"), call("NJ7P-1"), urf::netrom::wire::ClientFamily::IP, &b"ip"[..])
    );
}

#[test]
fn a_datagram_whose_family_nobody_lists_is_dropped_and_no_reset_is_sent() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let datagrams = datagrams_at_the_node(&router);
    let via = Via { id: call("VK2AAA"), port: small };
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let other = urf::netrom::codec::header::Family { family: 0x0D, id: 0x0D };
    router.on_local(via, &datagram_from_vk2aaa(other, b"?"));
    assert!(datagrams.try_datagram().is_none());
    assert_eq!(netrom_frames_sent(&attachment), vec![]);
}

#[test]
fn a_datagram_from_a_node_with_a_circuit_up_leaves_the_circuit_alone() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let (_listener, calls) = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(call("NJ7P-1")),
        crate::listener::Ports::Every,
    );
    let datagrams = datagrams_at_the_node(&router);
    let (attachment, session) = session::attach();
    let via = Via { id: call("VK2AAA"), port: small };
    router.links.adopt(link_to(via), session);
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: call("VK2AAA-3"),
        node: call("VK2AAA"),
        t1: None,
    };
    router.on_local(
        via,
        &Frame::new(
            NetworkHeader::new(call("VK2AAA").into(), call("NJ7P-1").into(), 7),
            &TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest),
            &request.encode(),
        ),
    );
    let crate::listener::Incoming::Circuit { held, .. } = calls.try_take().expect("a call") else {
        panic!("a NET/ROM call");
    };
    let mut answered = held.answer();
    assert!(router.step(Picked::Nothing, router.now));
    let mut circuit = answered.try_recv().expect("answered").expect("accepted");
    let _ = std::iter::from_fn(|| circuit.try_recv()).count();
    let _ = netrom_frames_sent(&attachment);

    router.on_local(via, &datagram_from_vk2aaa(urf::netrom::codec::header::Family::IP, b"ip"));
    assert!(datagrams.try_datagram().is_some());
    assert_eq!(circuit.try_recv(), None);
    assert_eq!(netrom_frames_sent(&attachment), vec![]);
}

#[test]
fn a_connect_request_to_the_node_never_rings_a_datagram_endpoint() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let datagrams = datagrams_at_the_node(&router);
    let (attachment, session) = session::attach();
    let via = Via { id: call("VK2AAA"), port: small };
    router.links.adopt(link_to(via), session);
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: call("VK2AAA-3"),
        node: call("VK2AAA"),
        t1: None,
    };
    router.on_local(
        via,
        &Frame::new(
            NetworkHeader::new(call("VK2AAA").into(), call("NJ7P-1").into(), 7),
            &TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest),
            &request.encode(),
        ),
    );
    assert!(datagrams.try_take().is_none());
    let sent = netrom_frames_sent(&attachment);
    assert_eq!(sent.len(), 1, "the call is refused as with no endpoint");
    assert_eq!(sent[0].transport().unwrap().0.opcode(), Opcode::ConnectAck);
}

#[test]
fn a_datagram_is_sent_toward_its_node_by_the_route_there_is() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(Via { id: call("VK2AAA"), port: small }), session);
    let ip = urf::netrom::wire::ClientFamily::IP;
    assert_eq!(router.send_datagram(call("VK2AAA"), ip, b"ip"), Ok(()));
    assert_eq!(
        netrom_frames_sent(&attachment),
        vec![Frame::new(
            NetworkHeader::new(call("NJ7P-1").into(), call("VK2AAA").into(), router.ttl),
            &TransportHeader::datagram(urf::netrom::codec::header::Family::IP, 0, 0),
            b"ip",
        )]
    );
}

#[test]
fn a_datagram_to_a_node_with_no_route_is_refused() {
    let (mut router, small, _large, _frames) = test_router();
    let call = |s: &str| s.parse::<station::Id>().expect("a station");
    let (attachment, session) = session::attach();
    router.links.adopt(link_to(Via { id: call("VK2AAA"), port: small }), session);
    let ip = urf::netrom::wire::ClientFamily::IP;
    let refused = router.send_datagram(call("W1AW"), ip, b"ip");
    assert_eq!(refused, Err(NotSent::NoRoute));
    assert_eq!(netrom_frames_sent(&attachment), vec![]);
}

#[test]
fn a_datagram_longer_than_the_link_toward_its_node_carries_is_refused_with_the_most_that_goes() {
    let (mut router, small, _large, _frames) = test_router();
    let (link, session) = session::attach();
    router.links.adopt(link_to(Via { id: id("VK2AAA"), port: small }), session);
    let ip = urf::netrom::wire::ClientFamily::IP;
    let refused = router.send_datagram(id("VK2AAA"), ip, &[b'7'; 41]);
    assert_eq!(refused, Err(NotSent::TooLong { most: 40 }));
    assert_eq!(router.send_datagram(id("VK2AAA"), ip, &[b'7'; 40]), Ok(()));
    assert_eq!(lengths_sent(&link), [60]);

    link_reports(&mut router, &link, true, 60);
    assert_eq!(router.send_datagram(id("VK2AAA"), ip, &[b'7'; 236]), Ok(()));
    assert_eq!(lengths_sent(&link), [256]);
}

fn quiesced(router: &mut Router) -> crossbeam_channel::Receiver<()> {
    let (down, heard) = crossbeam_channel::bounded(1);
    router.on_command(Command::Quiesce(down));
    heard
}

fn circuit_up_to(
    router: &mut Router,
    via: Via<port::Num>,
) -> (CircuitId, Attachment, session::Session) {
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let (_, caller) = places(router, calling(via.id, id("N7LEM")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    router.on_local(via, &said_on(circuit, via, Opcode::ConnectAck, (5, 9), &[2]));
    let _ = netrom_frames_sent(&link);
    (circuit, link, caller)
}

fn said_on(
    circuit: CircuitId,
    via: Via<port::Num>,
    opcode: Opcode,
    (tx, rx): (u8, u8),
    info: &[u8],
) -> Frame {
    let network = NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7);
    Frame::new(network, &TransportHeader::new(circuit.index, circuit.id, tx, rx, opcode), info)
}

fn opcodes_sent(link: &Attachment) -> Vec<Opcode> {
    let sent = netrom_frames_sent(link);
    sent.iter().map(|frame| frame.transport().unwrap().0.opcode()).collect()
}

#[test]
fn a_router_that_quiesces_disconnects_each_circuit_once_its_data_is_acknowledged_and_then_answers()
{
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, link, caller) = circuit_up_to(&mut router, via);
    let (mut reader, writer) = caller.split();
    while let Ok(Some(_)) = reader.try_recv() {}
    let now = router.now;
    let last = Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"73") };
    assert!(router.step(Picked::Session(circuit, Ok(last)), now));
    assert_eq!(opcodes_sent(&link), [Opcode::Information]);

    let down = quiesced(&mut router);
    assert!(router.step(Picked::Nothing, now));
    assert_eq!(opcodes_sent(&link), [], "the far end has yet to acknowledge the data");
    router.on_local(via, &said_on(circuit, via, Opcode::InformationAck, (0, 1), b""));
    assert!(router.step(Picked::Nothing, now));
    assert_eq!(opcodes_sent(&link), [Opcode::DisconnectRequest]);
    assert_eq!(down.try_recv(), Err(crossbeam_channel::TryRecvError::Empty));

    router.on_local(via, &said_on(circuit, via, Opcode::DisconnectAck, (0, 0), b""));
    assert!(router.step(Picked::Nothing, now));
    assert_eq!(down.try_recv(), Ok(()));
    assert!(router.circuits.is_empty());
    assert_eq!(reader.try_recv(), Ok(Some(Received::Closed(session::Closed::DaemonShutdown))));
    drop(writer);
}

#[test]
fn a_router_that_quiesces_reads_what_its_sessions_have_written_before_it_disconnects_them() {
    let Commanded { mut router, small, commands: _commands, .. } = commanded_router_with(|_, _| {});
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, link, caller) = circuit_up_to(&mut router, via);
    let now = router.now;
    caller.send(Pid::NoLayer3, Bytes::from_static(b"73")).unwrap();
    let _down = quiesced(&mut router);
    assert!(router.step(Picked::Nothing, now));
    assert_eq!(opcodes_sent(&link), []);
    let picked = router.poll();
    assert!(matches!(picked, Picked::Session(on, Ok(Request::Data { .. })) if on == circuit));
    assert!(router.step(picked, now));
    assert_eq!(opcodes_sent(&link), [Opcode::Information]);
}

fn told(caller: &mut session::Session) -> Vec<Received> {
    std::iter::from_fn(|| caller.try_recv()).collect()
}

fn quiescing_with_text_out(
    router: &mut Router,
    via: Via<port::Num>,
) -> (CircuitId, Attachment, session::Session) {
    let (circuit, link, mut caller) = circuit_up_to(router, via);
    let last = Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"73") };
    assert!(router.step(Picked::Session(circuit, Ok(last)), router.now));
    let _down = quiesced(router);
    assert!(router.step(Picked::Nothing, router.now));
    assert_eq!(opcodes_sent(&link), [Opcode::Information]);
    let _ = told(&mut caller);
    (circuit, link, caller)
}

#[test]
fn a_circuit_the_far_end_never_answers_while_the_router_quiesces_says_it_is_stopping() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, _link, mut caller) = quiescing_with_text_out(&mut router, via);
    while let Some(at) = router.timers.deadline(Timer::T1(circuit)) {
        assert_eq!(told(&mut caller), vec![]);
        assert!(router.step(Picked::Nothing, at));
    }
    assert_eq!(told(&mut caller), vec![Received::Closed(session::Closed::DaemonShutdown)]);
}

#[test]
fn a_circuit_being_disconnected_as_idle_when_the_router_quiesces_says_it_is_stopping() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let call = Call { settings: asked_for(), ..calling(via.id, id("N7LEM")) };
    let (_, mut caller) = places(&mut router, call);
    let circuit = *router.served.keys().next().expect("the circuit is served");
    router.on_local(via, &said_on(circuit, via, Opcode::ConnectAck, (5, 9), &[2]));
    let _ = (netrom_frames_sent(&link), told(&mut caller));
    router.now += Duration::from_secs(60);
    router.fire_timers();
    assert_eq!(opcodes_sent(&link), [Opcode::DisconnectRequest]);

    let _down = quiesced(&mut router);
    router.on_local(via, &said_on(circuit, via, Opcode::DisconnectAck, (0, 0), b""));
    assert_eq!(told(&mut caller), vec![Received::Closed(session::Closed::DaemonShutdown)]);
}

#[test]
fn a_circuit_the_far_end_ends_while_the_router_quiesces_says_what_the_far_end_did() {
    let far_ends_circuit = (5, 9);
    for (opcode, numbers, why) in [
        (Opcode::DisconnectRequest, (0, 0), session::Closed::Normal),
        (Opcode::Reset, far_ends_circuit, session::Closed::Reset),
    ] {
        let (mut router, small, _large, _frames) = test_router();
        let via = Via { id: id("VK2AAA"), port: small };
        let (circuit, _link, mut caller) = quiescing_with_text_out(&mut router, via);
        router.on_local(via, &said_on(circuit, via, opcode, numbers, b""));
        assert_eq!(told(&mut caller), vec![Received::Closed(why)], "{opcode:?}");
    }
}

#[test]
fn a_router_with_no_circuit_answers_a_quiesce_at_once_and_again_when_asked_again() {
    let (mut router, _small, _large, _frames) = test_router();
    let now = router.now;
    for _ in 0..2 {
        let down = quiesced(&mut router);
        assert!(router.step(Picked::Nothing, now));
        assert_eq!(down.try_recv(), Ok(()));
    }
}

#[test]
fn a_router_that_quiesces_places_no_circuit_and_refuses_one_asked_of_it() {
    let (mut router, small, _large, _frames) = test_router();
    let calls = listening_at(&router, "NJ7P-1");
    let via = Via { id: id("VK2AAA"), port: small };
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let _down = quiesced(&mut router);

    let (placed, _caller) = places(&mut router, calling(via.id, id("N7LEM")));
    assert_eq!(placed, Err(NotPlaced::Stopping));
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: id("VK2AAA-3"),
        node: id("VK2AAA"),
        t1: None,
    };
    let asking = Frame::new(
        NetworkHeader::new(id("VK2AAA").into(), id("NJ7P-1").into(), 7),
        &TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest),
        &request.encode(),
    );
    router.on_local(via, &asking);
    assert!(calls.try_take().is_none());
    assert_eq!(
        netrom_frames_sent(&link),
        [Frame::new(
            NetworkHeader::new(id("NJ7P-1").into(), id("VK2AAA").into(), 7),
            &TransportHeader::new(5, 9, 1, 1, Opcode::ConnectAck).with_flags(false, false, true),
            b""
        )]
    );
}

struct Inp3Router {
    router: Router,
    _frames: crossbeam_channel::Receiver<crate::port::Leaving>,
    _listening: (crate::listener::Id, crate::listener::Arrivals),
}

fn inp3_router(max_destinations: u16) -> Inp3Router {
    let (router, _small, _large, frames) = test_router_with(|config, _| {
        config.inp3 = Some(Inp3Config::default());
        config.max_destinations =
            std::num::NonZeroU16::new(max_destinations).expect("room for one");
    });
    let listening = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(id("NJ7P-1")),
        crate::listener::Ports::Every,
    );
    Inp3Router { router, _frames: frames, _listening: listening }
}

fn hears(
    router: &mut Router,
    via: Via<port::Num>,
    data: Vec<u8>,
    session: Option<session::Session>,
) {
    let tapped = Tapped { key: link_to(via), data: Bytes::from(data), session };
    let now = router.now;
    assert!(router.step(Picked::Tap(FromLink::Frame(tapped)), now));
}

fn comes_up(router: &mut Router, via: Via<port::Num>) {
    let now = router.now;
    let up = FromLink::Up(link_to(via), CameUp::StartedOver);
    assert!(router.step(Picked::Tap(up), now));
}

fn rtt_from(via: Via<port::Num>, flags: &str) -> Vec<u8> {
    let text = format!(
        "L3RTT:        100          0          0          7 RAZOR  LEVEL3_V2.1 BPQ32004 {flags}"
    );
    let rtt = Frame::new(
        NetworkHeader::new(via.id.into(), inp3::l3rtt().into(), inp3::RTT_TTL),
        &TransportHeader::new(0, 0, 0, 0, Opcode::Information),
        format!("{text:<236}").as_bytes(),
    );
    rtt.encode()
}

fn asks_for_inp3(router: &mut Router, node: &str, flags: &str) -> (Via<port::Num>, Attachment) {
    let via = Via { id: id(node), port: port::num(2) };
    let (link, session) = session::attach();
    hears(router, via, rtt_from(via, flags), Some(session));
    (via, link)
}

fn reflects(router: &mut Router, via: Via<port::Num>, link: &Attachment) {
    let sent = netrom_frames(link);
    let ours = sent.iter().find(|data| reflection_of_its_own_rtt(id("NJ7P-1"), data));
    hears(router, via, ours.expect("our RTT message").to_vec(), None);
}

fn interlinked(router: &mut Router, node: &str, flags: &str) -> (Via<port::Num>, Attachment) {
    let (via, link) = asks_for_inp3(router, node, flags);
    reflects(router, via, &link);
    assert_eq!(rifs_in(&netrom_frames(&link)), [Rif { rips: vec![our_node()] }]);
    (via, link)
}

fn our_node() -> protocol::netrom::inp3::Rip {
    protocol::netrom::inp3::Rip { node: id("NJ7P-1"), metric: Metric::OWN, options: vec![] }
}

fn way_to_w1aw(hops: u8, ticks: u64) -> Rif {
    let metric = Metric::new(Duration::from_millis(10 * ticks), hops);
    Rif { rips: vec![protocol::netrom::inp3::Rip { node: id("W1AW"), metric, options: vec![] }] }
}

fn told_within_10_s(router: &mut Router, link: &Attachment) -> Vec<Rif> {
    let now = router.now + Duration::from_secs(10);
    assert!(router.step(Picked::Nothing, now));
    rifs_in(&netrom_frames(link))
}

fn goes_by(router: &mut Router, node: &str, link: &Attachment) -> bool {
    let from = Via { id: id("VK2AAA"), port: port::num(1) };
    let _ = netrom_frames(link);
    let frame = |ttl| {
        let network = NetworkHeader::new(from.id.into(), id(node).into(), ttl);
        Frame::new(network, &TransportHeader::new(5, 9, 0, 0, Opcode::Information), b"73").encode()
    };
    hears(router, from, frame(7), None);
    netrom_frames(link) == [Bytes::from(frame(6))]
}

#[test]
fn a_neighbor_that_says_a_node_is_past_our_limits_is_sent_no_more_frames_for_it() {
    for (hops, ticks) in [(5, 100), (1, 9_000)] {
        let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
        let (a, to_a) = interlinked(&mut router, "K1ABC", "$N");
        let (_b, to_b) = interlinked(&mut router, "K7ABC", "$N");
        hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
        assert_eq!(told_within_10_s(&mut router, &to_b), [way_to_w1aw(2, 101)]);
        assert!(goes_by(&mut router, "W1AW", &to_a));
        hears(&mut router, a, way_to_w1aw(hops, ticks).encode(), None);
        assert!(!goes_by(&mut router, "W1AW", &to_a));
        assert_eq!(rifs_in(&netrom_frames(&to_b)), [way_to_w1aw(31, 60_000)]);
    }
}

#[test]
fn a_new_node_is_told_within_10_s_and_a_lost_one_at_once() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (_b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
    assert_eq!(rifs_in(&netrom_frames(&to_b)), []);
    assert_eq!(told_within_10_s(&mut router, &to_b), [way_to_w1aw(2, 101)]);
    hears(&mut router, a, way_to_w1aw(31, 60_000).encode(), None);
    assert_eq!(rifs_in(&netrom_frames(&to_b)), [way_to_w1aw(31, 60_000)]);
}

#[test]
fn a_neighbor_that_gives_us_a_faster_way_than_we_gave_it_is_told_ours_has_gone() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
    assert_eq!(told_within_10_s(&mut router, &to_b), [way_to_w1aw(2, 101)]);
    hears(&mut router, b, way_to_w1aw(1, 50).encode(), None);
    assert_eq!(rifs_in(&netrom_frames(&to_b)), [way_to_w1aw(31, 60_000)]);
    assert!(goes_by(&mut router, "W1AW", &to_b));
    assert_eq!(told_within_10_s(&mut router, &to_b), []);
}

#[test]
fn a_neighbor_is_told_a_way_we_gave_it_has_gone_once_it_is_past_the_hops_it_takes() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (_b, to_b) = interlinked(&mut router, "K7ABC", "$N $H2");
    hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
    assert_eq!(told_within_10_s(&mut router, &to_b), [way_to_w1aw(2, 101)]);
    hears(&mut router, a, way_to_w1aw(2, 100).encode(), None);
    assert_eq!(rifs_in(&netrom_frames(&to_b)), [way_to_w1aw(31, 60_000)]);
    assert_eq!(told_within_10_s(&mut router, &to_b), []);
}

#[test]
fn what_an_inp3_neighbor_said_is_forgotten_when_its_link_starts_over_and_it_is_measured_again() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (_b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
    assert_eq!(told_within_10_s(&mut router, &to_b), [way_to_w1aw(2, 101)]);
    assert!(goes_by(&mut router, "W1AW", &to_a));

    comes_up(&mut router, a);
    let measures: Vec<station::Id> =
        netrom_frames_sent(&to_a).iter().map(|frame| frame.network.destination().id()).collect();
    assert_eq!(measures, [inp3::l3rtt()]);
    assert_eq!(rifs_in(&netrom_frames(&to_b)), [way_to_w1aw(31, 60_000)]);
    assert!(!goes_by(&mut router, "W1AW", &to_a));
}

#[test]
fn an_inp3_neighbor_that_asks_after_its_link_started_over_is_told_again_what_it_was_told() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (b, _to_b) = interlinked(&mut router, "K7ABC", "$N");
    hears(&mut router, b, way_to_w1aw(1, 100).encode(), None);
    assert_eq!(told_within_10_s(&mut router, &to_a), [way_to_w1aw(2, 101)]);

    comes_up(&mut router, a);
    hears(&mut router, a, rtt_from(a, "$N"), None);
    reflects(&mut router, a, &to_a);
    let everything = [vec![our_node()], way_to_w1aw(2, 101).rips].concat();
    assert_eq!(rifs_in(&netrom_frames(&to_a)), [Rif { rips: everything }]);
}

#[test]
fn a_frame_goes_by_the_next_inp3_neighbor_as_soon_as_the_fastest_says_the_node_is_gone() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
    hears(&mut router, b, way_to_w1aw(1, 200).encode(), None);
    assert!(goes_by(&mut router, "W1AW", &to_a));
    hears(&mut router, a, way_to_w1aw(31, 60_000).encode(), None);
    assert!(goes_by(&mut router, "W1AW", &to_b));
}

fn hears_a_broadcast(router: &mut Router, from: Via<port::Num>, nodes: &[(&str, u8)]) {
    let entries = nodes.iter().map(|&(node, q)| urf::netrom::codec::nodes::NodesEntry {
        destination: id(node),
        alias: Alias::BLANK,
        best_neighbor: id("W7XYZ"),
        quality: Quality::new(q),
    });
    let nodes = Nodes { alias: Alias::BLANK, entries: entries.collect() };
    let heard = FromLink::Broadcast { via: from, info: Bytes::from(nodes.encode()) };
    let now = router.now;
    assert!(router.step(Picked::Tap(heard), now));
}

#[test]
fn a_neighbor_still_configured_on_one_port_after_the_other_is_removed_is_reached_as_configured() {
    let (small, large) = (port::num(1), port::num(2));
    let neighbor = id("VK2EEE");
    let Commanded { mut router, frames: _frames, commands: _commands, .. } =
        commanded_router_with(|_, routes| {
            routes.extend([(small, 200), (large, 50)].map(|(port, q)| StaticRoute {
                neighbor,
                port,
                quality: Some(quality(q)),
                inp3: None,
            }));
        });
    let (to_it, link) = session::attach();
    router.links.adopt(link_to(Via { id: neighbor, port: large }), link);
    let removed = RouteCommand::Unlock(Via { id: neighbor, port: small });
    let now = router.now;
    assert!(router.step(Picked::Command(Command::Route(removed)), now));
    hears_a_broadcast(&mut router, Via { id: id("VK2BBB"), port: small }, &[("VK2EEE", 200)]);
    assert!(goes_by(&mut router, "VK2EEE", &to_it));
}

#[test]
fn a_node_reached_by_inp3_stays_in_a_full_table_that_has_a_netrom_route_to_give_up() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(6);
    let (a, to_a) = interlinked(&mut router, "K1ABC", "$N");
    hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
    let from = Via { id: id("VK2CCC"), port: port::num(1) };
    hears_a_broadcast(&mut router, from, &[("VK3XX", 100)]);
    hears_a_broadcast(&mut router, from, &[("VK3YY", 150)]);
    assert!(goes_by(&mut router, "W1AW", &to_a));
    assert!(router.table.find("VK3XX").is_none());
}

#[test]
fn a_circuit_answered_with_a_t1_of_two_seconds_sends_again_after_two_seconds() {
    use futures_util::FutureExt;
    let (mut router, small, _large, _frames) = test_router();
    let (_listener, calls) = router.switch.listeners().open(
        Kind::Netrom,
        crate::listener::Address::Station(id("NJ7P-1")),
        crate::listener::Ports::Every,
    );
    let via = Via { id: id("VK2AAA"), port: small };
    let (link, session) = session::attach();
    let request = urf::netrom::codec::header::ConnectRequestInfo {
        window: 4,
        user: id("VK2AAA-3"),
        node: via.id,
        t1: None,
    };
    let asks = TransportHeader::new(5, 9, 0, 0, Opcode::ConnectRequest);
    let network = NetworkHeader::new(via.id.into(), id("NJ7P-1").into(), 7);
    hears(&mut router, via, Frame::new(network, &asks, &request.encode()).encode(), Some(session));
    let Some(Incoming::Circuit { held, .. }) = calls.try_take() else {
        panic!("offered to its listener");
    };
    let two_seconds = Settings::new(vec![Setting::T1(Duration::from_secs(2))]).unwrap();
    let mut accepting = Box::pin(held.accept(two_seconds));
    assert!(accepting.as_mut().now_or_never().is_none());
    let start = router.now;
    assert!(router.step(Picked::Nothing, start));
    let _caller = accepting.now_or_never().expect("answered").expect("accepted");
    assert_eq!(opcodes_sent(&link), [Opcode::ConnectAck]);

    let circuit = *router.served.keys().next().expect("the circuit is served");
    let written = Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"73") };
    assert!(router.step(Picked::Session(circuit, Ok(written)), start));
    assert_eq!(opcodes_sent(&link), [Opcode::Information]);
    assert!(router.step(Picked::Nothing, start + Duration::from_secs(2)));
    assert_eq!(opcodes_sent(&link), [Opcode::Information]);
}

#[test]
fn a_node_that_a_slower_round_trip_puts_past_our_time_limit_is_sent_no_more_frames() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, to_a) = asks_for_inp3(&mut router, "K1ABC", "$N");
    let (_b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    let sent = netrom_frames(&to_a);
    let ours = sent.iter().find(|data| reflection_of_its_own_rtt(id("NJ7P-1"), data));
    let ours = ours.expect("our RTT message").to_vec();
    hears(&mut router, a, way_to_w1aw(1, 8_990).encode(), None);
    assert!(goes_by(&mut router, "W1AW", &to_a));
    assert_eq!(told_within_10_s(&mut router, &to_b), [way_to_w1aw(2, 8_991)]);
    hears(&mut router, a, ours, None);
    assert!(!goes_by(&mut router, "W1AW", &to_a));
    assert_eq!(rifs_in(&netrom_frames(&to_b)), [way_to_w1aw(31, 60_000)]);
}

#[test]
fn no_way_worth_less_than_the_minimum_is_held_whatever_told_us_of_it() {
    let (mut router, _small, large, _frames) = test_router_with(|config, _| {
        config.quality = quality(9);
    });
    let from = Via { id: id("VK2EEE"), port: large };
    let (to_it, link) = session::attach();
    router.links.adopt(link_to(from), link);
    let way_there = |router: &Router, node: &str| router.table.hop(id(node)).map(|hop| hop.via());

    hears_a_broadcast(&mut router, from, &[("W1AW", 255)]);
    assert_eq!(way_there(&router, "W1AW"), None, "an entry of its broadcast");
    assert_eq!(way_there(&router, "VK2EEE"), None, "the broadcast itself");

    let network = NetworkHeader::new(id("VK2FFF").into(), id("VK2AAA").into(), 7);
    let header = TransportHeader::new(5, 9, 0, 0, Opcode::Information);
    hears(&mut router, from, Frame::new(network, &header, b"73").encode(), None);
    assert_eq!(way_there(&router, "VK2FFF"), None, "a frame it passed on");
    assert!(!goes_by(&mut router, "VK2FFF", &to_it));
}

#[test]
fn a_node_that_a_broadcast_says_is_now_below_the_minimum_is_sent_no_more_frames() {
    let (mut router, small, _large, _frames) = test_router();
    let from = Via { id: id("VK2BBB"), port: small };
    let (to_it, link) = session::attach();
    router.links.adopt(link_to(from), link);
    hears_a_broadcast(&mut router, from, &[("W1AW", 200)]);
    assert!(goes_by(&mut router, "W1AW", &to_it));
    hears_a_broadcast(&mut router, from, &[("W1AW", 12)]);
    assert!(!goes_by(&mut router, "W1AW", &to_it));
}

#[test]
fn a_frame_a_neighbor_passed_on_does_not_make_it_a_better_way_than_its_broadcast_said() {
    let (mut router, small, _large, _frames) = test_router();
    let better = Via { id: id("VK2BBB"), port: small };
    let worse = Via { id: id("VK2CCC"), port: small };
    let (to_better, link) = session::attach();
    router.links.adopt(link_to(better), link);
    hears_a_broadcast(&mut router, better, &[("W1AW", 150)]);
    hears_a_broadcast(&mut router, worse, &[("W1AW", 100)]);
    assert!(goes_by(&mut router, "W1AW", &to_better));

    let network = NetworkHeader::new(id("W1AW").into(), id("VK2BBB").into(), 6);
    let header = TransportHeader::new(5, 9, 0, 0, Opcode::Information);
    hears(&mut router, worse, Frame::new(network, &header, b"73").encode(), None);
    assert!(goes_by(&mut router, "W1AW", &to_better));
}

fn told_at_its_end(
    session: &mut session::Session,
    asked: bool,
    written: u64,
) -> Cause<urf::netrom::wire::Ended> {
    let Some(Received::Closed(why)) = told(session).pop() else {
        panic!("the circuit has ended");
    };
    let owed = written > session.figures().acknowledged;
    rings::Ended { why, asked, owed }.told::<Netrom>()
}

#[test]
fn a_session_that_asked_to_disconnect_is_told_whether_the_far_end_had_taken_everything() {
    use urf::netrom::wire::Ended;
    let far_end_hangs_up = (Opcode::DisconnectRequest, (0, 0));
    let far_end_acknowledges = (Opcode::InformationAck, (0, 1));
    let disconnect_finishes = (Opcode::DisconnectAck, (0, 0));
    for (said, why) in [
        (vec![far_end_hangs_up], Ended::Disconnected),
        (vec![far_end_acknowledges, far_end_hangs_up], Ended::Shutdown),
        (vec![far_end_acknowledges, disconnect_finishes], Ended::Shutdown),
    ] {
        let (mut router, small, _large, _frames) = test_router();
        let via = Via { id: id("VK2AAA"), port: small };
        let (circuit, _link, mut caller) = circuit_up_to(&mut router, via);
        let _ = told(&mut caller);
        let now = router.now;
        let last = Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(b"73") };
        assert!(router.step(Picked::Session(circuit, Ok(last)), now));
        caller.disconnect().unwrap();
        assert!(router.step(Picked::Session(circuit, Ok(Request::Disconnect(None))), now));
        for &(opcode, numbers) in &said {
            router.on_local(via, &said_on(circuit, via, opcode, numbers, b""));
        }
        assert_eq!(told_at_its_end(&mut caller, true, 1), Cause::Protocol(why), "{said:?}");
    }
}

#[test]
fn a_session_whose_last_write_the_circuit_had_not_taken_is_told_the_far_end_did_not_take_it() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, _link, mut caller) = circuit_up_to(&mut router, via);
    let _ = told(&mut caller);
    caller.send(Pid::NoLayer3, Bytes::from_static(b"73")).unwrap();
    caller.disconnect().unwrap();
    router.on_local(via, &said_on(circuit, via, Opcode::DisconnectRequest, (0, 0), b""));
    let disconnected = Cause::Protocol(urf::netrom::wire::Ended::Disconnected);
    assert_eq!(told_at_its_end(&mut caller, true, 1), disconnected);
}

#[test]
fn a_message_in_two_pieces_counts_as_acknowledged_once_the_far_end_has_both() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, _link, caller) = circuit_up_to(&mut router, via);
    let message = Bytes::from(vec![b'7'; 60]);
    let written = Request::Data { pid: Pid::NoLayer3, data: message };
    assert!(router.step(Picked::Session(circuit, Ok(written)), router.now));
    for (nr, acknowledged) in [(1, 0), (2, 1)] {
        router.on_local(via, &said_on(circuit, via, Opcode::InformationAck, (0, nr), b""));
        assert_eq!(caller.figures().acknowledged, acknowledged);
    }
}

#[test]
fn an_empty_message_crosses_a_circuit_in_each_direction() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, link, mut caller) = circuit_up_to(&mut router, via);
    let _ = told(&mut caller);
    let empty = Request::Data { pid: Pid::NoLayer3, data: Bytes::new() };
    assert!(router.step(Picked::Session(circuit, Ok(empty)), router.now));
    let [frame] = &netrom_frames_sent(&link)[..] else {
        panic!("one frame for the message");
    };
    let (header, info) = frame.transport().unwrap();
    assert_eq!((header.opcode(), &info[..]), (Opcode::Information, &b""[..]));

    router.on_local(via, &said_on(circuit, via, Opcode::Information, (0, 1), b""));
    let empty = Received::Data { pid: Pid::NoLayer3, data: Bytes::new() };
    assert_eq!(told(&mut caller), vec![empty]);
}

#[test]
fn a_far_end_that_hangs_up_when_its_connect_acknowledgment_was_lost_ends_the_call_and_is_told() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let (_, mut caller) = places(&mut router, calling(via.id, id("N7LEM")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    assert_eq!(opcodes_sent(&link), [Opcode::ConnectRequest]);

    router.on_local(via, &said_on(circuit, via, Opcode::DisconnectRequest, (0, 0), b""));
    let last = told(&mut caller).pop();
    assert_eq!(last, Some(Received::Closed(session::Closed::Normal)));
    assert!(router.circuits.is_empty());
    let names = (circuit.index, circuit.id);
    assert_eq!(
        netrom_frames_sent(&link),
        [Frame::new(
            NetworkHeader::new(id("NJ7P-1").into(), via.id.into(), 7),
            &TransportHeader::new(names.0, names.1, names.0, names.1, Opcode::Reset),
            b""
        )]
    );
}

#[test]
fn a_circuit_with_no_other_route_ends_with_port_down_when_its_link_does() {
    use urf::packet::wire::Local;
    let (mut router, small, _large, _frames) = test_router();
    let (a, b) = (Via { id: id("VK2AAA"), port: small }, Via { id: id("VK2BBB"), port: small });
    let (_, _to_a, mut by_a) = circuit_up_to(&mut router, a);
    let _ = told(&mut by_a);
    lose_link(&mut router, b);
    assert_eq!(told(&mut by_a), vec![], "another neighbor's link");
    lose_link(&mut router, a);
    assert_eq!(told_at_its_end(&mut by_a, false, 0), Cause::Local(Local::PortDown));
    assert!(router.circuits.is_empty());
}

#[test]
fn a_call_still_being_placed_outlives_the_link_it_was_asked_on() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (_link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let (_, mut caller) = places(&mut router, calling(via.id, id("N7LEM")));
    let _ = told(&mut caller);
    lose_link(&mut router, via);
    assert_eq!(told(&mut caller), vec![]);
    assert_eq!(router.circuits.len(), 1);
}

fn passed_on_to(router: &mut Router, via: Via<port::Num>, frames: usize) -> Bytes {
    let from = Via { id: id("VK2AAA"), port: port::num(1) };
    let header = TransportHeader::new(5, 9, 0, 0, Opcode::Information);
    let frame = |ttl| {
        let network = NetworkHeader::new(from.id.into(), via.id.into(), ttl);
        Frame::new(network, &header, b"73").encode()
    };
    hears_a_broadcast(router, via, &[]);
    for _ in 0..frames {
        hears(router, from, frame(7), None);
    }
    Bytes::from(frame(6))
}

fn passes(router: &mut Router, seconds: u64) {
    let now = router.now + Duration::from_secs(seconds);
    assert!(router.step(Picked::Nothing, now));
}

#[test]
fn word_of_a_lost_node_goes_ahead_of_the_frames_that_wait_for_a_full_link() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
    assert_eq!(told_within_10_s(&mut router, &to_b), [way_to_w1aw(2, 101)]);
    let frame = passed_on_to(&mut router, b, 80);
    assert_eq!(router.links.queued(b), 64);

    hears(&mut router, a, way_to_w1aw(31, 60_000).encode(), None);
    passes(&mut router, 9);
    assert_eq!(netrom_frames(&to_b), vec![frame.clone(); 8]);
    passes(&mut router, 1);
    let gone = Bytes::from(way_to_w1aw(31, 60_000).encode());
    assert_eq!(netrom_frames(&to_b), [vec![gone], vec![frame; 7]].concat());
}

#[test]
fn an_interlink_that_takes_no_word_of_a_lost_node_for_ten_seconds_is_taken_down() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
    assert_eq!(told_within_10_s(&mut router, &to_b), [way_to_w1aw(2, 101)]);
    let _ = passed_on_to(&mut router, b, 8);

    hears(&mut router, a, way_to_w1aw(31, 60_000).encode(), None);
    assert_eq!(served::Thread::deadline(&router), Some(router.now + Duration::from_secs(10)));
    passes(&mut router, 9);
    assert!(router.links.is_up(b));
    passes(&mut router, 1);
    assert!(!router.links.is_up(b));
    assert_eq!(to_b.aborts().try_recv(), Ok(None));
}

fn has_the_limit(router: &mut Router, via: Via<port::Num>, negative_limit: NegativeLimit) {
    let inp3 = Some(Inp3Settings { negative_limit });
    let route = StaticRoute { neighbor: via.id, port: via.port, quality: None, inp3 };
    let (told, _switch_told) = crossbeam_channel::bounded(1);
    router.on_command(Command::Route(RouteCommand::Lock { route, told }));
}

fn word_of_a_lost_node_waits_for(
    router: &mut Router,
    a: Via<port::Num>,
    (b, to_b): (Via<port::Num>, &Attachment),
) {
    hears(router, a, way_to_w1aw(1, 100).encode(), None);
    assert_eq!(told_within_10_s(router, to_b), [way_to_w1aw(2, 101)]);
    let _ = passed_on_to(router, b, 8);
    hears(router, a, way_to_w1aw(31, 60_000).encode(), None);
}

#[test]
fn a_neighbor_given_a_longer_limit_has_that_long_to_take_word_of_a_lost_node() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    has_the_limit(&mut router, b, NegativeLimit::after(Duration::from_secs(30)).unwrap());
    word_of_a_lost_node_waits_for(&mut router, a, (b, &to_b));
    passes(&mut router, 29);
    assert!(router.links.is_up(b));
    passes(&mut router, 1);
    assert!(!router.links.is_up(b));
}

#[test]
fn a_neighbor_with_no_limit_keeps_its_link_and_is_told_first_when_it_takes_something() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    has_the_limit(&mut router, b, NegativeLimit::NONE);
    word_of_a_lost_node_waits_for(&mut router, a, (b, &to_b));
    let frame = passed_on_to(&mut router, b, 1);
    passes(&mut router, 40);
    assert!(router.links.is_up(b));
    assert_eq!(netrom_frames(&to_b), vec![frame.clone(); 8]);
    passes(&mut router, 1);
    let gone = Bytes::from(way_to_w1aw(31, 60_000).encode());
    assert_eq!(netrom_frames(&to_b), [gone, frame]);
}

#[test]
fn the_limit_runs_anew_for_each_rif_with_worse_news() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    let nodes = |ticks| Rif { rips: many_nodes(200, ticks) };
    hears(&mut router, a, nodes(100).encode(), None);
    passes(&mut router, 10);
    while !netrom_frames(&to_b).is_empty() {
        passes(&mut router, 0);
    }
    let _ = passed_on_to(&mut router, b, 8);
    hears(&mut router, a, nodes(60_000).encode(), None);
    for _ in 0..12 {
        passes(&mut router, 9);
        assert!(to_b.asked().is_ok(), "the link takes one frame every 9 s");
        let now = router.now;
        assert!(router.step(Picked::Nothing, now));
        assert!(router.links.is_up(b));
    }
}

#[test]
fn news_of_a_new_node_waits_behind_the_frames_there_and_ahead_of_those_that_follow() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    let frame = passed_on_to(&mut router, b, 10);
    hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
    passes(&mut router, 10);
    let _ = passed_on_to(&mut router, b, 1);
    passes(&mut router, 100);
    assert!(router.links.is_up(b), "only worse news has a limit");

    assert_eq!(netrom_frames(&to_b), vec![frame.clone(); 8]);
    passes(&mut router, 1);
    let news = Bytes::from(way_to_w1aw(2, 101).encode());
    assert_eq!(netrom_frames(&to_b), [frame.clone(), frame.clone(), news, frame]);
}

#[test]
fn a_node_lost_before_its_news_has_gone_is_never_mentioned() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    let frame = passed_on_to(&mut router, b, 8);
    hears(&mut router, a, way_to_w1aw(1, 100).encode(), None);
    passes(&mut router, 10);
    hears(&mut router, a, way_to_w1aw(31, 60_000).encode(), None);
    passes(&mut router, 10);
    assert_eq!(netrom_frames(&to_b), vec![frame; 8]);
    passes(&mut router, 1);
    assert_eq!(netrom_frames(&to_b), Vec::<Bytes>::new());
}

fn many_nodes(count: u16, ticks: u64) -> Vec<protocol::netrom::inp3::Rip> {
    let letter = |n: u16| char::from(b'A' + u8::try_from(n % 26).expect("a letter"));
    let nodes = (0..count).map(|n| format!("K1{}{}{}", letter(n / 676), letter(n / 26), letter(n)));
    nodes
        .map(|node| protocol::netrom::inp3::Rip {
            node: id(&node),
            metric: Metric::new(Duration::from_millis(10 * ticks), 1),
            options: vec![],
        })
        .collect()
}

#[test]
fn a_table_far_larger_than_the_links_queue_is_told_to_a_neighbor_whose_link_stays_up() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(3_000);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let nodes = many_nodes(2_000, 100);
    for rips in nodes.chunks(20) {
        hears(&mut router, a, Rif { rips: rips.to_vec() }.encode(), None);
    }
    let (b, to_b) = asks_for_inp3(&mut router, "K7ABC", "$N");
    reflects(&mut router, b, &to_b);
    let mut told = Vec::new();
    loop {
        let rifs = rifs_in(&netrom_frames(&to_b));
        if rifs.is_empty() {
            break;
        }
        assert!(rifs.len() <= session::DOWN_CAPACITY);
        told.extend(rifs.into_iter().flat_map(|rif| rif.rips));
        passes(&mut router, 0);
    }
    assert!(router.links.is_up(b));
    let mut expected: Vec<station::Id> = nodes.iter().map(|rip| rip.node).collect();
    expected.push(id("NJ7P-1"));
    assert_eq!(told.iter().map(|rip| rip.node).collect::<Vec<_>>(), expected);
}

#[test]
fn an_rtt_message_waits_for_a_link_whose_queue_is_full_instead_of_being_dropped() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (b, _to_b) = interlinked(&mut router, "K7ABC", "$N");
    let _ = passed_on_to(&mut router, b, 80);
    assert_eq!(router.links.queued(b), 64);
    passes(&mut router, 240);
    assert_eq!(router.links.queued(b), 65);
}

fn link_reports(router: &mut Router, link: &Attachment, segments: bool, n1: u16) {
    link_reports_paclen(router, link, segments, (n1, n1));
}

fn link_reports_paclen(
    router: &mut Router,
    link: &Attachment,
    segments: bool,
    (n1, paclen): (u16, u16),
) {
    let effective = session::Effective {
        modulus: urf_protocol::ax25::Modulus::Mod8,
        window: 4,
        n1,
        paclen,
        compression: false,
        largest_packet: usize::from(n1),
        segments,
    };
    let up = Received::Connected(Established::Ax25(effective));
    link.room().unwrap().expect("room").send(up);
    passes(router, 0);
}

fn writes(router: &mut Router, circuit: CircuitId, len: usize) {
    let data = Request::Data { pid: Pid::NoLayer3, data: Bytes::from(vec![b'7'; len]) };
    let now = router.now;
    assert!(router.step(Picked::Session(circuit, Ok(data)), now));
}

fn lengths_sent(link: &Attachment) -> Vec<usize> {
    netrom_frames(link).iter().map(Bytes::len).collect()
}

#[test]
fn a_circuits_frames_are_no_longer_than_one_frame_of_a_link_that_does_not_segment() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, link, _caller) = circuit_up_to(&mut router, via);
    writes(&mut router, circuit, 70);
    assert_eq!(lengths_sent(&link), [60, 50]);
}

#[test]
fn a_circuits_frames_are_netroms_longest_on_a_link_that_segments() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, link, _caller) = circuit_up_to(&mut router, via);
    link_reports(&mut router, &link, true, 60);
    writes(&mut router, circuit, 300);
    assert_eq!(lengths_sent(&link), [256, 84]);
}

#[test]
fn what_is_written_before_a_circuit_is_up_goes_in_frames_its_link_carries() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let (_, _caller) = places(&mut router, calling(via.id, id("N7LEM")));
    let circuit = *router.served.keys().next().expect("the circuit is served");
    writes(&mut router, circuit, 70);
    let _ = netrom_frames(&link);
    router.on_local(via, &said_on(circuit, via, Opcode::ConnectAck, (5, 9), &[2]));
    assert_eq!(lengths_sent(&link), [60, 50]);
}

struct TwoWays {
    router: Router,
    small: Via<port::Num>,
    large: Via<port::Num>,
    to_large: Attachment,
    _to_small: Attachment,
    _frames: crossbeam_channel::Receiver<crate::port::Leaving>,
}

fn best_by_the_large_port() -> TwoWays {
    let (mut router, small, large, _frames) = test_router();
    let small = Via { id: id("VK2AAA"), port: small };
    let large = Via { id: id("K7ABC"), port: large };
    let (to_large, session) = session::attach();
    router.links.adopt(link_to(large), session);
    let (_to_small, session) = session::attach();
    router.links.adopt(link_to(small), session);
    hears_nodes(&mut router, large, &[("W1AW", "HQ", 250)]);
    TwoWays { router, small, large, to_large, _to_small, _frames }
}

impl TwoWays {
    fn calls_w1aw(&mut self, through: Option<FirstHop>) -> (CircuitId, session::Session) {
        let call = Call { through, ..calling(id("W1AW"), id("N7LEM")) };
        let (_, caller) = places(&mut self.router, call);
        let circuit = *self.router.served.keys().next().expect("the circuit is served");
        self.w1aw_says(circuit, Opcode::ConnectAck, (5, 9), &[2]);
        let _ = netrom_frames(&self.to_large);
        (circuit, caller)
    }

    fn w1aw_says(&mut self, circuit: CircuitId, opcode: Opcode, seq: (u8, u8), info: &[u8]) {
        let w1aw = Via { id: id("W1AW"), port: self.large.port };
        self.router.on_local(self.large, &said_on(circuit, w1aw, opcode, seq, info));
    }
}

#[test]
fn a_circuits_frames_fit_every_way_there_is_to_its_node_and_not_only_the_best() {
    let mut ways = best_by_the_large_port();
    hears_nodes(&mut ways.router, ways.small, &[("W1AW", "HQ", 100)]);
    let (circuit, _caller) = ways.calls_w1aw(None);
    writes(&mut ways.router, circuit, 70);
    assert_eq!(lengths_sent(&ways.to_large), [60, 50]);
}

#[test]
fn a_circuit_through_a_given_first_neighbor_is_held_to_that_neighbors_link_alone() {
    let mut ways = best_by_the_large_port();
    hears_nodes(&mut ways.router, ways.small, &[("W1AW", "HQ", 100)]);
    let through = FirstHop { neighbor: ways.large.id, port: Some(ways.large.port) };
    let (circuit, _caller) = ways.calls_w1aw(Some(through));
    writes(&mut ways.router, circuit, 300);
    assert_eq!(lengths_sent(&ways.to_large), [256, 84]);
}

#[test]
fn what_waits_for_the_window_as_a_way_that_carries_less_is_learned_goes_in_shorter_frames() {
    let mut ways = best_by_the_large_port();
    let (circuit, _caller) = ways.calls_w1aw(None);
    writes(&mut ways.router, circuit, 542);
    assert_eq!(lengths_sent(&ways.to_large), [256, 256]);
    hears_nodes(&mut ways.router, ways.small, &[("W1AW", "HQ", 100)]);
    ways.w1aw_says(circuit, Opcode::InformationAck, (0, 2), b"");
    assert_eq!(lengths_sent(&ways.to_large), [60, 50]);
}

#[test]
fn a_rif_is_no_longer_than_the_neighbors_link_carries() {
    let Inp3Router { mut router, _frames, _listening } = inp3_router(400);
    let (a, _to_a) = interlinked(&mut router, "K1ABC", "$N");
    let (_b, to_b) = interlinked(&mut router, "K7ABC", "$N");
    link_reports(&mut router, &to_b, false, 60);
    let metric = Metric::new(Duration::from_secs(1), 1);
    let rips = (b'A'..=b'H').map(|last| protocol::netrom::inp3::Rip {
        node: id(&format!("W1A{}", char::from(last))),
        metric,
        options: vec![],
    });
    hears(&mut router, a, Rif { rips: rips.collect() }.encode(), None);
    let mut told = Vec::new();
    for _ in 0..4 {
        passes(&mut router, 10);
        told.extend(rifs_in(&netrom_frames(&to_b)));
    }
    let lengths: Vec<usize> = told.iter().map(|rif| rif.encode().len()).collect();
    assert_eq!(lengths, [56, 34]);
}

#[test]
fn an_rtt_message_and_the_reflection_of_a_neighbors_fit_a_link_that_carries_178_octets() {
    let via = Via { id: id("VK2EEE"), port: port::num(2) };
    let (mut router, _small, _large, _frames) = test_router_with(|config, routes| {
        config.inp3 = Some(Inp3Config::default());
        routes.push(StaticRoute { inp3: Some(Default::default()), ..route_to("VK2EEE") });
    });
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    link_reports(&mut router, &link, false, 178);
    assert_eq!(lengths_sent(&link), [178]);

    let theirs = rtt_from(via, "$N");
    hears(&mut router, via, theirs.clone(), None);
    let mut back = theirs[..178].to_vec();
    back[14] -= 1;
    assert_eq!(netrom_frames(&link), [Bytes::from(back)]);
}

#[test]
fn a_neighbor_whose_link_cannot_carry_an_rtt_message_is_not_measured_and_its_link_stays_up() {
    let via = Via { id: id("VK2EEE"), port: port::num(2) };
    let (mut router, _small, _large, _frames) = test_router_with(|config, routes| {
        config.inp3 = Some(Inp3Config::default());
        routes.push(StaticRoute { inp3: Some(Default::default()), ..route_to("VK2EEE") });
    });
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    link_reports(&mut router, &link, false, 108);
    hears(&mut router, via, rtt_from(via, "$M9000 $N $H30"), None);
    for _ in 0..10 {
        passes(&mut router, 60);
    }
    assert_eq!(lengths_sent(&link), Vec::<usize>::new());
    assert!(router.links.is_up(via));

    link_reports(&mut router, &link, true, 108);
    assert_eq!(lengths_sent(&link), [256]);
}

fn router_on_a_port_with_paclen_160() -> Commanded {
    commanded_router_over(test_mac_with_paclen("vhf", 256, 160), |_, _| {})
}

#[test]
fn a_circuit_of_ours_is_cut_at_the_ports_paclen_and_a_frame_passed_on_goes_whole() {
    let Commanded { mut router, small, large, .. } = router_on_a_port_with_paclen_160();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, link, _caller) = circuit_up_to(&mut router, via);
    writes(&mut router, circuit, 200);
    assert_eq!(lengths_sent(&link), [160, 80]);

    let from = Via { id: id("K7ABC"), port: large };
    let transit = |ttl| {
        let network = NetworkHeader::new(from.id.into(), via.id.into(), ttl);
        let header = TransportHeader::new(5, 9, 0, 0, Opcode::Information);
        Frame::new(network, &header, &[b'7'; 236]).encode()
    };
    hears(&mut router, from, transit(7), None);
    let passed_on = Bytes::from(transit(6));
    assert_eq!(passed_on.len(), 256);
    assert_eq!(netrom_frames(&link), [passed_on]);
}

#[test]
fn a_circuit_of_ours_sends_netroms_longest_frames_on_a_link_that_segments_whatever_the_paclen() {
    let Commanded { mut router, small, .. } = router_on_a_port_with_paclen_160();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, link, _caller) = circuit_up_to(&mut router, via);
    link_reports_paclen(&mut router, &link, true, (256, 160));
    writes(&mut router, circuit, 300);
    assert_eq!(lengths_sent(&link), [256, 84]);
}

#[test]
fn a_datagram_of_ours_is_held_to_the_ports_paclen() {
    let Commanded { mut router, small, .. } = router_on_a_port_with_paclen_160();
    let (link, session) = session::attach();
    router.links.adopt(link_to(Via { id: id("VK2AAA"), port: small }), session);
    let ip = urf::netrom::wire::ClientFamily::IP;
    let refused = router.send_datagram(id("VK2AAA"), ip, &[b'7'; 141]);
    assert_eq!(refused, Err(NotSent::TooLong { most: 140 }));
    assert_eq!(router.send_datagram(id("VK2AAA"), ip, &[b'7'; 140]), Ok(()));
    assert_eq!(lengths_sent(&link), [160]);
}

#[test]
fn a_nodes_broadcast_is_cut_at_the_ports_paclen() {
    let Commanded { mut router, large, frames, .. } = router_on_a_port_with_paclen_160();
    let _listening = router.switch.listeners().open(
        crate::listener::Kind::Netrom,
        crate::listener::Address::Station(id("NJ7P-1")),
        crate::listener::Ports::Every,
    );
    let nodes = ["W1AA", "W1AB", "W1AC", "W1AD", "W1AE", "W1AF", "W1AG", "W1AH"];
    let nodes = nodes.map(|node| (node, "HQ", 200));
    hears_nodes(&mut router, Via { id: id("K7ABC"), port: large }, &nodes);
    broadcasts(&mut router);
    let sent = frames.try_iter().map(|bytes| urf::ax25::codec::Frame::parse(&bytes).unwrap());
    assert_eq!(sent.map(|frame| frame.info().len()).max(), Some(7 + 7 * 21));
}

#[test]
fn an_rtt_message_of_ours_is_held_to_the_ports_paclen_and_a_neighbors_goes_back_whole() {
    let via = Via { id: id("VK2EEE"), port: port::num(1) };
    let on_vhf = test_mac_with_paclen("vhf", 256, 160);
    let Commanded { mut router, .. } = commanded_router_over(on_vhf, |config, routes| {
        config.inp3 = Some(Inp3Config::default());
        let route = StaticRoute { port: via.port, ..route_to("VK2EEE") };
        routes.push(StaticRoute { inp3: Some(Default::default()), ..route });
    });
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    link_reports_paclen(&mut router, &link, false, (256, 160));
    assert_eq!(lengths_sent(&link), [160]);

    let mut back = rtt_from(via, "$N");
    hears(&mut router, via, back.clone(), None);
    back[14] -= 1;
    assert_eq!(back.len(), 256);
    assert_eq!(netrom_frames(&link), [Bytes::from(back)]);
}

fn as_a_stream() -> Settings<Setting> {
    Settings::new(vec![Setting::Stream(true)]).unwrap()
}

fn stream_up_to(router: &mut Router, via: Via<port::Num>) -> (CircuitId, session::Session) {
    let call = Call { settings: as_a_stream(), ..calling(via.id, id("N7LEM")) };
    let before: BTreeSet<CircuitId> = router.served.keys().copied().collect();
    let (_, caller) = places(router, call);
    let added = router.served.keys().find(|circuit| !before.contains(circuit));
    let circuit = *added.expect("the circuit is served");
    router.on_local(via, &said_on(circuit, via, Opcode::ConnectAck, (5, 9), &[2]));
    (circuit, caller)
}

struct Streaming {
    router: Router,
    via: Via<port::Num>,
    link: Attachment,
    circuit: CircuitId,
    caller: session::Session,
    _frames: crossbeam_channel::Receiver<crate::port::Leaving>,
}

fn streaming() -> Streaming {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (link, session) = session::attach();
    router.links.adopt(link_to(via), session);
    let (circuit, caller) = stream_up_to(&mut router, via);
    let _ = netrom_frames(&link);
    Streaming { router, via, link, circuit, caller, _frames }
}

fn texts_sent(link: &Attachment) -> Vec<Bytes> {
    let sent = netrom_frames_sent(link);
    sent.iter()
        .map(|frame| {
            let (header, info) = frame.transport().unwrap();
            assert_eq!((header.opcode(), header.more_follows()), (Opcode::Information, false));
            info
        })
        .collect()
}

impl Streaming {
    fn writes(&mut self, circuit: CircuitId, text: &'static str) {
        let data = Request::Data { pid: Pid::NoLayer3, data: Bytes::from_static(text.as_bytes()) };
        self.steps(Picked::Session(circuit, Ok(data)));
    }

    fn steps(&mut self, picked: Picked<FromLink, Command, CircuitId>) {
        let now = self.router.now;
        assert!(self.router.step(picked, now));
    }

    fn waits(&mut self, ms: u64) {
        self.router.now += Duration::from_millis(ms);
        self.steps(Picked::Nothing);
    }

    fn channel_is(&self, busy: bool) {
        let mac = self.router.switch.mac(self.via.port).unwrap();
        mac.hears_of_channel(crate::busy::Report::Carrier(busy), self.router.now);
    }

    fn channel_clears(&mut self) {
        self.steps(Picked::Tap(FromLink::ChannelClear(self.via.port)));
    }
}

#[test]
fn a_stream_circuit_is_cut_at_what_its_link_carries_and_reports_that_size() {
    let mut stream = streaming();
    writes(&mut stream.router, stream.circuit, 70);
    assert_eq!(lengths_sent(&stream.link), [60, 50]);
    assert_eq!(stream.caller.figures().effective_packet_size, Bounded::new(40));
}

fn link_cuts_streams_at(link: &Attachment, size: u32) {
    let up = session::Effective {
        modulus: urf_protocol::ax25::Modulus::Mod8,
        window: 4,
        n1: 256,
        paclen: 256,
        compression: false,
        largest_packet: 256,
        segments: false,
    };
    link.report_figures(session::Figures {
        link: Some(up),
        effective_packet_size: Bounded::new(size),
        ..session::Figures::default()
    });
}

#[test]
fn a_stream_circuit_is_cut_at_the_size_its_link_has_fallen_to_less_the_headers_and_says_so() {
    let mut stream = streaming();
    let size = |stream: &Streaming| stream.caller.figures().effective_packet_size;
    link_cuts_streams_at(&stream.link, 96);
    writes(&mut stream.router, stream.circuit, 130);
    assert_eq!(lengths_sent(&stream.link), [96, 74]);
    assert_eq!(size(&stream), Bounded::new(76));
    link_cuts_streams_at(&stream.link, 64);
    stream.steps(Picked::Nothing);
    assert_eq!(size(&stream), Bounded::new(44));
    link_cuts_streams_at(&stream.link, 256);
    stream.steps(Picked::Nothing);
    assert_eq!(size(&stream), Bounded::new(236));
}

#[test]
fn a_packet_circuit_is_not_cut_at_the_size_its_link_has_fallen_to() {
    let (mut router, small, _large, _frames) = test_router();
    let via = Via { id: id("VK2AAA"), port: small };
    let (circuit, link, _caller) = circuit_up_to(&mut router, via);
    link_cuts_streams_at(&link, 96);
    writes(&mut router, circuit, 130);
    assert_eq!(lengths_sent(&link), [150]);
}

#[test]
fn a_stream_circuit_is_not_cut_while_a_frame_waits_for_its_link() {
    let mut stream = streaming();
    let circuit = stream.circuit;
    stream.writes(circuit, "a");
    stream.writes(circuit, "b");
    stream.writes(circuit, "c");
    assert_eq!(texts_sent(&stream.link), ["a"]);
    stream.steps(Picked::Nothing);
    assert_eq!(texts_sent(&stream.link), ["bc"]);
}

#[test]
fn a_stream_circuit_is_not_cut_while_the_channel_is_busy_and_is_when_it_clears() {
    let mut stream = streaming();
    let circuit = stream.circuit;
    stream.channel_is(true);
    stream.writes(circuit, "a");
    stream.writes(circuit, "b");
    assert_eq!(texts_sent(&stream.link), [""; 0]);
    stream.channel_clears();
    assert_eq!(texts_sent(&stream.link), ["ab"], "though the channel is taken again");
    stream.writes(circuit, "c");
    assert_eq!(texts_sent(&stream.link), [""; 0]);
    stream.channel_is(false);
    stream.steps(Picked::Nothing);
    assert_eq!(texts_sent(&stream.link), ["c"]);
}

#[test]
fn a_stream_circuits_remainder_goes_after_its_quiet_time_and_the_router_wakes_for_it() {
    let mut stream = streaming();
    let (start, circuit) = (stream.router.now, stream.circuit);
    stream.writes(circuit, "a");
    assert_eq!(texts_sent(&stream.link), ["a"]);
    stream.waits(200);
    stream.writes(circuit, "b");
    assert_eq!(texts_sent(&stream.link), [""; 0]);
    let deadline = served::Thread::deadline(&stream.router);
    assert_eq!(deadline, Some(start + Duration::from_millis(600)));
    stream.waits(400);
    assert_eq!(texts_sent(&stream.link), ["b"]);
}

#[test]
fn a_stream_circuits_remainder_waits_no_longer_than_t2_of_its_port() {
    let mut stream = streaming();
    let circuit = stream.circuit;
    stream.writes(circuit, "a");
    stream.waits(400);
    assert_eq!(texts_sent(&stream.link), ["a"]);
    stream.writes(circuit, "b");
    stream.waits(400);
    stream.writes(circuit, "c");
    assert_eq!(texts_sent(&stream.link), [""; 0]);
    stream.waits(100);
    assert_eq!(texts_sent(&stream.link), ["bc"], "500 ms after b was written");
}

#[test]
fn a_flush_of_a_stream_circuit_sends_its_remainder() {
    let mut stream = streaming();
    let circuit = stream.circuit;
    stream.writes(circuit, "a");
    stream.waits(200);
    stream.writes(circuit, "b");
    assert_eq!(texts_sent(&stream.link), ["a"]);
    stream.steps(Picked::Session(circuit, Ok(Request::Flush)));
    assert_eq!(texts_sent(&stream.link), ["b"]);
}

#[test]
fn stream_circuits_through_one_neighbor_are_all_cut_when_the_channel_clears() {
    let mut stream = streaming();
    let first = stream.circuit;
    let (second, _caller) = stream_up_to(&mut stream.router, stream.via);
    let _ = netrom_frames(&stream.link);
    stream.channel_is(true);
    stream.writes(first, "one");
    stream.writes(second, "two");
    stream.channel_clears();
    assert_eq!(texts_sent(&stream.link), ["one", "two"]);
}

#[test]
fn a_stream_circuit_that_is_disconnected_sends_what_it_holds_first() {
    let mut stream = streaming();
    let (circuit, via) = (stream.circuit, stream.via);
    stream.writes(circuit, "7");
    stream.waits(200);
    stream.writes(circuit, "3");
    assert_eq!(texts_sent(&stream.link), ["7"]);
    stream.steps(Picked::Session(circuit, Ok(Request::Disconnect(None))));
    assert_eq!(texts_sent(&stream.link), ["3"]);
    stream.router.on_local(via, &said_on(circuit, via, Opcode::InformationAck, (0, 2), b""));
    assert_eq!(opcodes_sent(&stream.link), [Opcode::DisconnectRequest]);
}

#[tokio::test]
async fn a_circuit_answered_as_a_stream_is_cut_and_one_answered_without_is_not() {
    for (settings, expected) in [(as_a_stream(), vec!["ab"]), (Settings::default(), vec!["a", "b"])]
    {
        let (mut router, small, _large, _frames) = test_router();
        let calls = listening_at(&router, "NJ7P-1");
        let via = Via { id: id("VK2AAA"), port: small };
        let (link, session) = session::attach();
        router.links.adopt(link_to(via), session);
        router.on_local(via, &asked_by("VK2AAA-3", "NJ7P-1"));
        let Some(Incoming::Circuit { held, .. }) = calls.try_take() else {
            panic!("a NET/ROM call is offered held");
        };
        let accepted = tokio::spawn(held.accept(settings));
        tokio::task::yield_now().await;
        let now = router.now;
        assert!(router.step(Picked::Nothing, now));
        let _caller = accepted.await.unwrap().expect("accepted");
        let _ = netrom_frames(&link);
        let circuit = CircuitId::new(1, 1);
        let mac = router.switch.mac(small).unwrap();
        mac.hears_of_channel(crate::busy::Report::Carrier(true), now);
        for text in ["a", "b"] {
            let data = Bytes::from_static(text.as_bytes());
            let written = Request::Data { pid: Pid::NoLayer3, data };
            assert!(router.step(Picked::Session(circuit, Ok(written)), now));
        }
        assert!(router.step(Picked::Tap(FromLink::ChannelClear(small)), now));
        assert_eq!(texts_sent(&link), expected);
    }
}
