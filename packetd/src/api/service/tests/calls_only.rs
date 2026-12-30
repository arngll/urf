// SPDX-License-Identifier: ISC

use urf::netrom::codec::nodes::NodesEntry;
use urf_protocol::ax25::Seq;
use urf_protocol::ax25::SupervisoryKind;

use super::*;

const NODE: &str = "NJ7P";
const NEIGHBOR: &str = "W1AW";
const USER: &str = "W1ABC";

const NODE_ON_AIR: [u8; 7] = [0x9c, 0x94, 0x6e, 0xa0, 0x40, 0x40, 0x60];
const HEARS_NONE: &str = "endpoint: an endpoint that only places calls hears none";

const USER_ON_AIR: [u8; 7] = [0xae, 0x62, 0x82, 0x84, 0x86, 0x40, 0x60];

fn node() -> station_wire::Identity {
    let node = netrom::wire::Node {
        id: id(NODE),
        alias: Alias::new("OZARK"),
        addresses: Default::default(),
    };
    station_wire::Identity { netrom: Some(node), rose: None, ..identity() }
}

fn nodes_naming(neighbor: &str, destination: &str) -> Frame {
    let entry = NodesEntry {
        destination: id(destination),
        alias: Alias::BLANK,
        best_neighbor: id(destination),
        quality: Quality::new(200),
    };
    let nodes = Nodes { alias: Alias::BLANK, entries: vec![entry] }.encode();
    Frame::ui(id("NODES"), id(neighbor), &[], Pid::NetRom, &nodes)
}

fn to(destination: &str, user: &str) -> netrom::wire::Dial {
    netrom::wire::Dial { user: id(user), ..to_node(netrom::wire::Called::Node(id(destination))) }
}

fn seq(n: u8) -> Seq {
    Seq::new(n, Modulus::Mod8).unwrap()
}

pub(super) fn netrom_frame(from: &str, info: impl Into<Bytes>) -> Frame {
    let info = info.into();
    Frame::command_i(id(NODE), id(from), seq(0), seq(0), Poll::NoPoll, Pid::NetRom, info)
}

impl Station {
    pub(super) async fn runs_a_node_that_knows(&self, client: &Client, destination: &str) {
        self.configure(client, node(), None).await.unwrap();
        self.learns(NEIGHBOR, destination).await;
        self.is_linked_to(NEIGHBOR).await;
    }

    pub(super) async fn learns(&self, neighbor: &str, destination: &str) {
        self.hears(&nodes_naming(neighbor, destination));
        self.until("the broadcast is heard", async || self.knows(destination).await.then_some(()))
            .await;
    }

    async fn knows(&self, destination: &str) -> bool {
        let known = self.stack.router().expect("NET/ROM runs").routes().await.unwrap();
        known.destinations.iter().any(|known| known.station == id(destination))
    }

    async fn sends_frame(&self, wanted: impl Fn(&Frame) -> bool) -> Frame {
        self.until("the frame is sent", async || {
            let mut sent = self.vhf.try_iter().map(|bytes| Frame::parse(&bytes).unwrap());
            sent.find(|frame| wanted(frame))
        })
        .await
    }

    pub(super) async fn is_linked_to(&self, neighbor: &str) {
        self.hears(&sabm(neighbor, NODE));
        let accepts = |frame: &Frame| {
            let ControlField::U { kind, .. } = frame.control() else { return false };
            *frame.dst_id() == id(neighbor) && kind == UnnumberedKind::Ua
        };
        self.sends_frame(accepts).await;
    }

    pub(super) async fn sends_netrom(&self, neighbor: &str) -> Bytes {
        let carries = |frame: &Frame| {
            *frame.dst_id() == id(neighbor)
                && matches!(frame.control(), ControlField::I { .. })
                && frame.pid() == Some(Pid::NetRom)
        };
        self.sends_frame(carries).await.info().clone()
    }
}

