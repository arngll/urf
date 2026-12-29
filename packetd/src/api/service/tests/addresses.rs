// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use urf::netrom::codec::nodes::NodesEntry;
use urf_protocol::ax25::{PollFinal, Seq, SupervisoryKind};

use super::*;

const NODE: &str = "NJ7P";
const NEIGHBOR: &str = "W1AW";

fn nodes_naming(addresses: [&str; 2]) -> Frame {
    let entries = addresses.map(|address| NodesEntry {
        destination: id(address),
        alias: Alias::BLANK,
        best_neighbor: id(address),
        quality: Quality::new(200),
    });
    let nodes = Nodes { alias: Alias::BLANK, entries: entries.to_vec() }.encode();
    Frame::ui(id("NODES"), id(NEIGHBOR), &[], Pid::NetRom, &nodes)
}

impl Station {
    async fn destinations(&self) -> BTreeSet<station::Id> {
        let known = self.stack.router().expect("NET/ROM runs").routes().await.unwrap();
        known.destinations.iter().map(|known| known.station).collect()
    }

    async fn learns_a_route_to(&self, address: &str, beside: &str) -> bool {
        self.hears(&nodes_naming([address, beside]));
        let heard = async {
            loop {
                let known = self.destinations().await;
                if known.contains(&id(beside)) {
                    return known.contains(&id(address));
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(SOON, heard).await.expect("the broadcast is heard")
    }
}

fn connect_request_from_w1aw(to: [u8; 7]) -> Vec<u8> {
    let mut frame = vec![0xae, 0x62, 0x82, 0xae, 0x40, 0x40, 0x60];
    frame.extend(to);
    frame.extend([0x05, 0x05, 0x09, 0x00, 0x00, 0x01, 0x04]);
    frame.extend([0xae, 0x62, 0x82, 0x84, 0x86, 0x40, 0x60]);
    frame.extend([0xae, 0x62, 0x82, 0xae, 0x40, 0x40, 0x60]);
    frame
}

fn x121(address: &str) -> X121 {
    address.parse().unwrap()
}

fn any_ssid_of(call: &str) -> netrom::wire::Name {
    netrom::wire::Name::AnySsid(id(call).callsign())
}

fn only_ports() -> station_wire::Identity {
    station_wire::Identity { netrom: None, rose: None, ..identity() }
}

fn said(refused: &Status) -> (ErrorReason, &str) {
    (reason(refused), refused.message())
}

#[tokio::test]
async fn a_netrom_endpoint_is_bound_only_at_an_address_of_the_stations() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-5"]), None).await.unwrap();
    station.bind_netrom(&client, NODE, &[]).await.unwrap();
    station.bind_netrom(&client, "KZ2X-5", &[]).await.unwrap();
    let refused = station.bind_netrom(&client, "KZ2X-7", &["CHAT"]).await.unwrap_err();
    let why = "the station has no NET/ROM address KZ2X-7";
    assert_eq!(said(&refused), (ErrorReason::AddressNotAvailable, why));
    let refused = station.bind_datagrams(&client, "KZ2X-7").await.unwrap_err();
    assert_eq!(said(&refused), (ErrorReason::AddressNotAvailable, why));
    station.bind_netrom(&client, "KZ2X-5", &["CHAT"]).await.unwrap();
}

#[tokio::test]
async fn an_endpoint_open_to_every_ssid_needs_one_address_of_the_stations_with_its_callsign() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-5"]), None).await.unwrap();
    station.bind_netrom_name(&client, any_ssid_of(NODE)).await.unwrap();
    station.bind_netrom_name(&client, any_ssid_of("KZ2X")).await.unwrap();
    let refused = station.bind_netrom_name(&client, any_ssid_of("W1ABC")).await.unwrap_err();
    let why = "the station has no NET/ROM address W1ABC-*";
    assert_eq!(said(&refused), (ErrorReason::AddressNotAvailable, why));
}

#[tokio::test]
async fn a_rose_endpoint_is_bound_only_at_an_x121_address_of_the_stations() {
    let station = station_with(false, true);
    let client = station.registered().await;
    station.configure(&client, rose_alone(), None).await.unwrap();
    let at = |address| rose::wire::Station { address: x121(address), ax25: id("KZ2X-7") };
    station.bind_rose(&client, at("2043651001")).await.unwrap();
    station.bind_rose(&client, at("2043651002")).await.unwrap();
    let refused = station.bind_rose(&client, at("2043651003")).await.unwrap_err();
    let why = "the station has no ROSE address 2043651003";
    assert_eq!(said(&refused), (ErrorReason::AddressNotAvailable, why));
}

#[tokio::test]
async fn an_endpoint_of_a_protocol_the_identity_does_not_configure_is_refused() {
    let station = station_with(true, true);
    let client = station.registered().await;
    station.configure(&client, only_ports(), None).await.unwrap();
    let why = "the station's identity names no NET/ROM node";
    let refused = station.bind_netrom(&client, NODE, &[]).await.unwrap_err();
    assert_eq!(said(&refused), (ErrorReason::NotConfigured, why));
    let refused = station.bind_calls_only(&client).await.unwrap_err();
    assert_eq!(said(&refused), (ErrorReason::NotConfigured, why));
    let refused = station.bind_datagrams(&client, NODE).await.unwrap_err();
    assert_eq!(said(&refused), (ErrorReason::NotConfigured, why));
    let at = rose::wire::Station { address: x121("2043651001"), ax25: id("KZ2X-7") };
    let refused = station.bind_rose(&client, at).await.unwrap_err();
    let why = "the station's identity names no ROSE node";
    assert_eq!(said(&refused), (ErrorReason::NotConfigured, why));
}

#[tokio::test]
async fn a_listen_ends_with_the_reason_when_a_later_identity_takes_its_address_away() {
    let station = station_with(true, true);
    let client = station.registered().await;
    station.configure(&client, further(&["KZ2X-5", "W1ABC-3"]), None).await.unwrap();
    let mut kept = station.answers_netrom(&client, NODE, &[]).await;
    let mut taken = station.answers_netrom(&client, "KZ2X-5", &[]).await;
    let open = station.bind_netrom_name(&client, any_ssid_of("W1ABC")).await.unwrap();
    let mut open = station.listen_netrom(&client, &open.endpoint).await.unwrap();
    let calls_only = station.bind_calls_only(&client).await.unwrap();
    let covered = rose::wire::Station { address: x121("2043651002"), ax25: id("KZ2X-7") };
    let covered = station.bind_rose(&client, covered).await.unwrap();
    let mut covered = station.listen_rose(&client, covered).await;

    station.configure(&client, further(&["W1ABC-4"]), None).await.unwrap();
    let ended = tokio::time::timeout(SOON, taken.next()).await.unwrap().unwrap().unwrap_err();
    let why = "the station no longer has the NET/ROM address KZ2X-5";
    assert_eq!(said(&ended), (ErrorReason::AddressNotAvailable, why));
    assert!(taken.next().await.is_none());
    assert!(open.next().now_or_never().is_none(), "W1ABC still has an address here");
    assert!(covered.next().now_or_never().is_none(), "ROSE has not changed");

    let mut moved = further(&[]);
    moved.rose.as_mut().unwrap().coverage.clear();
    station.configure(&client, moved, None).await.unwrap();
    let ended = tokio::time::timeout(SOON, open.next()).await.unwrap().unwrap().unwrap_err();
    let why = "the station no longer has the NET/ROM address W1ABC-*";
    assert_eq!(said(&ended), (ErrorReason::AddressNotAvailable, why));
    let ended = tokio::time::timeout(SOON, covered.next()).await.unwrap().unwrap().unwrap_err();
    let why = "the station no longer has the ROSE address 2043651002";
    assert_eq!(said(&ended), (ErrorReason::AddressNotAvailable, why));
    assert!(kept.next().now_or_never().is_none(), "the node's address is still the station's");
    let endpoint = v1::close_request::Endpoint::Netrom(calls_only.endpoint.into());
    assert_eq!(station.close(&client, endpoint).await.unwrap(), Found::Live);
}

#[tokio::test]
async fn an_endpoint_not_yet_listened_on_is_gone_with_its_address() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-5"]), None).await.unwrap();
    let bound = station.bind_netrom(&client, "KZ2X-5", &[]).await.unwrap();
    station.configure(&client, netrom_at(&[]), None).await.unwrap();
    let refused = station.listen_netrom(&client, &bound.endpoint).await.err().unwrap();
    assert_eq!(reason(&refused), ErrorReason::Ended);
}

