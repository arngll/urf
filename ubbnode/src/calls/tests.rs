// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc;

use super::{Calls, Refused, Sources, Transmit, own_addresses, sources};
use urf::circuit::Received;
use urf::packetd::testing::Double;
use urf::port;
use urf::station;
use urf::station::testing::id;
use urf::transport::{Address, Called, CircuitId, CircuitStatus, Endpoint, Protocol, Status};
use userd_client::sessions::Placed as Listed;

fn own() -> BTreeSet<station::Id> {
    BTreeSet::from([id("N7LEM"), id("N7LEM-1")])
}

fn no_addresses() -> BTreeSet<station::Id> {
    BTreeSet::new()
}

fn every_ssid_of(callsign: &str) -> BTreeSet<station::Id> {
    (0..=15).map(|ssid| id(&format!("{callsign}-{ssid}"))).collect()
}

fn proved(caller: &str) -> Sources {
    sources(id(caller), Transmit::Proved, &own()).unwrap()
}

fn given_in_turn(sources: &Sources) -> (Vec<String>, Refused) {
    let mut in_use = no_addresses();
    let mut given = Vec::new();
    loop {
        match sources.free(&in_use) {
            Ok(src) => {
                assert!(in_use.insert(src), "{src} is given twice");
                given.push(src.to_string());
            }
            Err(refused) => return (given, refused),
        }
    }
}

#[test]
fn a_caller_calls_from_its_callsign_with_the_ssid_flipped() {
    for (caller, src) in [
        ("KZ2X-7", "KZ2X-8"),
        ("KZ2X-1", "KZ2X-14"),
        ("KZ2X-15", "KZ2X"),
        ("KZ2X", "KZ2X-15"),
        ("VK2DOT-3", "VK2DOT-12"),
        ("N7LEM", "N7LEM-15"),
    ] {
        assert_eq!(proved(caller).free(&no_addresses()), Ok(id(src)), "{caller}");
    }
}

#[test]
fn a_caller_whose_flipped_ssid_is_the_stations_own_calls_from_a_free_one() {
    let services = ["KZ2X", "KZ2X-1", "KZ2X-2", "KZ2X-3", "KZ2X-4", "KZ2X-6", "KZ2X-7", "KZ2X-10"];
    let sources = sources(id("KZ2X-12"), Transmit::Proved, &services.map(id).into()).unwrap();
    let (given, refused) = given_in_turn(&sources);
    assert_eq!(given, ["KZ2X-15", "KZ2X-14", "KZ2X-13", "KZ2X-11", "KZ2X-9", "KZ2X-8", "KZ2X-5"]);
    assert_eq!(refused, Refused::NoneFree(id("KZ2X").callsign()));
    assert_eq!(refused.to_string(), "every SSID of KZ2X is in use");
}

#[test]
fn the_flipped_ssid_is_tried_first_and_then_the_others_from_15_down() {
    let (given, refused) = given_in_turn(&proved("VK2DOT-7"));
    assert_eq!(
        given,
        [
            "VK2DOT-8",
            "VK2DOT-15",
            "VK2DOT-14",
            "VK2DOT-13",
            "VK2DOT-12",
            "VK2DOT-11",
            "VK2DOT-10",
            "VK2DOT-9",
            "VK2DOT-6",
            "VK2DOT-5",
            "VK2DOT-4",
            "VK2DOT-3",
            "VK2DOT-2",
            "VK2DOT-1",
            "VK2DOT",
        ]
    );
    assert_eq!(refused, Refused::NoneFree(id("VK2DOT").callsign()));
}

#[test]
fn a_caller_who_has_not_proved_they_may_transmit_places_no_call() {
    for caller in ["KZ2X", "N7LEM-14"] {
        let refused = sources(id(caller), Transmit::Unproved, &own()).unwrap_err();
        assert_eq!(refused, Refused::NotProved(id(caller)));
    }
    assert_eq!(Refused::NotProved(id("KZ2X")).to_string(), "KZ2X has not proved they may transmit");
}