#[tokio::test]
async fn two_clients_place_calls_for_one_user_from_endpoints_with_no_address() {
    let station = station_with(true, false);
    let (one, other) = (station.registered().await, station.registered().await);
    station.runs_a_node_that_knows(&one, "KZ2X-7").await;
    let first = station.bind_calls_only(&one).await.unwrap();
    let second = station.bind_calls_only(&other).await.unwrap();

    let call = to("KZ2X-7", USER);
    let _first = station.connect_netrom(&one, first.endpoint, call.clone()).await.unwrap();
    let mut requests = vec![station.sends_netrom(NEIGHBOR).await];
    let acknowledges =
        Frame::response_s(id(NODE), id(NEIGHBOR), SupervisoryKind::Rr, seq(1), Final::NotFinal);
    station.hears(&acknowledges);
    let _second = station.connect_netrom(&other, second.endpoint, call).await.unwrap();
    requests.push(station.sends_netrom(NEIGHBOR).await);

    for request in requests {
        assert_eq!(request[0..7], NODE_ON_AIR, "the origin node");
        assert_eq!(request[7..14], [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x6f], "the node called");
        assert_eq!(request[19], 0x01, "a connect request");
        assert_eq!(request[20], 3, "the window");
        assert_eq!(request[21..28], USER_ON_AIR, "the origin user");
        assert_eq!(request[28..35], NODE_ON_AIR, "the user's node");
    }
}

#[tokio::test]
async fn an_endpoint_with_no_address_hears_no_calls_and_is_closed_as_any_other() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, node(), None).await.unwrap();
    let bound = station.bind_calls_only(&client).await.unwrap();
    let refused = station.listen_netrom(&client, &bound.endpoint).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::Malformed);
    assert_eq!(refused.message(), HEARS_NONE);
    let endpoint = || v1::close_request::Endpoint::Netrom(bound.endpoint.clone().into());
    assert_eq!(station.close(&client, endpoint()).await.unwrap(), Found::Live);
    assert_eq!(station.close(&client, endpoint()).await.unwrap(), Found::Ended);
}

#[tokio::test]
async fn an_endpoint_with_no_address_is_no_loopback_route() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, node(), None).await.unwrap();
    station.bind_calls_only(&client).await.unwrap();
    let reply = station.service.route_stat(from(&client, v1::RouteStatRequest {})).await.unwrap();
    let routes = station_wire::Routes::try_from(reply.into_inner()).unwrap();
    assert_eq!(routes.loopback, []);
}

pub(super) fn from_address(call: &str) -> Bind<Ax25> {
    Bind { name: ax25::wire::Name::calls_only(id(call), vec![]), ..ax25(call) }
}

impl Station {
    async fn sends_sabm(&self) -> (station::Id, station::Id) {
        let is_sabm = |frame: &Frame| {
            matches!(frame.control(), ControlField::U { kind: UnnumberedKind::Sabm, .. })
        };
        let sabm = self.sends_frame(is_sabm).await;
        (*sabm.src_id(), *sabm.dst_id())
    }
}

#[tokio::test]
async fn clients_place_calls_from_an_ax25_address_that_another_client_answers_at() {
    let station = station();
    let holder = station.registered().await;
    let (one, other) = (station.registered().await, station.registered().await);
    let held = station.bind_ax25(&holder, ax25("KZ2X")).await.unwrap().endpoint;
    let mut rings = station.listen(&holder, &held).await.unwrap();
    let first = station.bind_ax25(&one, from_address("KZ2X")).await.unwrap().endpoint;
    let second = station.bind_ax25(&other, from_address("KZ2X")).await.unwrap().endpoint;

    let _first = station.connect_ax25(&one, &first, to_w1aw()).await.unwrap();
    assert_eq!(station.sends_sabm().await, (id("KZ2X"), id("W1AW")));
    let to_k1abc = ax25::wire::Dial { destination: id("K1ABC"), ..to_w1aw() };
    let _second = station.connect_ax25(&other, &second, to_k1abc).await.unwrap();
    assert_eq!(station.sends_sabm().await, (id("KZ2X"), id("K1ABC")));

    station.hears(&sabm("N7LEM", "KZ2X"));
    let ring: Ring<Ax25> = rung(&mut rings).await;
    assert_eq!(ring.caller.remote, id("N7LEM"));
}

#[tokio::test]
async fn an_address_that_calls_are_only_placed_from_is_free_for_another_client_to_bind() {
    let station = station();
    let (one, other) = (station.registered().await, station.registered().await);
    station.bind_ax25(&one, from_address("KZ2X")).await.unwrap();
    let bound = station.bind_ax25(&other, ax25("KZ2X")).await.unwrap();
    let _rings = station.listen(&other, &bound.endpoint).await.unwrap();
}

#[tokio::test]
async fn two_clients_cannot_call_one_station_from_one_address_on_a_port() {
    let station = station();
    let (one, other) = (station.registered().await, station.registered().await);
    let first = station.bind_ax25(&one, from_address("KZ2X")).await.unwrap().endpoint;
    let second = station.bind_ax25(&other, from_address("KZ2X")).await.unwrap().endpoint;
    let _first = station.connect_ax25(&one, &first, to_w1aw()).await.unwrap();
    let again = ax25::wire::Dial { options: Settings::default(), ..to_w1aw() };
    let mut events = station.connect_ax25(&other, &second, again).await.unwrap();
    let _: calls::Dialed<Ax25> = dialing(&mut events).await;
    let linked = Outcome::<Ax25>::Failed(Cause::Local(Local::AlreadyLinked));
    assert_eq!(outcome(&mut events).await, linked);
}

