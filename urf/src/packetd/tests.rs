// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use packet_api::v1::bind_request;
use tokio::sync::{broadcast, mpsc};

use super::*;
use crate::packet::double::{Double, Recorder, serve_at, serve_control};
use crate::transport::{Endpoint, Port};
use crate::types::circuit::Received;
use crate::types::rose::Address;
use crate::wire::rose;
use crate::wire::station::{Identity as StationIdentity, Routes};

fn id(call: &str) -> station::Id {
    station::Id::parse(call).unwrap()
}

#[tokio::test]
async fn packetds_ports_are_numbered_as_it_lists_them() {
    let address = serve_at(Double::default()).await;
    let protocol = Protocol::attach(&address, broadcast::channel(4).0);
    let listed = tokio::time::timeout(Duration::from_secs(10), async {
        while protocol.ports().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        protocol.ports()
    });
    let listed = listed.await.unwrap();
    assert_eq!(
        listed.values().map(|p| (p.num.get(), p.name.to_string())).collect::<Vec<_>>(),
        [(1, "vhf".to_owned()), (2, "LOCAL".to_owned())]
    );
}

const WAIT: Duration = Duration::from_secs(10);

fn listeners() -> Listeners {
    let destinations =
        crate::session::Destinations::from_config(&crate::test_util::test_config()).unwrap();
    Listeners::new(&id("N7LEM"), None, &destinations)
}

async fn brought_up(double: Double) -> (tempfile::TempDir, Protocol) {
    let dir = tempfile::tempdir().unwrap();
    let control = crate::dial::SocketPath::new(dir.path().join("control.sock")).unwrap();
    serve_control(double.clone(), &control).await;
    let address = serve_at(double).await;
    let kdl = "station { id \"N7LEM\" }\nnetrom { id \"N7LEM-3\"; alias \"LEMNOD\"; }\n";
    let config = config::parse_kdl_station_config(kdl).unwrap().into_config();
    let destinations = crate::session::Destinations::from_config(&config).unwrap();
    let node = config.netrom.as_ref().map(|netrom| &netrom.id);
    let listeners = Listeners::new(&config.station.id, node, &destinations);
    let identity = identity(&config, &listeners);
    let monitor = broadcast::channel(4).0;
    let protocol = Protocol::bring_up(&control, &address, listeners, identity, monitor);
    (dir, protocol)
}

async fn stepped(packetd: &Recorder, last: &str, times: usize) -> Vec<&'static str> {
    let taken = async {
        while packetd.steps().iter().filter(|step| **step == last).count() < times {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        packetd.steps()
    };
    tokio::time::timeout(WAIT, taken).await.expect(last)
}

const BROUGHT_UP: [&str; 6] =
    ["configure", "serve_clients", "register", "bind", "bind", "start_ports"];

#[tokio::test]
async fn the_ports_are_started_once_packetd_is_configured_and_every_listener_is_open() {
    let (double, packetd) = Double::recording();
    packetd.neighbors_as(Vec::new());
    packetd.routes_as(Routes::default());
    let (_dir, protocol) = brought_up(double).await;
    assert_eq!(stepped(&packetd, "register", 1).await, ["configure", "serve_clients", "register"]);
    protocol.listen(Arc::new(NobodyHome));
    assert_eq!(stepped(&packetd, "start_ports", 1).await, BROUGHT_UP);
}

#[tokio::test]
async fn a_station_whose_own_identity_names_no_netrom_node_listens_at_no_netrom_address() {
    let (double, packetd) = Double::recording();
    packetd.neighbors_as(Vec::new());
    packetd.routes_as(Routes::default());
    let dir = tempfile::tempdir().unwrap();
    let control = crate::dial::SocketPath::new(dir.path().join("control.sock")).unwrap();
    serve_control(double.clone(), &control).await;
    let address = serve_at(double).await;
    let kdl = "station { id \"N7LEM\" }\nport \"vhf\" { address \"N7LEM-1\" }\n";
    let config = config::parse_kdl_station_config(kdl).unwrap().into_config();
    let identity = identity(&config, &listeners());
    let monitor = broadcast::channel(4).0;
    let protocol = Protocol::bring_up(&control, &address, listeners(), identity, monitor);
    protocol.listen(Arc::new(NobodyHome));
    let steps = stepped(&packetd, "start_ports", 1).await;
    assert_eq!(steps, ["configure", "serve_clients", "register", "bind", "start_ports"]);
}

#[tokio::test]
async fn a_packetd_that_restarts_is_brought_up_by_the_same_steps_again() {
    let (double, packetd) = Double::recording();
    packetd.neighbors_as(Vec::new());
    packetd.routes_as(Routes::default());
    let (_dir, protocol) = brought_up(double).await;
    protocol.listen(Arc::new(NobodyHome));
    stepped(&packetd, "start_ports", 1).await;
    packetd.end_registration();
    let steps = stepped(&packetd, "start_ports", 2).await;
    assert_eq!(steps, [BROUGHT_UP, BROUGHT_UP].concat());
}

#[tokio::test]
async fn a_packetd_that_restarts_while_it_is_configured_is_given_the_identity_again() {
    let (double, packetd) = Double::recording();
    packetd.neighbors_as(Vec::new());
    packetd.routes_as(Routes::default());
    packetd.restarts_before_routes();
    let (_dir, _protocol) = brought_up(double).await;
    assert_eq!(
        stepped(&packetd, "register", 1).await,
        ["configure", "configure", "serve_clients", "register"]
    );
    let given = packetd.configures();
    assert_eq!(given.len(), 2);
    assert_eq!(given[0], given[1]);
}