#[test]
fn a_stations_own_addresses_are_its_nodes_and_every_services() {
    let kdl = r#"
station { id "N7LEM" }
netrom { id "N7LEM-3"; alias "LEM"; }
services {
    node { address ax25 "N7LEM-9" }
    bbs { address ax25 "N7LEM-1" }
    spawn "WX" { command "/usr/local/bin/wx"; attach "pty"; address ax25 "N7LEM-4" }
}
ttylink {
    address ax25 "N7LEM-6"
    operator { address tcp "127.0.0.1" 9030; callsign "N7LEM"; slots 1; }
}
"#;
    let config = urf_config::parse_kdl_station_config(kdl).unwrap().into_config();
    assert_eq!(
        own_addresses(&config).unwrap(),
        ["N7LEM", "N7LEM-1", "N7LEM-3", "N7LEM-4", "N7LEM-6", "N7LEM-9"].map(id).into()
    );
}

fn to_vk2dot() -> Called {
    Called::Netrom { dst: id("VK2DOT") }
}

fn calls(packet: urf::packetd::Protocol, sources: Result<Sources, Refused>) -> Calls {
    Calls::new(id("KZ2X-7"), sources, Arc::new(packet), None)
}

fn answering_with(
    answered: mpsc::Sender<(Endpoint, urf::circuit::Circuit)>,
    status: Status,
) -> urf::packetd::Protocol {
    Double { status: Some(status), ..Double::answering(answered) }.protocol()
}

fn ax25_circuit(local: &str, remote: &str, inbound: bool) -> CircuitStatus {
    CircuitStatus {
        circuit: CircuitId(1),
        protocol: Protocol::Ax25,
        remote: Address::Station(id(remote)),
        local: Address::Station(id(local)),
        user: None,
        port: Some(port::Name::parse("vhf0").unwrap()),
        opened: jiff::Timestamp::constant(1_700_000_000, 0),
        inbound,
    }
}

async fn source_beside(circuits: Vec<CircuitStatus>, called: Called) -> station::Id {
    source_with(Status { circuits, ..Status::default() }, called).await
}

async fn source_with(status: Status, called: Called) -> station::Id {
    let (answered, mut far) = mpsc::channel(1);
    let packet = answering_with(answered, status);
    calls(packet, Ok(proved("KZ2X-7"))).place(called).await.unwrap();
    far.recv().await.unwrap().0.src
}

#[tokio::test]
async fn a_call_is_not_placed_from_an_address_at_either_end_of_a_circuit() {
    let placed = ax25_circuit("KZ2X-8", "W1AW", false);
    assert_eq!(source_beside(vec![placed.clone()], to_vk2dot()).await, id("KZ2X-15"));
    let arrived = ax25_circuit("N7LEM", "KZ2X-15", true);
    assert_eq!(source_beside(vec![placed, arrived], to_vk2dot()).await, id("KZ2X-14"));
    let user = CircuitStatus {
        protocol: Protocol::Netrom,
        user: Some(id("KZ2X-8")),
        port: None,
        ..ax25_circuit("N7LEM", "W9DX-3", true)
    };
    assert_eq!(source_beside(vec![user], to_vk2dot()).await, id("KZ2X-15"));
    let others = ax25_circuit("VK2DOT-8", "W1AW", false);
    assert_eq!(source_beside(vec![others], to_vk2dot()).await, id("KZ2X-8"));
}

#[tokio::test]
async fn a_call_is_not_placed_from_an_address_that_an_endpoint_or_a_call_being_set_up_holds() {
    let held = BTreeSet::from([id("KZ2X-8"), id("KZ2X-15")]);
    let status = Status { held, ..Status::default() };
    assert_eq!(source_with(status, to_vk2dot()).await, id("KZ2X-14"));
}