#[tokio::test]
async fn an_ax25_endpoint_that_only_places_calls_hears_none_and_is_no_loopback_route() {
    let station = station();
    let client = station.registered().await;
    let endpoint = station.bind_ax25(&client, from_address("KZ2X")).await.unwrap().endpoint;
    let refused = station.listen(&client, &endpoint).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::Malformed);
    assert_eq!(refused.message(), HEARS_NONE);
    let reply = station.service.route_stat(from(&client, v1::RouteStatRequest {})).await.unwrap();
    let routes = station_wire::Routes::try_from(reply.into_inner()).unwrap();
    assert_eq!(routes.loopback, []);
    assert_eq!(station.close_ax25(&client, &endpoint).await.unwrap(), Found::Live);
    assert_eq!(station.close_ax25(&client, &endpoint).await.unwrap(), Found::Ended);
}

#[tokio::test]
async fn a_call_from_an_endpoint_that_only_places_calls_names_no_pid_ssid_or_source() {
    let station = station();
    let client = station.registered().await;
    let name = on(&["vhf"], from_address("KZ2X"));
    let endpoint = station.bind_ax25(&client, name).await.unwrap().endpoint;
    let ip = ax25::wire::Setting::Pid(ax25::wire::ClientPid::try_from(0xCC).unwrap());
    let behalf = ax25::wire::Behalf { source: id("N7LEM"), behind: vec![] };
    let uhf = Some("uhf".parse::<port::Name>().unwrap());
    let refusals = [
        (
            ax25::wire::Dial { options: Settings::new(vec![ip]).unwrap(), ..to_w1aw() },
            "dial.options: a call from an endpoint that only places calls names no PID",
        ),
        (
            ax25::wire::Dial { ssid: Some(id("KZ2X-7").ssid()), ..to_w1aw() },
            "dial.ssid: the endpoint names its SSID",
        ),
        (
            ax25::wire::Dial { behalf: Some(behalf), ..to_w1aw() },
            "dial.source: the endpoint is not a digipeater",
        ),
        (
            ax25::wire::Dial { port: uhf, ..to_w1aw() },
            "dial.port: the endpoint is not bound on port uhf",
        ),
    ];
    for (dial, why) in refusals {
        let refused = station.connect_ax25(&client, &endpoint, dial).await.err().unwrap();
        assert_eq!((reason(&refused), refused.message()), (ErrorReason::Malformed, why));
    }
}

fn from_rose_address(address: &str) -> rose::wire::Name {
    let address = address.parse::<X121>().unwrap();
    rose::wire::Name::CallsOnly(rose::wire::Station { address, ax25: id("KZ2X-7") })
}

fn to_n7lem() -> rose::wire::Dial {
    rose::wire::Dial {
        destination: "2043651002".parse::<X121>().unwrap(),
        called: Some(id("N7LEM")),
        via: rose::wire::Digipeaters::DIRECT,
        options: Settings::default(),
        user_data: Default::default(),
    }
}

#[tokio::test]
async fn clients_place_rose_calls_from_a_callsign_that_another_client_answers_at() {
    let station = station_with(false, true);
    let holder = station.registered().await;
    let (one, other) = (station.registered().await, station.registered().await);
    station.configure(&holder, rose_alone(), None).await.unwrap();
    let at = |address: &str, call| rose::wire::Station {
        address: address.parse::<X121>().unwrap(),
        ax25: id(call),
    };
    let source = at("2043651001", "KZ2X-7");
    let _held = station.bind_rose(&holder, source).await.unwrap();
    let called = station.bind_rose(&holder, at("2043651002", "N7LEM")).await.unwrap();
    let mut rings = station.listen_rose(&holder, called).await;

    let mut calling = Vec::new();
    for client in [&one, &other] {
        let name = from_rose_address("2043651001");
        let endpoint = station.bind_rose_name(client, name).await.unwrap();
        calling.push(station.connect_rose(client, endpoint, to_n7lem()).await.unwrap());
        let ring: Ring<Rose> = rung(&mut rings).await;
        assert_eq!(ring.caller.remote, source.into());
    }
}

