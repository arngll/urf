// SPDX-License-Identifier: ISC

use urf::netrom::codec::nodes::NodesEntry;
use urf_protocol::ax25::Seq;
use urf_protocol::ax25::SupervisoryKind;

use super::*;

const NODE: &str = "NJ7P";
const NEIGHBOR: &str = "W1AW";
const USER: &str = "W1ABC";

const NODE_ON_AIR: [u8; 7] = [0x9c, 0x94, 0x6e, 0xa0, 0x40, 0x40, 0x60];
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
    assert_eq!(refused.message(), "endpoint: an endpoint that names no address hears no calls");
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
