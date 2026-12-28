// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use urf::ax25::wire::NeighborLinked;
use urf::packet::calls::{Bind, Rose};
use urf::packet::double::{Double, Recorder, serve_at};
use urf::packet::link::{Link, Medium};
use urf::port;
use urf::rose::wire::{Digipeaters, Identifiers, Path, Station, UserData};
use urf::rose::{self, Address};
use urf::station::testing::id;
use urf::station::wire::Identity;

use super::*;

fn here() -> Address {
    "2403110100".parse().unwrap()
}

fn there() -> Address {
    "2403110200".parse().unwrap()
}

fn ip_at(address: Address) -> Station {
    Station { address, ax25: id("IP") }
}

fn through() -> NeighborLinked {
    let link = Link {
        port: "vhf".parse::<port::Name>().unwrap(),
        medium: Medium::Wire,
        bit_rate: 1200,
        largest_frame: 256,
    };
    NeighborLinked { neighbor: id("W1AW"), link, local: id("KZ2X") }
}

fn established(largest_packet: u32) -> rose::wire::Established {
    rose::wire::Established {
        remote: ip_at(there()).into(),
        local: ip_at(here()).into(),
        lci: 1,
        largest_packet,
        through: through(),
    }
}

fn ip() -> UserData {
    UserData::new(Bytes::from_static(&[0xCC])).unwrap()
}

async fn side() -> (Side, Recorder) {
    let (double, recorder) = Double::recording();
    let node = rose::wire::Node {
        ax25: id("N7LEM"),
        address: here(),
        coverage: Vec::new(),
        far_ends: Default::default(),
    };
    recorder.identity_as(Identity { rose: Some(node), ..Identity::default() });
    let address = serve_at(double).await;
    let handle =
        urf::packet::Handle::register(urf::dial::dial(&address).await.unwrap()).await.unwrap();
    (Side::bind(handle, here()).await.unwrap(), recorder)
}

async fn next(side: &mut Side) -> Heard {
    tokio::time::timeout(Duration::from_secs(5), side.next()).await.unwrap().unwrap()
}

async fn connected(largest_packet: u32) -> (Side, Recorder) {
    let (mut side, recorder) = side().await;
    recorder.rose_circuits_as(Some(established(largest_packet)));
    side.connect(there());
    assert_eq!(next(&mut side).await, Heard::Connected(there()));
    (side, recorder)
}

fn ipv4(length: usize) -> Bytes {
    let mut bytes = vec![0x45, 0, 0, 0x1D, 0, 1, 0, 0, 0x40, 0x11, 0, 0, 44, 0, 2, 1];
    bytes.extend_from_slice(&Ipv4Addr::new(44, 0, 2, 20).octets());
    bytes.resize(length, b'x');
    Bytes::from(bytes)
}

#[tokio::test]
async fn the_endpoint_is_ip_at_the_interfaces_address_listing_0xcc() {
    let (_side, recorder) = side().await;
    let name = rose::wire::Name::Station {
        address: here(),
        ax25: Some(id("IP")),
        identifiers: Identifiers::new([0xCC]),
    };
    let bind = Bind::<Rose> { name, backlog: None, answer_time: None };
    let asked = v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Rose(bind.into())) };
    assert_eq!(recorder.binds(), vec![asked]);
}

#[tokio::test]
async fn a_connect_calls_ip_at_the_address_with_user_data_0xcc() {
    let (_side, recorder) = connected(32_639).await;
    let dial = rose::wire::Dial {
        destination: there(),
        called: Some(id("IP")),
        via: Digipeaters::DIRECT,
        options: urf::packet::wire::Settings::default(),
        user_data: ip(),
    };
    let connects = recorder.rose_connects();
    assert_eq!(connects.len(), 1);
    assert_eq!(connects[0].dial, Some(dial.into()));
}

#[tokio::test]
async fn a_failed_connect_is_heard() {
    let (mut side, recorder) = side().await;
    recorder.rose_circuits_as(None);
    side.connect(there());
    assert_eq!(next(&mut side).await, Heard::Failed(there()));
}

#[tokio::test]
async fn a_packet_is_one_write_and_one_past_the_largest_is_dropped() {
    let (side, recorder) = connected(1500).await;
    assert_eq!(side.write(there(), ipv4(1500)), Ok(()));
    let written = async {
        while recorder.written(0).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        recorder.written(0)
    };
    let written = tokio::time::timeout(Duration::from_secs(5), written).await.unwrap();
    assert_eq!(written, vec![ipv4(1500)]);
    assert_eq!(side.write(there(), ipv4(1501)), Err(Refused::TooLong { largest: 1500 }));
    assert_eq!(side.write(here(), ipv4(40)), Err(Refused::Unsent));
}

#[tokio::test]
async fn a_ring_is_answered_whoever_calls_and_carries() {
    let (mut side, recorder) = side().await;
    recorder.rose_circuits_as(Some(established(32_639)));
    let caller = rose::wire::Caller {
        remote: ip_at(there()).into(),
        local: ip_at(here()).into(),
        via: Path::DIRECT,
        called_via: Path::DIRECT,
        through: through(),
        lci: urf::rose::codec::packet::Lci::ZERO,
        random_number: None,
        user_data: ip(),
    };
    recorder.rose_rings(0, caller);
    let Heard::Answered { from, circuit } = next(&mut side).await else { panic!("answered") };
    assert_eq!(from, there());
    recorder.send_on(0, ipv4(40));
    assert_eq!(next(&mut side).await, Heard::Carried { from: there(), circuit, packet: ipv4(40) });
}

async fn filled(side: &Side, recorder: &Recorder) {
    recorder.hold_writes();
    let filled = async {
        while side.write(there(), ipv4(32_000)) == Ok(()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), filled).await.expect("full in time");
}

#[tokio::test]
async fn each_packet_that_waits_when_its_circuit_closes_is_lost() {
    let (mut side, recorder) = connected(32_639).await;
    filled(&side, &recorder).await;
    recorder.close(0);
    let (mut lost, mut closed) = (0, 0);
    while (lost, closed) != (9, 1) {
        match next(&mut side).await {
            Heard::Lost(packets) => lost += packets,
            Heard::Closed(from) if from == there() => closed += 1,
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn a_circuit_is_read_while_a_packet_waits_to_be_sent_on_it() {
    let (mut side, recorder) = connected(32_639).await;
    filled(&side, &recorder).await;
    recorder.send_on(0, ipv4(40));
    let Heard::Carried { from, packet, .. } = next(&mut side).await else { panic!("carried") };
    assert_eq!((from, packet), (there(), ipv4(40)));
}

#[tokio::test]
async fn qualified_data_and_what_is_not_ipv4_are_unreadable() {
    let (mut side, recorder) = connected(32_639).await;
    recorder.qualified_on(0, Bytes::from_static(b"q"));
    assert_eq!(next(&mut side).await, Heard::Unreadable);
    recorder.send_on(0, Bytes::from_static(&[0x60, 0, 0, 0]));
    assert_eq!(next(&mut side).await, Heard::Unreadable);
}

#[tokio::test]
async fn an_interrupt_is_unreadable() {
    let (mut side, recorder) = connected(32_639).await;
    recorder.interrupts_on(0, Bytes::from_static(b"\x07"));
    assert_eq!(next(&mut side).await, Heard::Unreadable);
}