#[tokio::test]
async fn a_rose_endpoint_that_only_places_calls_hears_none_and_is_no_loopback_route() {
    let station = station_with(false, true);
    let client = station.registered().await;
    station.configure(&client, rose_alone(), None).await.unwrap();
    let endpoint = station.bind_rose_name(&client, from_rose_address("2043651001")).await.unwrap();
    let asked = v1::rose::ListenRequest { endpoint: Some(endpoint.clone().into()) };
    let listening = rose_server::Rose::listen(&station.service, from(&client, asked)).await;
    let refused = listening.err().unwrap();
    assert_eq!((reason(&refused), refused.message()), (ErrorReason::Malformed, HEARS_NONE));
    let reply = station.service.route_stat(from(&client, v1::RouteStatRequest {})).await.unwrap();
    let routes = station_wire::Routes::try_from(reply.into_inner()).unwrap();
    assert_eq!(routes.loopback, []);
    let close = || v1::close_request::Endpoint::Rose(endpoint.clone().into());
    assert_eq!(station.close(&client, close()).await.unwrap(), Found::Live);
    assert_eq!(station.close(&client, close()).await.unwrap(), Found::Ended);
}

#[tokio::test]
async fn a_rose_endpoint_that_only_places_calls_is_at_an_address_of_the_stations_and_goes_with_it()
{
    let station = station_with(false, true);
    let client = station.registered().await;
    station.configure(&client, rose_alone(), None).await.unwrap();
    let elsewhere = station.bind_rose_name(&client, from_rose_address("2043651003")).await;
    let refused = elsewhere.unwrap_err();
    let why = "the station has no ROSE address 2043651003";
    assert_eq!((reason(&refused), refused.message()), (ErrorReason::AddressNotAvailable, why));

    let endpoint = station.bind_rose_name(&client, from_rose_address("2043651002")).await.unwrap();
    let mut moved = rose_alone();
    moved.rose.as_mut().unwrap().coverage.clear();
    station.configure(&client, moved, None).await.unwrap();
    let endpoint = v1::close_request::Endpoint::Rose(endpoint.into());
    assert_eq!(station.close(&client, endpoint).await.unwrap(), Found::Ended);
}

#[tokio::test]
async fn a_client_that_goes_between_its_bind_and_its_close_leaves_no_endpoint() {
    let station = station();
    let (gone, other) = (station.registered().await, station.registered().await);
    station.bind_ax25(&gone, from_address("KZ2X")).await.unwrap();
    assert_eq!(station.objects(&other).await.ax25.endpoints.len(), 1);
    station.leaves(&gone);
    station
        .until("the endpoint goes", async || {
            station.objects(&other).await.ax25.endpoints.is_empty().then_some(())
        })
        .await;
}

#[tokio::test]
async fn a_node_named_as_a_user_with_a_call_out_keeps_its_route_and_its_frames_go_to_it() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.runs_a_node_that_knows(&client, USER).await;
    let _calling = station.dial_netrom(&client, to(USER, USER)).await.unwrap();
    let request = station.sends_netrom(NEIGHBOR).await;
    assert_eq!(request[0..7], NODE_ON_AIR, "the origin node");
    assert_eq!(request[7..14], [0xae, 0x62, 0x82, 0x84, 0x86, 0x40, 0x61], "the node called");
    assert_eq!(request[19], 0x01, "a connect request");
    assert_eq!(request[21..28], USER_ON_AIR, "the origin user");

    station.stack.router().unwrap().forget(id(USER)).await.unwrap();
    assert!(!station.knows(USER).await);
    station.learns(NEIGHBOR, USER).await;
    let acknowledges =
        Frame::response_s(id(NODE), id(NEIGHBOR), SupervisoryKind::Rr, seq(1), Final::NotFinal);
    station.hears(&acknowledges);

    station.learns("K1ABC", "N0AAA").await;
    station.is_linked_to("K1ABC").await;
    station.hears(&netrom_frame(
        "K1ABC",
        vec![
            0x96, 0x62, 0x82, 0x84, 0x86, 0x40, 0x60, 0xae, 0x62, 0x82, 0x84, 0x86, 0x40, 0x61,
            0x05, 0x05, 0x09, 0x00, 0x00, 0x05, 0xde, 0xad,
        ],
    ));
    let forwarded = station.sends_netrom(NEIGHBOR).await;
    assert_eq!(
        forwarded[..],
        [
            0x96, 0x62, 0x82, 0x84, 0x86, 0x40, 0x60, 0xae, 0x62, 0x82, 0x84, 0x86, 0x40, 0x61,
            0x04, 0x05, 0x09, 0x00, 0x00, 0x05, 0xde, 0xad,
        ]
    );
}