fn vhf() -> port::Name {
    port::Name::parse("vhf").unwrap()
}

#[tokio::test]
async fn a_station_with_no_packetd_places_no_call_and_offers_no_port() {
    let protocol = Protocol::none();
    let endpoint = Endpoint::Netrom { dst: id("W1AW"), user: id("N7LEM") };
    assert_eq!(protocol.connect(endpoint).await.err(), Some(ProtocolError::NotConfigured));
    let sent = protocol.send_ui(&vhf(), id("N7LEM"), id("ID"), &[], Bytes::new()).await;
    assert_eq!(sent, Err(ProtocolError::NotConfigured));
    assert_eq!(protocol.routes().await.err(), Some(ProtocolError::NotConfigured));
    assert_eq!(protocol.status().await.err(), Some(ProtocolError::NotConfigured));
    assert!(protocol.ports().is_empty());
}

fn two_meters() -> BTreeMap<port::Num, Port> {
    let num = port::Num::new(1).unwrap();
    BTreeMap::from([(num, Port { num, name: port::Name::parse("2m").unwrap() })])
}

#[tokio::test]
async fn a_double_answers_from_a_circuit_pair_and_records_what_it_sends() {
    let (calls, mut dialled) = mpsc::channel(1);
    let (ui, mut sent) = mpsc::unbounded_channel();
    let protocol = crate::test_util::Double {
        ports: vec![(1, "2m")],
        ui: Some(ui),
        ..crate::test_util::Double::answering(calls)
    }
    .protocol();
    assert_eq!(protocol.ports(), two_meters());
    let endpoint = Endpoint::Netrom { dst: id("W1AW"), user: id("N7LEM") };
    let mut placed = protocol.connect(endpoint.clone()).await.unwrap();
    let (asked, far) = dialled.recv().await.unwrap();
    assert_eq!(asked, endpoint);
    far.sender().send(Bytes::from_static(b"hi")).await.unwrap();
    assert_eq!(placed.circuit.recv().await, Ok(Received::Data(Bytes::from_static(b"hi"))));
    let port = port::Name::parse("2m").unwrap();
    protocol
        .send_ui(&port, id("N7LEM"), id("ID"), &[], Bytes::from_static(b"N7LEM"))
        .await
        .unwrap();
    assert_eq!(
        sent.recv().await,
        Some(SentUi {
            port,
            src: id("N7LEM"),
            dst: id("ID"),
            path: Vec::new(),
            payload: Bytes::from_static(b"N7LEM")
        })
    );
}

struct NobodyHome;

#[async_trait::async_trait]
impl session::Router for NobodyHome {
    async fn route(&self, _: session::Info, circuit: crate::circuit::Circuit) -> session::Answered {
        circuit.disconnect();
        session::Answered::Refused
    }
}

fn rose_node(address: &str, far_ends: rose::FarEnds) -> StationIdentity {
    let address = Address::parse(address).unwrap();
    let node = rose::Node { ax25: id("N7LEM"), address, coverage: Vec::new(), far_ends };
    StationIdentity { rose: Some(node), ..Default::default() }
}

fn rose_names_bound(packetd: &Recorder) -> Vec<rose::Name> {
    let names = packetd.binds().into_iter().filter_map(|bind| match bind.protocol {
        Some(bind_request::Protocol::Rose(bind)) => bind.name,
        _ => None,
    });
    names.map(|name| rose::Name::try_from(name).unwrap()).collect()
}

fn n7lem_at(address: &str) -> rose::Name {
    let address = Address::parse(address).unwrap();
    rose::Name::new(rose::Station { address, ax25: id("N7LEM") })
}

#[tokio::test]
async fn a_change_of_far_end_options_alone_binds_no_rose_endpoint_again() {
    let (double, packetd) = Double::recording();
    let (called, mut calls) = mpsc::unbounded_channel();
    packetd.identity_as(rose_node("3100555123", rose::FarEnds::new()));
    let address = serve_at(Double { called: Some(called), ..double }).await;
    let handle = Handle::register(dial(&address)).await.unwrap();
    let every = Duration::from_millis(10);
    let at = listening::At { handle, router: Arc::new(NobodyHome) };
    let (opening, _opened) = listening::opening();
    let following = tokio::spawn(listening::follow_rose(at, listeners(), every, opening));
    let bound = async |names: usize| {
        while rose_names_bound(&packetd).len() < names {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(WAIT, bound(1)).await.expect("the node's address is bound");

    let prefix = Address::parse("2080000000").unwrap().prefix(4);
    let options = [rose::Workaround::MessagePerPacket].into();
    packetd.identity_as(rose_node("3100555123", [(prefix, options)].into()));
    while calls.try_recv().is_ok() {}
    for _ in 0..4 {
        let read = tokio::time::timeout(WAIT, calls.recv()).await.expect("the identity is read");
        assert_eq!(read, Some("configuration"));
    }
    assert_eq!(rose_names_bound(&packetd), [n7lem_at("3100555123")]);

    packetd.identity_as(rose_node("3100555124", rose::FarEnds::new()));
    tokio::time::timeout(WAIT, bound(2)).await.expect("the node's new address is bound");
    assert_eq!(rose_names_bound(&packetd), [n7lem_at("3100555123"), n7lem_at("3100555124")]);
    following.abort();
}