#[tokio::test]
async fn a_call_ringing_at_an_address_taken_away_is_abandoned_before_the_listen_ends() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-5"]), None).await.unwrap();
    let mut listening = station.answers_netrom(&client, "KZ2X-5", &[]).await;
    let called = to_node(netrom::wire::Called::Node(id("KZ2X-5")));
    let mut calling = station.dial_netrom(&client, called).await.unwrap();
    let _: calls::Dialed<Netrom> = dialing(&mut calling).await;
    let ring: Ring<Netrom> = rung(&mut listening).await;

    station.configure(&client, netrom_at(&[]), None).await.unwrap();
    let stopping = Cause::Local(Local::Stopping);
    let abandoned = ListenEvent::<Netrom>::Abandoned(ring.ringing, stopping);
    assert_eq!(next(&mut listening).await, abandoned);
    assert_eq!(over(&mut listening).await, Some(ErrorReason::AddressNotAvailable));
}

#[tokio::test]
async fn a_call_is_placed_from_the_address_its_endpoint_names() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-5"]), None).await.unwrap();
    let mut called = station.answers_netrom(&client, NODE, &[]).await;
    let bound = station.bind_netrom(&client, "KZ2X-5", &[]).await.unwrap();
    let to = to_node(netrom::wire::Called::Node(id(NODE)));
    let mut calling = station.connect_netrom(&client, bound.endpoint, to).await.unwrap();
    let _: calls::Dialed<Netrom> = dialing(&mut calling).await;
    let ring: Ring<Netrom> = rung(&mut called).await;
    let from = netrom::wire::Address { node: id("KZ2X-5"), user: id("N7LEM") };
    assert_eq!(ring.caller.remote, from);
}

