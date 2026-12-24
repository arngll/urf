// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc;

use super::{Calls, Refused, Transmit, own_callsigns, source};
use urf::transport::{Address, Called, Endpoint, Protocol};
use urf::types::circuit::Received;
use urf::types::station::testing::id;
use urf::types::{port, station};
use userd_client::sessions::Placed as Listed;

fn own() -> BTreeSet<station::Id> {
    BTreeSet::from([id("N7LEM"), id("N7LEM-1")])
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
        assert_eq!(source(id(caller), Transmit::Proved, &own()), Ok(id(src)), "{caller}");
    }
}

#[test]
fn no_call_is_placed_from_the_stations_own_callsigns() {
    let refused = source(id("N7LEM-14"), Transmit::Proved, &own()).unwrap_err();
    assert_eq!(refused, Refused::OwnCallsign(id("N7LEM-1")));
    assert_eq!(refused.to_string(), "N7LEM-1 is the station's own callsign");
    assert_eq!(
        source(id("N7LEM-15"), Transmit::Proved, &own()),
        Err(Refused::OwnCallsign(id("N7LEM")))
    );
}

#[test]
fn a_caller_who_has_not_proved_they_may_transmit_places_no_call() {
    for caller in ["KZ2X", "N7LEM-14"] {
        let refused = source(id(caller), Transmit::Unproved, &own()).unwrap_err();
        assert_eq!(refused, Refused::NotProved(id(caller)));
    }
    assert_eq!(Refused::NotProved(id("KZ2X")).to_string(), "KZ2X has not proved they may transmit");
}

#[test]
fn a_stations_own_callsigns_are_its_nodes_and_every_services() {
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
    let config = urf::config::parse_kdl_station_config(kdl).unwrap().into_config();
    assert_eq!(
        own_callsigns(&config).unwrap(),
        ["N7LEM", "N7LEM-1", "N7LEM-3", "N7LEM-4", "N7LEM-6", "N7LEM-9"].map(id).into()
    );
}

fn to_vk2dot() -> Called {
    Called::Netrom { dst: id("VK2DOT") }
}

fn calls(packet: urf::packetd::Protocol, source: Result<station::Id, Refused>) -> Calls {
    Calls::new(id("KZ2X-7"), source, Arc::new(packet), None)
}

#[tokio::test]
async fn a_call_over_each_protocol_is_placed_from_the_callers_source() {
    let port = port::Name::parse("vhf").unwrap();
    let number = urf::types::rose::Address::parse("2043651001").unwrap();
    let (src, n7lem, w1aw) = (id("KZ2X-8"), id("N7LEM"), id("W1AW"));
    for (asked, placed) in [
        (
            Called::Ax25 { port: Some(port.clone()), dst: w1aw, via: vec![n7lem] },
            Endpoint::Ax25 { port: Some(port), dst: w1aw, via: vec![n7lem], src },
        ),
        (Called::Netrom { dst: w1aw }, Endpoint::Netrom { dst: w1aw, user: src }),
        (
            Called::Rose { dst: number, called: Some(w1aw) },
            Endpoint::Rose { dst: number, user: src, called: Some(w1aw) },
        ),
    ] {
        let (answered, mut far) = mpsc::channel(1);
        let packet = urf::packetd::testing::Double::answering(answered).protocol();
        calls(packet, Ok(src)).place(asked).await.unwrap();
        assert_eq!(far.recv().await.unwrap().0, placed);
    }
}

#[tokio::test]
async fn a_refused_caller_is_told_why_and_packetd_is_asked_for_nothing() {
    let (answered, mut far) = mpsc::channel(1);
    let packet = urf::packetd::testing::Double::answering(answered).protocol();
    let refused = calls(packet, Err(Refused::NotProved(id("KZ2X-7")))).place(to_vk2dot()).await;
    assert_eq!(
        refused.err().map(|why| why.to_string()),
        Some("KZ2X-7 has not proved they may transmit".to_owned())
    );
    assert!(far.try_recv().is_err());
}

#[tokio::test]
async fn a_station_without_packetd_says_so() {
    let refused = calls(urf::packetd::Protocol::none(), Ok(id("KZ2X-8"))).place(to_vk2dot()).await;
    assert_eq!(refused.err().map(|why| why.to_string()), Some("no packetd configured".to_owned()));
}

#[tokio::test]
async fn a_call_placed_is_listed_on_its_session_until_it_ends() {
    let (answered, mut far) = mpsc::channel(1);
    let packet = Arc::new(urf::packetd::testing::Double::answering(answered).protocol());
    let sessions = userd::test_util::sessions();
    let opened = sessions.open(&crate::test_util::opening("KZ2X-7", None)).await.unwrap();
    let calls = Calls::new(id("KZ2X-7"), Ok(id("KZ2X-8")), packet, Some(opened.seat.clone()));

    let mut placed = calls.place(to_vk2dot()).await.unwrap();
    let (_, far) = far.recv().await.unwrap();
    far.send(Bytes::from_static(b"VK2DOT> ")).await.unwrap();
    assert_eq!(placed.circuit.recv().await, Ok(Received::Data(Bytes::from_static(b"VK2DOT> "))));
    assert_eq!(
        sessions.list().await.unwrap()[0].placed,
        Some(Listed {
            protocol: Protocol::Netrom,
            called: Address::Station(id("VK2DOT")),
            port: None,
        })
    );
    tokio::time::timeout(Duration::from_secs(10), placed.ended()).await.unwrap();
    assert_eq!(sessions.list().await.unwrap()[0].placed, None);
}
