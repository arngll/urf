// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::num::NonZeroU16;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1::{answer_request, bind_request};
use station_api::v1::{FindReply, FindRequest, lookup_server};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;
use tonic::{Request, Response, Status};

use super::*;
use crate::circuit::{Circuit, Close, IdleLimit, Outgoing, Reason, Received};
use crate::packet::calls::{Cause, Figures};
use crate::packet::double::example::{
    ax25_caller, ax25_established, handed_ax25, handed_netrom, handed_rose, netrom_caller,
    netrom_established, node_identity, rose_caller, rose_established,
};
use crate::packet::double::{
    Double, Recorder, channel, connection, serve_at, serve_control, serve_descriptors, serve_on,
};
use crate::packet::identity::File;
use crate::packet::wire::Bounded;
use crate::packet::{Handed, Rung, link};
use crate::rose;
use crate::rose::Address;
use crate::session::Ringing;
use crate::station::wire::Identity as StationIdentity;
use crate::stationd::lookup::Lookup;
use crate::stationd::testing::station_socket;
use crate::telemetry::testing::{keep_warnings, warnings_about};
use crate::transport::{Address as Called, Endpoint, Port, Protocol as Over};

fn id(call: &str) -> station::Id {
    call.parse().unwrap()
}

async fn ports_listed(protocol: &Protocol) -> Vec<(u16, String)> {
    let listed = tokio::time::timeout(Duration::from_secs(10), async {
        while protocol.ports().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        protocol.ports()
    });
    let listed = listed.await.unwrap();
    listed.values().map(|p| (p.num.get(), p.name.to_string())).collect()
}

#[tokio::test]
async fn packetds_ports_are_numbered_as_it_lists_them() {
    let address = serve_at(Double::default()).await;
    let protocol = Protocol::attach(&address, broadcast::channel(4).0);
    assert_eq!(ports_listed(&protocol).await, [(1, "vhf".to_owned()), (2, "LOCAL".to_owned())]);
}

const WAIT: Duration = Duration::from_secs(10);

struct Directory(Option<crate::dial::Address>);

#[tonic::async_trait]
impl lookup_server::Lookup for Directory {
    async fn find(&self, _: Request<FindRequest>) -> Result<Response<FindReply>, Status> {
        match &self.0 {
            Some(address) => Ok(Response::new(FindReply { address: address.to_string() })),
            None => Err(Status::not_found("this station runs no packetd")),
        }
    }
}

async fn lookup(packetd: Option<crate::dial::Address>) -> Lookup {
    let directory = lookup_server::LookupServer::new(Directory(packetd));
    station_socket(tonic::transport::Server::builder().add_service(directory)).await.lookup()
}

#[tokio::test]
async fn a_program_attaches_to_the_packetd_that_the_lookup_service_finds() {
    let lookup = lookup(Some(serve_at(Double::default()).await)).await;
    let protocol = Protocol::found_by(&lookup, broadcast::channel(4).0).await.unwrap();
    assert_eq!(ports_listed(&protocol).await, [(1, "vhf".to_owned()), (2, "LOCAL".to_owned())]);
}

#[tokio::test]
async fn a_program_is_told_why_when_the_lookup_service_finds_no_packetd() {
    let found = Protocol::found_by(&lookup(None).await, broadcast::channel(4).0).await;
    let Err(crate::stationd::Error::Status(why)) = found else { panic!("packetd was found") };
    assert_eq!(why.message(), "this station runs no packetd");
}

fn listeners() -> Listeners {
    listeners_of(id("N7LEM"), id("N7LEM"))
}

fn listeners_of(node: station::Id, netrom: station::Id) -> Listeners {
    Listeners {
        node,
        ax25: [(node, port::Ports::Every)].into(),
        netrom: [(netrom, Vec::new())].into(),
        not_at: BTreeSet::new(),
    }
}

fn stated(kdl: &str) -> Identity {
    File::parse(kdl).unwrap().identity
}

async fn serving(double: Double) -> (tempfile::TempDir, Sockets) {
    let dir = tempfile::tempdir().unwrap();
    let socket = |name| crate::dial::SocketPath::new(dir.path().join(name)).unwrap();
    let (control, descriptors) = (socket("control.sock"), socket("descriptors.sock"));
    serve_control(double.clone(), &control).await;
    serve_descriptors(double.clone(), &descriptors);
    let clients = serve_at(double).await;
    (dir, Sockets { control, clients, descriptors: Some(descriptors) })
}

async fn brought_up(double: Double) -> (tempfile::TempDir, Protocol) {
    let (dir, sockets) = serving(double).await;
    (dir, bringing_up(sockets))
}