#[tokio::test]
async fn a_circuit_asked_for_at_an_address_of_the_stations_nobody_has_bound_is_refused() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-5"]), None).await.unwrap();
    station.learns(NEIGHBOR, "K7ABC").await;
    station.is_linked_to(NEIGHBOR).await;
    let request = connect_request_from_w1aw([0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x6b]);
    station.hears(&calls_only::netrom_frame(NEIGHBOR, request));
    let refused = station.sends_netrom(NEIGHBOR).await;
    assert_eq!(refused[0..7], [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x6a], "from KZ2X-5");
    assert_eq!(refused[7..14], [0xae, 0x62, 0x82, 0xae, 0x40, 0x40, 0x61], "to W1AW");
    assert_eq!(refused[15..17], [0x05, 0x09], "the caller's circuit");
    assert_eq!(refused[19], 0x82, "CONNECT ACKNOWLEDGE with the choke flag");
}

#[tokio::test]
async fn an_address_the_identity_lists_takes_no_routes_and_any_other_does() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-5"]), None).await.unwrap();
    assert!(!station.learns_a_route_to("KZ2X-5", "N0AAA").await);
    assert!(station.learns_a_route_to("KZ2X-7", "N0BBB").await);
}

#[tokio::test]
async fn an_address_the_identity_gains_takes_effect_without_a_restart() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-5"]), None).await.unwrap();
    assert!(!station.learns_a_route_to("KZ2X-5", "N0AAA").await);
    assert!(station.learns_a_route_to("KZ2X-6", "N0BBB").await);

    station.configure(&client, netrom_at(&["KZ2X-5", "KZ2X-6"]), None).await.unwrap();
    let kept = BTreeSet::from(["N0AAA", "N0BBB", NEIGHBOR].map(id));
    assert_eq!(station.destinations().await, kept);
}

#[tokio::test]
async fn an_address_the_identity_loses_restarts_netrom_and_takes_routes_again() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-5"]), None).await.unwrap();
    assert!(!station.learns_a_route_to("KZ2X-5", "N0AAA").await);
    station.configure(&client, netrom_at(&[]), None).await.unwrap();
    assert_eq!(station.destinations().await, BTreeSet::new());
    assert!(station.learns_a_route_to("KZ2X-5", "N0CCC").await);
}