#[tokio::test]
async fn a_call_is_not_placed_from_the_address_it_calls() {
    let kz2x_8 = id("KZ2X-8");
    let number = urf::rose::Address::parse("2043651001").unwrap();
    for called in [
        Called::Ax25 { port: None, dst: kz2x_8, via: vec![] },
        Called::Netrom { dst: kz2x_8 },
        Called::Rose { dst: number, called: Some(kz2x_8) },
    ] {
        assert_eq!(source_beside(vec![], called.clone()).await, id("KZ2X-15"), "{called}");
    }
}

#[tokio::test]
async fn a_caller_with_no_free_ssid_is_told_so_and_no_call_is_placed() {
    let (answered, mut far) = mpsc::channel(1);
    let packet = answering_with(answered, Status::default());
    let sources = sources(id("KZ2X-7"), Transmit::Proved, &every_ssid_of("KZ2X"));
    let refused = calls(packet, sources).place(to_vk2dot()).await;
    assert_eq!(
        refused.err().map(|why| why.to_string()),
        Some("every SSID of KZ2X is in use".to_owned())
    );
    assert!(far.try_recv().is_err());
}

#[tokio::test]
async fn a_call_over_each_protocol_is_placed_from_the_callers_source() {
    let port = port::Name::parse("vhf").unwrap();
    let number = urf::rose::Address::parse("2043651001").unwrap();
    let (src, n7lem, w1aw) = (id("KZ2X-8"), id("N7LEM"), id("W1AW"));
    for called in [
        Called::Ax25 { port: Some(port), dst: w1aw, via: vec![n7lem] },
        Called::Netrom { dst: w1aw },
        Called::Rose { dst: number, called: Some(w1aw) },
    ] {
        let (answered, mut far) = mpsc::channel(1);
        let packet = answering_with(answered, Status::default());
        calls(packet, Ok(proved("KZ2X-7"))).place(called.clone()).await.unwrap();
        assert_eq!(far.recv().await.unwrap().0, Endpoint { called, src });
    }
}

#[tokio::test]
async fn a_refused_caller_is_told_why_and_packetd_is_asked_for_nothing() {
    let (answered, mut far) = mpsc::channel(1);
    let packet = answering_with(answered, Status::default());
    let refused = calls(packet, Err(Refused::NotProved(id("KZ2X-7")))).place(to_vk2dot()).await;
    assert_eq!(
        refused.err().map(|why| why.to_string()),
        Some("KZ2X-7 has not proved they may transmit".to_owned())
    );
    assert!(far.try_recv().is_err());
}

#[tokio::test]
async fn a_station_without_packetd_says_so() {
    let refused =
        calls(urf::packetd::Protocol::none(), Ok(proved("KZ2X-7"))).place(to_vk2dot()).await;
    assert_eq!(refused.err().map(|why| why.to_string()), Some("no packetd configured".to_owned()));
}

#[tokio::test]
async fn a_call_placed_is_listed_on_its_session_until_the_user_leaves_it() {
    let (answered, mut far) = mpsc::channel(1);
    let packet = Arc::new(answering_with(answered, Status::default()));
    let sessions = userd::test_util::sessions();
    let opened = sessions.open(&crate::test_util::opening("KZ2X-7", None)).await.unwrap();
    let calls = Calls::new(id("KZ2X-7"), Ok(proved("KZ2X-7")), packet, Some(opened.seat.clone()));

    let mut placed = calls.place(to_vk2dot()).await.unwrap();
    let (_, far) = far.recv().await.unwrap();
    far.send(Bytes::from_static(b"VK2DOT> ")).await.unwrap();
    assert_eq!(placed.circuit.recv().await, Received::Data(Bytes::from_static(b"VK2DOT> ")));
    assert_eq!(
        sessions.list().await.unwrap()[0].placed,
        Some(Listed {
            protocol: Protocol::Netrom,
            called: Address::Station(id("VK2DOT")),
            port: None,
        })
    );
    let left = placed.leave(Duration::from_secs(300));
    tokio::time::timeout(Duration::from_secs(10), left).await.unwrap();
    assert_eq!(sessions.list().await.unwrap()[0].placed, None);
}