fn bringing_up(sockets: Sockets) -> Protocol {
    let listeners = listeners_of(id("N7LEM"), id("N7LEM-3"));
    let identity = stated("netrom { id \"N7LEM-3\"; alias \"LEMNOD\"; }\n");
    let monitor = broadcast::channel(4).0;
    Protocol::bring_up(sockets, listeners, Some(identity), monitor)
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
    let (_dir, sockets) = serving(double).await;
    let identity = stated("port \"vhf\" { address \"N7LEM-1\" }\n");
    let monitor = broadcast::channel(4).0;
    let protocol = Protocol::bring_up(sockets, listeners(), Some(identity), monitor);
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
async fn a_packetd_that_refuses_the_identity_is_not_brought_up_and_the_station_is_told_why() {
    let (double, packetd) = Double::recording();
    packetd.neighbors_as(Vec::new());
    packetd.routes_as(Routes::default());
    packetd.refuses_the_identity("this node does no ROSE");
    let (_dir, protocol) = brought_up(double).await;
    assert_eq!(soon(protocol.refused()).await, "this node does no ROSE");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(packetd.steps(), ["configure"]);
}

#[tokio::test]
async fn a_packetd_that_takes_the_identity_refuses_nothing() {
    let (double, packetd) = Double::recording();
    packetd.neighbors_as(Vec::new());
    packetd.routes_as(Routes::default());
    let (_dir, protocol) = brought_up(double).await;
    stepped(&packetd, "register", 1).await;
    let refused = tokio::time::timeout(Duration::from_millis(200), protocol.refused()).await;
    assert!(refused.is_err(), "{refused:?}");
}

fn quiet() -> (Double, Recorder) {
    let (double, packetd) = Double::recording();
    packetd.neighbors_as(Vec::new());
    packetd.routes_as(Routes::default());
    (double, packetd)
}

async fn sockets_at(dir: &std::path::Path) -> (tokio::net::TcpListener, Sockets) {
    let socket = |name| crate::dial::SocketPath::new(dir.join(name)).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sockets = Sockets {
        control: socket("control.sock"),
        clients: listener.local_addr().unwrap().into(),
        descriptors: Some(socket("descriptors.sock")),
    };
    (listener, sockets)
}

fn bound(packetd: &Recorder) -> Vec<String> {
    let mut binds: Vec<_> = packetd.binds().iter().map(|bind| format!("{bind:?}")).collect();
    binds.sort();
    binds
}

async fn serve_all(double: Double, listener: std::net::TcpListener, sockets: Sockets) {
    listener.set_nonblocking(true).unwrap();
    serve_descriptors(double.clone(), &sockets.descriptors.unwrap());
    serve_on(double.clone(), tokio::net::TcpListener::from_std(listener).unwrap());
    serve_control(double, &sockets.control).await;
}

#[tokio::test]
async fn a_packetd_that_dies_and_is_started_again_is_given_the_identity_and_the_listeners_again() {
    let dir = tempfile::tempdir().unwrap();
    let (listener, sockets) = sockets_at(dir.path()).await;
    let listener = listener.into_std().unwrap();
    let protocol = bringing_up(sockets.clone());
    protocol.listen(Arc::new(NobodyHome));

    let (double, first) = quiet();
    let process = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    process.spawn(serve_all(double, listener.try_clone().unwrap(), sockets.clone()));
    assert_eq!(stepped(&first, "start_ports", 1).await, BROUGHT_UP);
    process.shutdown_background();

    let (double, second) = quiet();
    serve_all(double, listener, sockets).await;
    assert_eq!(stepped(&second, "start_ports", 1).await, BROUGHT_UP);
    assert_eq!(second.configures(), first.configures());
    assert_eq!(bound(&second), bound(&first));
}

#[tokio::test]
async fn an_attempt_that_finds_no_packetd_is_logged_as_that_and_not_as_a_station_without_radio() {
    let dir = tempfile::tempdir().unwrap();
    let (_listener, sockets) = sockets_at(dir.path()).await;
    keep_warnings();
    let _protocol = bringing_up(sockets);
    let logged = tokio::time::timeout(WAIT, async {
        while warnings_about("packetd").is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    logged.await.expect("the attempt is logged");
    assert_eq!(
        warnings_about("packetd")[0],
        "packetd is not brought up yet: packetd is out of reach: \
         No such file or directory (os error 2)"
    );
}

#[tokio::test]
async fn packetd_is_serving_clients_only_once_it_has_been_brought_up() {
    let dir = tempfile::tempdir().unwrap();
    let (listener, sockets) = sockets_at(dir.path()).await;
    let protocol = bringing_up(sockets.clone());
    let mut serving = Box::pin(protocol.serving_clients());
    let early = tokio::time::timeout(Duration::from_millis(300), &mut serving).await;
    assert!(early.is_err(), "packetd is not running yet");
    let (double, packetd) = quiet();
    serve_all(double, listener.into_std().unwrap(), sockets).await;
    soon(serving).await;
    assert_eq!(packetd.steps(), ["configure", "serve_clients", "register"]);
}

#[tokio::test]
async fn a_station_with_no_packetd_never_has_one_serving_clients() {
    let serving = Protocol::none().serving_clients();
    assert!(tokio::time::timeout(Duration::from_millis(50), serving).await.is_err());
}

#[tokio::test]
async fn a_packetd_that_restarts_while_it_is_configured_is_given_the_identity_once_it_is_back() {
    let (double, packetd) = Double::recording();
    packetd.neighbors_as(Vec::new());
    packetd.routes_as(Routes::default());
    packetd.restarts_before_routes();
    let (_dir, _protocol) = brought_up(double).await;
    assert_eq!(stepped(&packetd, "register", 1).await, ["configure", "serve_clients", "register"]);
    assert_eq!(packetd.configures().len(), 1);
}

fn vhf() -> port::Name {
    "vhf".parse().unwrap()
}

#[tokio::test]
async fn a_station_with_no_packetd_places_no_call_and_offers_no_port() {
    let protocol = Protocol::none();
    let endpoint =
        Endpoint { called: transport::Called::Netrom { dst: id("W1AW") }, src: id("N7LEM") };
    assert_eq!(protocol.connect(endpoint).await.err(), Some(ProtocolError::NotConfigured));
    let sent = protocol.send_ui(&vhf(), id("N7LEM"), id("ID"), &[], Bytes::new()).await;
    assert_eq!(sent, Err(ProtocolError::NotConfigured));
    assert_eq!(protocol.paclen(&vhf()).await, Err(ProtocolError::NotConfigured));
    assert_eq!(protocol.routes().await.err(), Some(ProtocolError::NotConfigured));
    assert_eq!(protocol.networks().await.err(), Some(ProtocolError::NotConfigured));
    assert_eq!(protocol.status().await.err(), Some(ProtocolError::NotConfigured));
    assert!(protocol.ports().is_empty());
}

#[tokio::test]
async fn the_paclen_of_a_port_is_what_packetd_says_of_it_when_asked_and_not_its_largest_frame() {
    let octets = |n| NonZeroU16::new(n).unwrap();
    let offering = |paclen| link::Port {
        name: vhf(),
        offers: link::Offers::Wire,
        bit_rate: 1200,
        largest_frame: 256,
        largest_arngll_packet: octets(256),
        paclen,
        arngll_protocol: None,
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    };
    let (double, packetd) = Double::recording();
    packetd.ports_as(vec![offering(octets(160))]);
    let protocol = Protocol::attach(&serve_at(double).await, broadcast::channel(4).0);
    soon(protocol.until_attached()).await;
    assert_eq!(protocol.paclen(&vhf()).await, Ok(octets(160)));
    packetd.ports_as(vec![offering(octets(128))]);
    assert_eq!(protocol.paclen(&vhf()).await, Ok(octets(128)));
    let uhf = "uhf".parse::<port::Name>().unwrap();
    assert_eq!(
        protocol.paclen(&uhf).await,
        Err(ProtocolError::Failed("packetd offers no such port".to_owned()))
    );
}

fn every_network() -> Networks {
    use crate::netrom::routing::{Destination, Obsolescence, Quality, Word};
    use crate::packetd::testing::{neighbor_link, neighbor_status};
    use crate::station::SsidRange;

    let quality = Quality::new(192).unwrap();
    let db0fhn = id("DB0FHN");
    let ssids = SsidRange::new(db0fhn.ssid(), id("DB0FHN-15").ssid()).unwrap();
    let rose = rose::wire::NeighborState {
        restarted: true,
        role: rose::wire::Role::Dte,
        restart_again_in: None,
        out_of_order_for: None,
        calls: 2,
    };
    Networks {
        routes: Routes {
            destinations: vec![Destination {
                station: id("VK3XYZ"),
                aliases: Vec::new(),
                neighbor: id("VK2DOT-2"),
                quality,
                word: Word::Netrom { obsolescence: Obsolescence::count(6).unwrap() },
                port: vhf(),
            }],
            rose: vec![rose::wire::Route {
                prefix: "2080000000".parse::<Address>().unwrap(),
                digits: crate::packet::wire::Bounded::new(4).unwrap(),
                neighbor: id("F6BVP-11"),
                port: vhf(),
            }],
            rose_nodes: vec![rose::wire::NamedNode {
                ax25: id("F6BVP-10"),
                address: "2080175526".parse::<Address>().unwrap(),
            }],
            flexnet: vec![crate::flexnet::wire::Destination {
                addresses: crate::flexnet::Addresses { callsign: db0fhn.callsign(), ssids },
                cost: std::num::NonZeroU32::new(12).unwrap(),
                neighbor: db0fhn,
                port: vhf(),
                held_down: false,
            }],
            loopback: Vec::new(),
        },
        neighbors: vec![
            NeighborStatus {
                configured: true,
                quality: Some(192),
                ..neighbor_status(vhf(), id("VK2DOT-2"))
            },
            NeighborStatus { rose: Some(rose), ..neighbor_status(vhf(), id("F6BVP-11")) },
        ],
        neighbor_links: vec![neighbor_link(vhf(), id("N7LEM-3"), db0fhn)],
    }
}

#[tokio::test]
async fn the_networks_are_all_that_packetd_reports_of_its_routes_neighbors_and_links() {
    let (double, packetd) = Double::recording();
    let reported = every_network();
    packetd.routes_as(reported.routes.clone());
    packetd.neighbors_as(reported.neighbors.clone());
    packetd.neighbor_links_as(reported.neighbor_links.clone());
    let protocol = Protocol::attach(&serve_at(double).await, broadcast::channel(4).0);
    soon(protocol.until_attached()).await;
    assert_eq!(protocol.networks().await, Ok(reported));
}

#[test]
fn netroms_tables_are_its_destinations_and_the_neighbors_with_a_quality() {
    use crate::netrom::routing::{Neighbor, Quality, Tables};
    let networks = every_network();
    let vk2dot = Neighbor {
        station: id("VK2DOT-2"),
        port: vhf(),
        quality: Quality::new(192).unwrap(),
        locked: true,
    };
    assert_eq!(
        networks.netrom(),
        Tables { destinations: networks.routes.destinations.clone(), neighbors: vec![vk2dot] }
    );
}

#[tokio::test]
async fn a_double_with_netroms_tables_gives_them_as_routes_and_as_networks() {
    let tables = every_network().netrom();
    let protocol = crate::packetd::testing::Double::routing(tables.clone()).protocol();
    assert_eq!(protocol.networks().await.unwrap().netrom(), tables);
    assert_eq!(protocol.routes().await, Ok(tables));
}

fn two_meters() -> BTreeMap<port::Num, Port> {
    let num = port::Num::new(1).unwrap();
    BTreeMap::from([(num, Port { num, name: "2m".parse::<port::Name>().unwrap() })])
}

#[tokio::test]
async fn a_double_answers_from_a_circuit_pair_and_records_what_it_sends() {
    let (calls, mut dialled) = mpsc::channel(1);
    let (ui, mut sent) = mpsc::unbounded_channel();
    let protocol = crate::packetd::testing::Double {
        ports: vec![(1, "2m")],
        ui: Some(ui),
        ..crate::packetd::testing::Double::answering(calls)
    }
    .protocol();
    assert_eq!(protocol.ports(), two_meters());
    let endpoint =
        Endpoint { called: transport::Called::Netrom { dst: id("W1AW") }, src: id("N7LEM") };
    let mut placed = protocol.connect(endpoint.clone()).await.unwrap();
    let (asked, far) = dialled.recv().await.unwrap();
    assert_eq!(asked, endpoint);
    far.sender().send(Bytes::from_static(b"hi")).await.unwrap();
    assert_eq!(placed.circuit.recv().await, Received::Data(Bytes::from_static(b"hi")));
    let port = "2m".parse::<port::Name>().unwrap();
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
    async fn route(&self, _: Box<dyn Ringing>) {}
}

struct Asked(mpsc::UnboundedSender<Box<dyn Ringing>>);

#[async_trait::async_trait]
impl session::Router for Asked {
    async fn route(&self, call: Box<dyn Ringing>) {
        let _ = self.0.send(call);
    }
}

struct Answering {
    _dir: tempfile::TempDir,
    packetd: Recorder,
    calls: mpsc::UnboundedReceiver<Box<dyn Ringing>>,
    protocol: Protocol,
}

impl Answering {
    async fn new() -> Self {
        let (double, packetd) = Double::recording();
        packetd.neighbors_as(Vec::new());
        packetd.routes_as(Routes::default());
        let (_dir, protocol) = brought_up(double).await;
        let (asked, calls) = mpsc::unbounded_channel();
        protocol.listen(Arc::new(Asked(asked)));
        stepped(&packetd, "start_ports", 1).await;
        Self { _dir, packetd, calls, protocol }
    }

    async fn ringing(&mut self) -> Box<dyn Ringing> {
        soon(self.calls.recv()).await.expect("the router is asked")
    }
}

async fn soon<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, what).await.expect("in time")
}

async fn until(holds: impl Fn() -> bool) {
    soon(async {
        while !holds() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

fn w1aw_5(info: &session::Info) {
    let session::Info { remote, local, user, protocol, link } = info;
    assert_eq!(
        (remote, local, user, protocol, link),
        (
            &Called::Station(id("W1AW-5")),
            &Called::Station(id("KZ2X-7")),
            &None,
            &Over::Ax25,
            &session::Link { port: vhf(), local: id("KZ2X-7"), remote: id("W1AW-5") }
        )
    );
    assert_eq!(info.port(), Some(&vhf()));
    assert_eq!(info.nodes(), None);
}

#[tokio::test]
async fn the_router_is_asked_about_a_call_before_it_is_answered() {
    let mut station = Answering::new().await;
    station.packetd.circuits_as(Some(ax25_established()));
    station.packetd.rings(0, ax25_caller());
    let call = station.ringing().await;
    w1aw_5(call.info());
    assert_eq!(station.packetd.answers(), []);
    let mut circuit = soon(call.answer()).await.unwrap().circuit;
    station.packetd.send_on(0, Bytes::from_static(b"in"));
    assert_eq!(soon(circuit.recv()).await, Received::Data(Bytes::from_static(b"in")));
    assert_eq!(station.packetd.answers().len(), 1);
}

#[tokio::test]
async fn a_call_the_router_leaves_is_rejected_and_not_answered() {
    let mut station = Answering::new().await;
    station.packetd.rings(0, ax25_caller());
    drop(station.ringing().await);
    until(|| station.packetd.rejects().len() == 1).await;
    assert_eq!(station.packetd.answers(), []);
}

async fn handed_over(call: Box<dyn Ringing>) -> (Handle, Rung<crate::packet::calls::Ax25>) {
    let connection = soon(call.hand()).await.unwrap();
    let (client, handed) = soon(Handle::handed(connection)).await.unwrap();
    let Handed::Ax25(rung) = handed else { panic!("{handed:?} is not an AX.25 call") };
    (client, rung)
}

#[tokio::test]
async fn a_call_is_handed_over_and_answered_by_whoever_has_its_connection() {
    let mut station = Answering::new().await;
    station.packetd.circuits_as(Some(ax25_established()));
    station.packetd.rings(0, ax25_caller());
    let (_client, mut rung) = handed_over(station.ringing().await).await;
    assert_eq!(rung.caller(), &ax25_caller());
    assert_eq!((station.packetd.answers(), station.packetd.rejects()), (vec![], vec![]));
    soon(rung.answer(crate::packet::wire::Settings::default())).await.unwrap();
}

#[tokio::test]
async fn calls_are_handed_over_after_packetd_restarts() {
    let mut station = Answering::new().await;
    station.packetd.end_registration();
    stepped(&station.packetd, "start_ports", 2).await;
    station.packetd.rings(0, ax25_caller());
    let (_client, rung) = handed_over(station.ringing().await).await;
    assert_eq!(rung.caller(), &ax25_caller());
}

#[tokio::test]
async fn a_refused_hand_over_says_why_and_rejects_the_call() {
    let mut station = Answering::new().await;
    station.packetd.refuse_hands(Some(packet_api::v1::ErrorReason::NoRoom));
    station.packetd.rings(0, ax25_caller());
    let refused = soon(station.ringing().await.hand()).await.unwrap_err();
    assert_eq!(refused.reason(), Some(packet_api::v1::ErrorReason::NoRoom));
    until(|| station.packetd.rejects().len() == 1).await;
    assert_eq!(station.packetd.answers(), []);
    assert_eq!(station.protocol.ports().len(), 2);
}

#[tokio::test]
async fn a_station_that_stops_listening_keeps_its_registration_and_its_circuits() {
    let mut station = Answering::new().await;
    station.packetd.circuits_as(Some(ax25_established()));
    station.packetd.rings(0, ax25_caller());
    let mut circuit = soon(station.ringing().await.answer()).await.unwrap().circuit;
    assert_eq!(station.packetd.listening(), 2);
    station.protocol.stop_listening();
    until(|| station.packetd.listening() == 0).await;
    station.packetd.send_on(0, Bytes::from_static(b"in"));
    assert_eq!(soon(circuit.recv()).await, Received::Data(Bytes::from_static(b"in")));
    circuit.sender().send(Bytes::from_static(b"out")).await.unwrap();
    until(|| station.packetd.written(0).len() == 1).await;
    assert_eq!(station.protocol.ports().len(), 2);
    assert_eq!(station.packetd.steps(), BROUGHT_UP);
}

#[tokio::test]
async fn a_packetd_that_restarts_after_the_station_stops_listening_has_no_listener_opened() {
    let station = Answering::new().await;
    station.protocol.stop_listening();
    until(|| station.packetd.listening() == 0).await;
    station.packetd.end_registration();
    let steps = stepped(&station.packetd, "start_ports", 2).await;
    let again = ["configure", "serve_clients", "register", "start_ports"];
    assert_eq!(steps, [&BROUGHT_UP[..], &again].concat());
}

const LONG_ENOUGH_TO_TRY_AGAIN: Duration = Duration::from_millis(500);

#[tokio::test]
async fn a_packetd_is_quiesced_and_is_not_brought_up_again_when_its_registration_ends() {
    let station = Answering::new().await;
    station.packetd.leaves_links(1);
    station.protocol.stop_bringing_up();
    assert_eq!(soon(station.protocol.quiesce(WAIT)).await, Ok(1));
    station.packetd.end_registration();
    soon(async {
        while station.protocol.status().await.is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    tokio::time::sleep(LONG_ENOUGH_TO_TRY_AGAIN).await;
    assert_eq!(station.packetd.steps(), [&BROUGHT_UP[..], &["quiesce"]].concat());
}

#[tokio::test]
async fn a_station_that_stops_bringing_packetd_up_leaves_one_that_starts_later_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (listener, sockets) = sockets_at(dir.path()).await;
    let protocol = bringing_up(sockets.clone());
    protocol.stop_bringing_up();
    let (double, packetd) = quiet();
    serve_all(double, listener.into_std().unwrap(), sockets).await;
    tokio::time::sleep(LONG_ENOUGH_TO_TRY_AGAIN).await;
    assert_eq!(packetd.steps(), Vec::<&str>::new());
}

#[tokio::test]
async fn quiescing_a_packetd_that_does_not_answer_ends_within_the_time_given() {
    let dir = tempfile::tempdir().unwrap();
    let (_listener, sockets) = sockets_at(dir.path()).await;
    let _silent = std::os::unix::net::UnixListener::bind(dir.path().join("control.sock")).unwrap();
    let protocol = bringing_up(sockets);
    let quiesced = soon(protocol.quiesce(Duration::from_millis(200))).await;
    assert_eq!(
        quiesced,
        Err(ProtocolError::Failed("packetd did not answer within 0.2 s".to_owned()))
    );
}

#[tokio::test]
async fn a_station_with_no_packetd_has_none_to_quiesce() {
    let protocol = Protocol::none();
    protocol.stop_listening();
    protocol.stop_bringing_up();
    assert_eq!(protocol.quiesce(WAIT).await, Err(ProtocolError::NotConfigured));
}

async fn took(
    call: crate::packet::calls::HandedCall,
    packetd: &Recorder,
    double: Double,
) -> handed::Call {
    packetd.identity_as(node_identity());
    packetd.circuits_as(Some(ax25_established()));
    packetd.netrom_circuits_as(Some(netrom_established()));
    packetd.rose_circuits_as(Some(rose_established()));
    let monitor = broadcast::channel(4).0;
    soon(handed::Call::answer(connection(double, Some(call)), monitor)).await.unwrap()
}

#[tokio::test]
async fn a_handed_call_is_answered_and_says_who_calls_over_what() {
    let (double, packetd) = Double::recording();
    let taken = took(handed_ax25(ax25_caller()), &packetd, double.clone()).await;
    w1aw_5(&taken.info);
    let info = took(handed_netrom(netrom_caller()), &packetd, double.clone()).await.info;
    assert_eq!(info.port(), None);
    assert_eq!(info.nodes(), Some([id("KZ2X-3"), id("N0CALL")]));
    assert_eq!(
        (info.remote, info.local, info.user, info.protocol, info.link),
        (
            Called::Station(id("N0CALL")),
            Called::Station(id("KZ2X-3")),
            Some(id("G4KLX")),
            Over::Netrom,
            session::Link { port: vhf(), local: id("KZ2X"), remote: id("N0CALL") }
        )
    );
    let info = took(handed_rose(rose_caller()), &packetd, double).await.info;
    let number = |digits: &str| Called::X121(digits.parse::<Address>().unwrap());
    assert_eq!(info.port(), None);
    assert_eq!(info.nodes(), None);
    assert_eq!(
        (info.remote, info.local, info.user, info.protocol, info.link),
        (
            number("2403110200"),
            Called::Station(id("IP")),
            Some(id("IP")),
            Over::Rose,
            session::Link { port: vhf(), local: id("KZ2X"), remote: id("W1AW") }
        )
    );
    assert_eq!(packetd.answers().len(), 3);
}

#[tokio::test]
async fn a_rose_call_that_names_no_station_says_the_number_it_called() {
    let (double, packetd) = Double::recording();
    let address = "2403110100".parse::<Address>().unwrap();
    let caller =
        rose::wire::Caller { local: rose::wire::Party { address, ax25: None }, ..rose_caller() };
    let info = took(handed_rose(caller), &packetd, double).await.info;
    assert_eq!(info.local, Called::X121(address));
}

#[tokio::test]
async fn a_handed_call_has_the_link_its_circuit_connected_over_and_each_one_after_it() {
    let (double, packetd) = Double::recording();
    let through = |neighbor: &str, local: &str| ax25::wire::NeighborLinked {
        neighbor: id(neighbor),
        local: id(local),
        ..netrom_established().through
    };
    let over = |remote: &str, local: &str| session::Link {
        port: vhf(),
        local: id(local),
        remote: id(remote),
    };
    let caller = netrom::wire::Caller { through: through("W7AAA", "KZ2X"), ..netrom_caller() };
    let mut taken = took(handed_netrom(caller), &packetd, double).await;
    assert_eq!(*taken.link.borrow(), over("N0CALL", "KZ2X"));

    packetd.netrom_goes_through(0, through("W7BBB", "KZ2X-3"));
    soon(taken.link.changed()).await.unwrap();
    assert_eq!(*taken.link.borrow(), over("W7BBB", "KZ2X-3"));
    packetd.send_on(0, Bytes::from_static(b"in"));
    assert_eq!(soon(taken.circuit.recv()).await, Received::Data(Bytes::from_static(b"in")));
}

#[tokio::test]
async fn the_client_a_call_came_on_places_calls_and_lists_packetds_ports() {
    let (double, packetd) = Double::recording();
    let taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    assert_eq!(
        taken.protocol.ports().values().map(|port| port.name.clone()).collect::<Vec<_>>(),
        [vhf(), port::Name::local()]
    );
    let endpoint =
        Endpoint { called: transport::Called::Netrom { dst: id("N0CALL") }, src: id("W1AW-10") };
    let placed = soon(taken.protocol.connect(endpoint)).await.unwrap();
    assert_eq!(placed.protocol, Over::Netrom);
    assert_eq!(packetd.netrom_connects().len(), 1);
}

#[tokio::test]
async fn the_client_a_call_came_on_is_gone_once_its_registration_ends() {
    let (double, packetd) = Double::recording();
    let taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    packetd.end_registration();
    let gone = Err(ProtocolError::Failed("packetd is out of reach".to_owned()));
    soon(async {
        while taken.protocol.status().await.map(drop) != gone {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_handed_calls_circuit_is_over_once_packetd_says_it_has_closed() {
    let (double, packetd) = Double::recording();
    let mut taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    taken.circuit.send(Bytes::from_static(b"73")).await.unwrap();
    assert!(!taken.over.is_cancelled());
    taken.circuit.disconnect();
    soon(taken.over.cancelled()).await;
    assert_eq!((packetd.written(0), packetd.disconnects(0)), (vec!["73".into()], 1));
    assert_eq!(soon(taken.circuit.recv()).await, Received::Closed(Close::normal()));
}

#[tokio::test]
async fn a_flush_of_a_handed_calls_circuit_is_answered_and_fails_once_it_has_hung_up() {
    let (double, packetd) = Double::recording();
    let taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    let sender = taken.circuit.sender();
    sender.send(Bytes::from_static(b"73")).await.unwrap();
    let (written, flushed) = oneshot::channel();
    sender.flush(written).await.unwrap();
    assert_eq!(soon(flushed).await, Ok(()));

    taken.circuit.disconnect();
    let (written, _flushed) = oneshot::channel();
    assert_eq!(sender.flush(written).await, Err(crate::circuit::Error::Disconnected));
}

#[tokio::test]
async fn a_handed_calls_circuit_asks_packetd_for_a_reset_and_goes_on() {
    let (double, packetd) = Double::recording();
    let taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    let sender = taken.circuit.sender();
    sender.reset().await.unwrap();
    sender.send(Bytes::from_static(b"73")).await.unwrap();
    until(|| packetd.written(0).len() == 1).await;
    assert_eq!(packetd.resets_asked(0).len(), 1);
}

#[tokio::test]
async fn a_handed_call_says_how_much_of_what_was_sent_packetd_has_and_the_far_end_has_not() {
    let (double, packetd) = Double::recording();
    let taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    taken.circuit.send(Bytes::from_static(b"seventy-three")).await.unwrap();
    let outbound = taken.circuit.outbound().unwrap();
    let after = |bytes_sent, unsent, unacknowledged| {
        Some(Figures { bytes_sent, unsent, unacknowledged, ..Figures::default() })
    };

    packetd.figures_as(after(5, 0, 0).map(|figures| Figures { resets: 2, ..figures }));
    let some = soon(outbound.outgoing()).await.unwrap();
    assert_eq!(some, Outgoing { sent: 13, accepted: 5, unsent: 0, unacknowledged: 0, resets: 2 });
    assert!(!some.is_acknowledged());

    packetd.figures_as(after(13, 0, 1));
    assert!(!soon(outbound.outgoing()).await.unwrap().is_acknowledged());

    packetd.figures_as(after(13, 0, 0));
    assert!(soon(outbound.outgoing()).await.unwrap().is_acknowledged());

    packetd.figures_as(None);
    assert_eq!(soon(outbound.outgoing()).await, Err(crate::circuit::Error::Disconnected));
}

#[tokio::test]
async fn hanging_up_returns_once_packetd_has_what_was_sent_and_has_closed_the_circuit() {
    let (double, packetd) = Double::recording();
    let taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    for _ in 0..12 {
        packetd.send_on(0, Bytes::from_static(b"unread"));
    }
    taken.circuit.send(Bytes::from_static(b"73")).await.unwrap();
    let hung_up =
        soon(taken.circuit.hang_up(Instant::now(), IdleLimit::After(Duration::from_secs(300))))
            .await;
    assert_eq!(hung_up, Ok(()));
    assert_eq!((packetd.written(0), packetd.disconnects(0)), (vec!["73".into()], 1));
}

#[tokio::test]
async fn leaving_returns_once_packetd_has_the_disconnect_though_the_circuit_is_still_open() {
    let (double, packetd) = Double::recording();
    let taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    packetd.hold_closes();
    for _ in 0..12 {
        packetd.send_on(0, Bytes::from_static(b"unread"));
    }
    taken.circuit.send(Bytes::from_static(b"73")).await.unwrap();
    soon(taken.circuit.leave()).await;
    assert_eq!((packetd.written(0), packetd.disconnects(0)), (vec!["73".into()], 1));
    assert!(!taken.over.is_cancelled());
}

#[tokio::test]
async fn leaving_waits_for_packetd_to_take_what_was_sent() {
    let (double, packetd) = Double::recording();
    let taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    packetd.hold_writes();
    taken.circuit.send(Bytes::from_static(b"73")).await.unwrap();
    let mut leaving = std::pin::pin!(taken.circuit.leave());
    let waited = tokio::time::timeout(Duration::from_millis(50), &mut leaving).await;
    assert!(waited.is_err());
    packetd.take_writes();
    soon(leaving).await;
    assert_eq!((packetd.written(0), packetd.disconnects(0)), (vec!["73".into()], 1));
}

#[tokio::test]
async fn an_abort_ends_a_circuit_at_once_though_packetd_takes_nothing_more_that_was_sent() {
    let (double, packetd) = Double::recording();
    let mut taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    packetd.hold_writes();
    let sender = taken.circuit.sender();
    let sending = tokio::spawn({
        let sender = sender.clone();
        async move { while sender.send(Bytes::from_static(b"73")).await.is_ok() {} }
    });
    tokio::task::yield_now().await;
    sender.abort();
    soon(taken.over.cancelled()).await;
    soon(sending).await.unwrap();
    assert_eq!((packetd.aborts(0), packetd.disconnects(0)), (1, 0));
    assert_eq!(soon(taken.circuit.recv()).await, Received::Closed(Close::normal()));
}

#[tokio::test]
async fn an_abort_cuts_short_a_disconnect_that_waits_for_the_far_end() {
    let (double, packetd) = Double::recording();
    let taken = took(handed_ax25(ax25_caller()), &packetd, double).await;
    packetd.hold_writes();
    taken.circuit.send(Bytes::from_static(b"73")).await.unwrap();
    taken.circuit.disconnect();
    let waited = tokio::time::timeout(Duration::from_millis(100), taken.over.cancelled()).await;
    assert!(waited.is_err());
    taken.circuit.sender().abort();
    soon(taken.over.cancelled()).await;
    assert_eq!(packetd.aborts(0), 1);
}

async fn called_in_memory() -> (Recorder, Circuit, Protocol) {
    let (double, packetd) = Double::recording();
    packetd.identity_as(node_identity());
    packetd.netrom_circuits_as(Some(netrom_established()));
    let client = Handle::register(channel(double)).await.unwrap();
    let protocol = Protocol::over(client, broadcast::channel(4).0).await;
    let called = transport::Called::Netrom { dst: id("N0CALL") };
    let placed = protocol.connect(Endpoint { called, src: id("W1AW-10") }).await.unwrap();
    (packetd, placed.circuit, protocol)
}

const TIMED_OUT: Cause<netrom::wire::Ended> = Cause::Protocol(netrom::wire::Ended::TimedOut);

#[tokio::test(start_paused = true)]
async fn a_relay_ends_a_minute_after_the_called_station_goes_while_its_caller_takes_nothing() {
    let (packetd, circuit, _protocol) = called_in_memory().await;
    let (near, _far) = tokio::io::duplex(1);
    packetd.send_on(0, Bytes::from_static(b"73"));
    let relaying = tokio::spawn(crate::circuit::relay(circuit, near, std::future::pending()));
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(!relaying.is_finished());

    let gone = tokio::time::Instant::now();
    packetd.netrom_ends(0, TIMED_OUT);
    let relayed = tokio::time::timeout(Duration::from_secs(600), relaying).await;
    relayed.expect("the relay ends").unwrap();
    assert_eq!(gone.elapsed().as_secs(), 60);
}

#[tokio::test(start_paused = true)]
async fn what_came_before_a_circuit_closed_is_read_after_it_and_then_why_it_closed() {
    let (packetd, mut circuit, _protocol) = called_in_memory().await;
    let sent = ["one", "two", "three", "four"];
    for data in sent {
        packetd.send_on(0, data.into());
    }
    packetd.netrom_ends(0, TIMED_OUT);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let late = circuit.send(Bytes::from_static(b"late")).await;
    assert_eq!(late, Err(crate::circuit::Error::Disconnected));
    for data in sent {
        assert_eq!(circuit.recv().await, Received::Data(data.into()));
    }
    let timed_out = Close { reason: Reason::Timeout, detail: String::new() };
    assert_eq!(circuit.recv().await, Received::Closed(timed_out.clone()));
    assert_eq!(circuit.recv().await, Received::Closed(timed_out));
}

#[tokio::test(start_paused = true)]
async fn what_came_before_this_side_hung_up_is_read_and_then_that_the_circuit_closed() {
    let (packetd, mut circuit, _protocol) = called_in_memory().await;
    packetd.send_on(0, Bytes::from_static(b"one"));
    tokio::time::sleep(Duration::from_secs(1)).await;
    circuit.disconnect();
    assert_eq!(circuit.recv().await, Received::Data(Bytes::from_static(b"one")));
    assert_eq!(circuit.recv().await, Received::Closed(Close::normal()));
}

const TWELVE: [&str; 12] =
    ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "11", "12"];

async fn called_with_twelve_packets_unread() -> (Recorder, Circuit, Protocol) {
    let (packetd, circuit, protocol) = called_in_memory().await;
    packetd.figures_as(Some(Figures::default()));
    for data in TWELVE {
        packetd.send_on(0, data.into());
    }
    (packetd, circuit, protocol)
}

async fn seconds_until_given_up(sender: &crate::circuit::Sender) -> u64 {
    let began = tokio::time::Instant::now();
    let nothing = sender.unless_given_up(std::future::pending::<()>());
    let given_up = tokio::time::timeout(Duration::from_secs(600), nothing).await;
    assert_eq!(given_up, Ok(None));
    began.elapsed().as_secs()
}

async fn reads_all_twelve_and_the_timeout(circuit: &mut Circuit, between: Duration) {
    for data in TWELVE {
        tokio::time::sleep(between).await;
        assert_eq!(circuit.recv().await, Received::Data(data.into()));
    }
    let timed_out = Close { reason: Reason::Timeout, detail: String::new() };
    assert_eq!(circuit.recv().await, Received::Closed(timed_out));
}

#[tokio::test(start_paused = true)]
async fn a_circuit_that_ends_is_ended_within_half_a_minute_for_a_program_that_reads_nothing() {
    let (packetd, mut circuit, _protocol) = called_with_twelve_packets_unread().await;
    tokio::time::sleep(Duration::from_secs(610)).await;
    assert_eq!(circuit.send(Bytes::from_static(b"up")).await, Ok(()));

    packetd.netrom_ends(0, TIMED_OUT);
    assert_eq!(seconds_until_given_up(&circuit.sender()).await, 20 + 60);
    let late = circuit.send(Bytes::from_static(b"late")).await;
    assert_eq!(late, Err(crate::circuit::Error::Disconnected));
    reads_all_twelve_and_the_timeout(&mut circuit, Duration::ZERO).await;
}

#[tokio::test(start_paused = true)]
async fn a_circuit_that_packetd_no_longer_has_is_ended_for_a_program_that_reads_nothing() {
    let (packetd, mut circuit, _protocol) = called_with_twelve_packets_unread().await;
    tokio::time::sleep(Duration::from_secs(610)).await;
    packetd.netrom_ends(0, TIMED_OUT);
    packetd.forgets(0);
    assert_eq!(seconds_until_given_up(&circuit.sender()).await, 20 + 60);
    reads_all_twelve_and_the_timeout(&mut circuit, Duration::ZERO).await;
}

#[tokio::test(start_paused = true)]
async fn a_program_that_reads_a_packet_a_minute_is_given_all_that_came_before_the_close() {
    let (packetd, mut circuit, _protocol) = called_with_twelve_packets_unread().await;
    packetd.netrom_ends(0, TIMED_OUT);
    reads_all_twelve_and_the_timeout(&mut circuit, Duration::from_secs(60)).await;
}

#[tokio::test]
async fn a_client_that_has_just_attached_waits_until_packetds_ports_are_known() {
    let address = serve_at(Double::default()).await;
    let protocol = Protocol::attach(&address, broadcast::channel(4).0);
    soon(protocol.until_attached()).await;
    let names: Vec<_> = protocol.ports().into_values().map(|port| port.name).collect();
    assert_eq!(names, [vhf(), port::Name::local()]);
}

#[tokio::test]
async fn a_station_with_no_packetd_is_not_waited_for() {
    let none = Protocol::none();
    let waited = tokio::time::timeout(Duration::from_millis(50), none.until_attached());
    assert_eq!(waited.await, Ok(()));
}

#[tokio::test]
async fn every_handed_call_is_answered_as_a_stream() {
    use answer_request::Protocol::{Ax25, Netrom, Rose};
    for call in
        [handed_ax25(ax25_caller()), handed_netrom(netrom_caller()), handed_rose(rose_caller())]
    {
        let (double, packetd) = Double::recording();
        let _taken = took(call, &packetd, double).await;
        let [answer] = &packetd.answers()[..] else { panic!("one answer") };
        match answer.protocol.clone().unwrap() {
            Ax25(answer) => assert_eq!(answer.options, [ax25::wire::Setting::Stream(true).into()]),
            Netrom(answer) => {
                assert_eq!(answer.options, [netrom::wire::Setting::Stream(true).into()]);
            }
            Rose(answer) => assert_eq!(answer.options, [rose::wire::Setting::Stream(true).into()]),
        }
    }
}

async fn every_network_in_memory() -> (Recorder, Protocol) {
    let (double, packetd) = Double::recording();
    let netrom = node_identity().netrom;
    let identity = rose_node("2043651001", rose::wire::FarEnds::new());
    packetd.identity_as(StationIdentity { netrom, ..identity });
    packetd.circuits_as(Some(ax25_established()));
    packetd.netrom_circuits_as(Some(netrom_established()));
    packetd.rose_circuits_as(Some(rose_established()));
    let client = Handle::register(channel(double)).await.unwrap();
    (packetd, Protocol::over(client, broadcast::channel(4).0).await)
}

async fn calls_in_memory(called: transport::Called) -> (Recorder, Circuit, Protocol) {
    let (packetd, protocol) = every_network_in_memory().await;
    let placed = protocol.connect(Endpoint { called, src: id("W1AW-10") }).await.unwrap();
    (packetd, placed.circuit, protocol)
}

fn over_ax25() -> transport::Called {
    transport::Called::Ax25 { port: None, dst: id("N0CALL"), via: vec![] }
}

#[tokio::test]
async fn every_call_placed_is_placed_as_a_stream() {
    let (packetd, ..) = calls_in_memory(over_ax25()).await;
    let options = packetd.connects().remove(0).dial.unwrap().options;
    assert_eq!(options, [ax25::wire::Setting::Stream(true).into()]);

    let (packetd, ..) = calls_in_memory(transport::Called::Netrom { dst: id("N0CALL") }).await;
    let options = packetd.netrom_connects().remove(0).dial.unwrap().options;
    assert_eq!(options, [netrom::wire::Setting::Stream(true).into()]);

    let dst = "3100555123".parse::<Address>().unwrap();
    let called = transport::Called::Rose { dst, called: Some(id("N0CALL")) };
    let (packetd, ..) = calls_in_memory(called).await;
    let options = packetd.rose_connects().remove(0).dial.unwrap().options;
    assert_eq!(options, [rose::wire::Setting::Stream(true).into()]);
}

#[tokio::test]
async fn a_call_placed_with_a_paclen_is_a_stream_with_that_paclen() {
    let (packetd, protocol) = every_network_in_memory().await;
    let paclen = NonZeroU16::new(64);
    let to = |called| Endpoint { called, src: id("W1AW-10") };

    protocol.connect_with_paclen(to(over_ax25()), paclen).await.unwrap();
    let options = packetd.connects().remove(0).dial.unwrap().options;
    let sixty_four = ax25::wire::Setting::Paclen(Bounded::new(64).unwrap());
    assert_eq!(options, [ax25::wire::Setting::Stream(true).into(), sixty_four.into()]);

    let node = transport::Called::Netrom { dst: id("N0CALL") };
    protocol.connect_with_paclen(to(node), paclen).await.unwrap();
    let options = packetd.netrom_connects().remove(0).dial.unwrap().options;
    let sixty_four = netrom::wire::Setting::Paclen(Bounded::new(64).unwrap());
    assert_eq!(options, [netrom::wire::Setting::Stream(true).into(), sixty_four.into()]);

    let dst = "3100555123".parse::<Address>().unwrap();
    let number = transport::Called::Rose { dst, called: Some(id("N0CALL")) };
    protocol.connect_with_paclen(to(number), paclen).await.unwrap();
    let options = packetd.rose_connects().remove(0).dial.unwrap().options;
    let sixty_four = rose::wire::Setting::Paclen(Bounded::new(64).unwrap());
    assert_eq!(options, [rose::wire::Setting::Stream(true).into(), sixty_four.into()]);
}

#[tokio::test]
async fn a_paclen_longer_than_a_rose_packet_places_no_rose_call() {
    let (packetd, protocol) = every_network_in_memory().await;
    let dst = "3100555123".parse::<Address>().unwrap();
    let called = transport::Called::Rose { dst, called: None };
    let endpoint = Endpoint { called, src: id("W1AW-10") };
    let refused = protocol.connect_with_paclen(endpoint, NonZeroU16::new(32_640)).await;
    let why = "paclen: 32640 is not 1 to 32639".to_owned();
    assert_eq!(refused.err(), Some(ProtocolError::Failed(why)));
    assert_eq!(packetd.rose_connects(), []);
}

#[tokio::test(start_paused = true)]
async fn a_prompt_written_in_three_pieces_is_flushed_once_where_the_program_turns_to_read() {
    let (packetd, mut circuit, _protocol) = calls_in_memory(over_ax25()).await;
    let prompt = ["KZ2X de ", "W1AW", "> "];
    for piece in prompt {
        circuit.send(piece.into()).await.unwrap();
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        (packetd.written(0), packetd.flushes(0)),
        (prompt.map(Bytes::from).to_vec(), vec![])
    );
    for _ in 0..2 {
        let read = tokio::time::timeout(Duration::from_secs(1), circuit.recv()).await;
        assert!(read.is_err(), "{read:?}");
    }
    assert_eq!(packetd.flushes(0), [3]);
}

#[tokio::test(start_paused = true)]
async fn a_write_longer_than_a_packet_is_given_to_packetd_whole() {
    let (packetd, circuit, _protocol) = calls_in_memory(over_ax25()).await;
    let listing = Bytes::from(vec![b'x'; 1000]);
    circuit.send(listing.clone()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(packetd.written(0), [listing]);
}

#[tokio::test]
async fn a_connection_that_carries_no_call_is_not_answered() {
    let (double, packetd) = Double::recording();
    let refused = handed::Call::answer(connection(double, None), broadcast::channel(4).0).await;
    assert_eq!(
        refused.err().map(|why| why.to_string()),
        Some("packetd's answer does not parse: handed: is absent".to_owned())
    );
    assert_eq!(packetd.answers(), []);
}

fn rose_node(address: &str, far_ends: rose::wire::FarEnds) -> StationIdentity {
    let address = address.parse::<Address>().unwrap();
    let node = rose::wire::Node { ax25: id("N7LEM"), address, coverage: Vec::new(), far_ends };
    StationIdentity { rose: Some(node), ..Default::default() }
}

fn rose_names_bound(packetd: &Recorder) -> Vec<rose::wire::Name> {
    let names = packetd.binds().into_iter().filter_map(|bind| match bind.protocol {
        Some(bind_request::Protocol::Rose(bind)) => bind.name,
        _ => None,
    });
    names.map(|name| rose::wire::Name::try_from(name).unwrap()).collect()
}

fn n7lem_at(address: &str) -> rose::wire::Name {
    let address = address.parse::<Address>().unwrap();
    rose::wire::Name::new(rose::wire::Station { address, ax25: id("N7LEM") })
}

#[tokio::test]
async fn a_change_of_far_end_options_alone_binds_no_rose_endpoint_again() {
    let (double, packetd) = Double::recording();
    let (called, mut calls) = mpsc::unbounded_channel();
    packetd.identity_as(rose_node("3100555123", rose::wire::FarEnds::new()));
    let address = serve_at(Double { called: Some(called), ..double }).await;
    let handle = Handle::register(dial(&address)).await.unwrap();
    let every = Duration::from_millis(10);
    let at = listening::At { handle, router: Arc::new(NobodyHome), descriptors: None };
    let (opening, _opened) = listening::opening();
    let following = tokio::spawn(listening::follow_rose(at, listeners(), every, opening));
    let bound = async |names: usize| {
        while rose_names_bound(&packetd).len() < names {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(WAIT, bound(1)).await.expect("the node's address is bound");

    let prefix = "2080000000".parse::<Address>().unwrap().prefix(4);
    let options = [rose::wire::Workaround::MessagePerPacket].into();
    packetd.identity_as(rose_node("3100555123", [(prefix, options)].into()));
    while calls.try_recv().is_ok() {}
    for _ in 0..4 {
        let read = tokio::time::timeout(WAIT, calls.recv()).await.expect("the identity is read");
        assert_eq!(read, Some("configuration"));
    }
    assert_eq!(rose_names_bound(&packetd), [n7lem_at("3100555123")]);

    packetd.identity_as(rose_node("3100555124", rose::wire::FarEnds::new()));
    tokio::time::timeout(WAIT, bound(2)).await.expect("the node's new address is bound");
    assert_eq!(rose_names_bound(&packetd), [n7lem_at("3100555123"), n7lem_at("3100555124")]);
    following.abort();
}