#[tokio::test]
async fn an_address_the_identity_lists_may_be_bound_and_is_still_listed_after() {
    let station = station_with(true, false);
    let client = station.registered().await;
    station.configure(&client, netrom_at(&["KZ2X-5", NODE]), None).await.unwrap();
    let bound = station.bind_netrom(&client, "KZ2X-5", &["CHAT"]).await.unwrap();
    let endpoint = v1::close_request::Endpoint::Netrom(bound.endpoint.into());
    assert_eq!(station.close(&client, endpoint).await.unwrap(), Found::Live);
    assert!(!station.learns_a_route_to("KZ2X-5", "N0AAA").await);
}

#[tokio::test]
async fn no_ax25_endpoint_is_bound_at_the_flexnet_nodes_lowest_address() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    let before = station.bind_ax25(&client, ax25("NJ7P-3")).await.unwrap();
    let mut before = station.listen(&client, &before.endpoint).await.unwrap();
    let beside = station.bind_ax25(&client, ax25("NJ7P-4")).await.unwrap();
    let mut beside = station.listen(&client, &beside.endpoint).await.unwrap();

    station.configure(&client, flexnet_alone(), None).await.unwrap();
    let why = "NJ7P-3 is the address of the station's FlexNet node";
    let ended = tokio::time::timeout(SOON, before.next()).await.unwrap().unwrap().unwrap_err();
    assert_eq!(said(&ended), (ErrorReason::InUse, why));
    assert!(beside.next().now_or_never().is_none(), "NJ7P-4 is not FlexNet's");
    let refused = station.bind_ax25(&client, ax25("NJ7P-3")).await.unwrap_err();
    assert_eq!(said(&refused), (ErrorReason::InUse, why));

    station.configure(&client, Default::default(), None).await.unwrap();
    station.bind_ax25(&client, ax25("NJ7P-3")).await.unwrap();
}

#[tokio::test]
async fn an_endpoint_with_the_ssid_open_does_not_answer_or_call_from_the_flexnet_nodes_address() {
    let station = station_with_flexnet_and(false, false);
    let client = station.registered().await;
    station.configure(&client, flexnet_alone(), None).await.unwrap();
    let open = station::Pattern { callsign: id("NJ7P").callsign(), ssid: None };
    let name = ax25::wire::Name::new(open, vec![]);
    let bound = Bind { name, ..ax25("NJ7P") };
    let bound = station.bind_ax25(&client, bound).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();

    let sabm = |to: &str| Frame::command_u(id(to), id("W1AW"), Unnumbered::Sabm, Poll::Poll);
    station.hears(&sabm("NJ7P-3"));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Dm));
    station.hears(&sabm("NJ7P-4"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(ring.caller.local, id("NJ7P-4"));

    let why = "NJ7P-3 is the address of the station's FlexNet node";
    let from = |ssid| ax25::wire::Dial { ssid: Some(ssid), ..to_w1aw() };
    let refused = station.connect_ax25(&client, &bound.endpoint, from(Ssid::S3)).await;
    assert_eq!(said(&refused.err().unwrap()), (ErrorReason::InUse, why));
    let ui = packets::packet("NJ7P-3", "W1AW", b"73");
    let refused = station.sends_ui(&client, ui).await.unwrap_err();
    assert_eq!(said(&refused), (ErrorReason::InUse, why));
    let raw = |src: &str| urf::monitor::Frame {
        src: id(src),
        dst: id("W1AW"),
        via: vec![],
        control: ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::new(0, Modulus::Mod8).unwrap(),
            poll_final: PollFinal::Final(Final::Final),
        },
        pid: None,
        info: Bytes::new(),
    };
    let refused = station.sends_raw(&client, packets::raw(raw("NJ7P-3"))).await.unwrap_err();
    assert_eq!(reason(&refused), ErrorReason::SourceNotBound);
    station.sends_raw(&client, packets::raw(raw("NJ7P-5"))).await.unwrap();
    assert!(station.connect_ax25(&client, &bound.endpoint, from(Ssid::S5)).await.is_ok());
}
