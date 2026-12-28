// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use proptest::prelude::*;
use urf::arngll::wire::{Destination, Protocols};
use urf::arngll::{self, Address, Group, Protocol};
use urf::arp::{Operation, Packet};
use urf::packet::double::{Double, Recorder, serve_at};
use urf::port;

use super::*;
use crate::config;

fn uhf() -> port::Name {
    "uhf".parse().unwrap()
}

fn ham(text: &str) -> Address {
    Address::parse(text).unwrap()
}

fn interface() -> config::Arngll {
    config::Arngll {
        port: uhf(),
        address: ham("N6DRC"),
        family: config::Family::Ipv4,
        neighbors: BTreeMap::from([(ham("NA1SS"), ham("K1RLY"))]),
    }
}

async fn side() -> (Side<Ipv4Addr>, Recorder) {
    side_of().await
}

async fn side_of<V: Carried>() -> (Side<V>, Recorder) {
    let (double, recorder) = Double::recording();
    let address = serve_at(double).await;
    let handle =
        urf::packet::Handle::register(urf::dial::dial(&address).await.unwrap()).await.unwrap();
    (Side::bind(handle, interface()).await.unwrap(), recorder)
}

async fn next(side: &mut Side<Ipv4Addr>) -> Heard<Ipv4Addr> {
    tokio::time::timeout(Duration::from_secs(5), side.next()).await.unwrap().unwrap()
}

async fn sent(recorder: &Recorder, count: usize) -> Vec<v1::SendPktRequest> {
    let sent = async {
        while recorder.sent().len() < count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        recorder.sent()
    };
    tokio::time::timeout(Duration::from_secs(5), sent).await.unwrap()
}

fn ipv4(to: Ipv4Addr) -> Bytes {
    let mut bytes = vec![0x45, 0, 0, 0x1D, 0, 1, 0, 0, 0x40, 0x11, 0, 0, 44, 0, 0, 1];
    bytes.extend_from_slice(&to.octets());
    bytes.extend_from_slice(&[0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00, b'x']);
    Bytes::from(bytes)
}

fn packet(
    destination: Destination,
    relay: Option<Address>,
    acknowledge: bool,
    payload: Bytes,
) -> v1::SendPktRequest {
    let send = arngll::wire::Send {
        port: uhf(),
        source: ham("N6DRC"),
        destination,
        relay,
        acknowledge: Some(acknowledge),
        payload,
        mode: None,
        protocol: Protocol::new(4),
    };
    v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Arngll(send.into())) }
}

#[tokio::test]
async fn the_endpoint_lists_protocol_4_and_the_all_hosts_group() {
    let (_side, recorder) = side().await;
    let name = arngll::wire::Name {
        address: ham("N6DRC"),
        port: uhf(),
        groups: vec![Group::Ipv4([0, 0, 1])],
        protocols: Protocols::new([Protocol::new(4).unwrap()]),
    };
    let asked = v1::BindRequest {
        protocol: Some(v1::bind_request::Protocol::Arngll(arngll::wire::Bind { name }.into())),
    };
    assert_eq!(recorder.binds(), vec![asked]);
}

#[tokio::test]
async fn a_packet_for_a_station_goes_through_its_relay_asking_acknowledgment() {
    let (side, recorder) = side().await;
    let to = ipv4(Ipv4Addr::new(44, 0, 0, 2));
    assert_eq!(side.send(ham("NA1SS"), Ipv4Addr::new(44, 0, 0, 2), to.clone()), Ok(()));
    let expected = packet(Destination::Station(ham("NA1SS")), Some(ham("K1RLY")), true, to);
    assert_eq!(sent(&recorder, 1).await, vec![expected]);
}

#[tokio::test]
async fn an_unacknowledged_packet_is_heard_with_its_packet() {
    let (mut side, recorder) = side().await;
    recorder.acknowledges(false);
    let to = ipv4(Ipv4Addr::new(44, 0, 0, 3));
    assert_eq!(side.send(ham("W1AW"), Ipv4Addr::new(44, 0, 0, 3), to.clone()), Ok(()));
    assert_eq!(
        next(&mut side).await,
        Heard::Unacknowledged { to: ham("W1AW"), via: Ipv4Addr::new(44, 0, 0, 3), packet: to }
    );
}

#[tokio::test]
async fn a_packet_too_long_for_the_ports_frame_is_heard_with_the_most_that_goes() {
    let (mut side, recorder) = side().await;
    recorder.refuses_longer_than(28);
    let (to, via) = (ham("W1AW"), Ipv4Addr::new(44, 0, 0, 3));
    assert_eq!(side.send(to, via, ipv4(via)), Ok(()));
    let to = Destination::Station(to);
    let expected = Heard::TooLong { to, via: Some(via), packet: ipv4(via), largest: 28 };
    assert_eq!(next(&mut side).await, expected);
    let everyone = ipv4(Ipv4Addr::new(44, 0, 0, 255));
    assert_eq!(side.broadcast(everyone.clone()), Ok(()));
    let to = Destination::AllStations;
    let expected = Heard::TooLong { to, via: None, packet: everyone, largest: 28 };
    assert_eq!(next(&mut side).await, expected);
}

#[tokio::test]
async fn an_ipv4_fragment_too_long_for_the_ports_frame_is_refused_and_ends_the_rest() {
    let (mut side, recorder) = side().await;
    recorder.refuses_longer_than(28);
    let (to, via) = (Destination::Station(ham("W1AW")), Ipv4Addr::new(44, 0, 0, 3));
    side.send_fragments(to, Some(via), ipv4(via), vec![ipv4(via), ipv4(via)]);
    assert_eq!(next(&mut side).await, Heard::Refused(Refused::TooLong));
    assert_eq!(recorder.sent().len(), 1);
}

#[tokio::test]
async fn an_unacknowledged_ipv4_fragment_is_heard_with_its_whole_packet() {
    let (mut side, recorder) = side().await;
    recorder.acknowledges(false);
    let (station, via) = (ham("W1AW"), Ipv4Addr::new(44, 0, 0, 3));
    let fragment = Bytes::from_static(&[0x45]);
    side.send_fragments(Destination::Station(station), Some(via), ipv4(via), vec![fragment]);
    let expected = Heard::Unacknowledged { to: station, via, packet: ipv4(via) };
    assert_eq!(next(&mut side).await, expected);
}

#[tokio::test]
async fn a_fragment_that_no_longer_fits_the_ports_frame_is_unsent() {
    let (mut side, recorder) = side_of::<Ipv6Addr>().await;
    side.carry_under(Under::Lowpan { room: 200 });
    recorder.refuses_longer_than(100);
    let (from, via) = (Ipv6Addr::LOCALHOST, "2001:db8::9".parse().unwrap());
    let packet = Bytes::from(crate::ip::ipv6::write(from, via, 64, 58, &[128; 600]));
    assert_eq!(side.send(ham("W1AW"), via, packet), Ok(()));
    let heard = tokio::time::timeout(Duration::from_secs(5), side.next()).await.unwrap().unwrap();
    assert_eq!(heard, Heard::Unsent);
}

#[tokio::test]
async fn an_ipv6_packet_is_refused() {
    let (side, _recorder) = side().await;
    assert_eq!(
        side.send(ham("W1AW"), Ipv4Addr::new(44, 0, 0, 3), Bytes::from_static(&[0x60, 0, 0, 0])),
        Err(Refused::NotCarried)
    );
}

#[tokio::test]
async fn a_broadcast_goes_to_all_stations_and_a_multicast_to_its_group() {
    let (side, recorder) = side().await;
    let everyone = ipv4(Ipv4Addr::new(44, 0, 0, 255));
    assert_eq!(side.broadcast(everyone.clone()), Ok(()));
    sent(&recorder, 1).await;
    let group = ipv4(Ipv4Addr::new(239, 1, 2, 3));
    assert_eq!(side.multicast(Ipv4Addr::new(239, 1, 2, 3), group.clone()), Ok(()));
    let sent = sent(&recorder, 2).await;
    assert_eq!(sent[0], packet(Destination::AllStations, None, false, everyone));
    assert_eq!(sent[1], packet(Destination::Group(Group::Ipv4([1, 2, 3])), None, false, group));
    let Some(v1::send_pkt_request::Packet::Arngll(on_air)) = &sent[1].packet else {
        panic!("an ARNGLL packet")
    };
    let wire_group = on_air.destination.as_ref().map(|to| format!("{to:?}"));
    assert!(
        wire_group.is_some_and(|to| to.contains("\\x01\\x02\\x03")),
        "{:?}",
        on_air.destination
    );
}

#[tokio::test]
async fn an_arp_request_goes_to_all_stations() {
    let (side, recorder) = side().await;
    let request = Packet {
        operation: Operation::Request,
        sender_hardware: ham("N6DRC"),
        sender: Ipv4Addr::new(44, 0, 0, 1),
        target_hardware: None,
        target: Ipv4Addr::new(44, 0, 0, 2),
    };
    side.ask(Ipv4Addr::new(44, 0, 0, 2), Ipv4Addr::new(44, 0, 0, 1));
    let arp = Bytes::from(crate::arp::encode_arngll(&request));
    assert_eq!(sent(&recorder, 1).await, vec![packet(Destination::AllStations, None, false, arp)]);
}

fn reply_to_na1ss() -> Bytes {
    let reply = Packet {
        operation: Operation::Reply,
        sender_hardware: ham("N6DRC"),
        sender: Ipv4Addr::new(44, 0, 0, 1),
        target_hardware: Some(ham("NA1SS")),
        target: Ipv4Addr::new(44, 0, 0, 2),
    };
    Bytes::from(crate::arp::encode_arngll(&reply))
}

#[tokio::test]
async fn an_arp_reply_goes_through_the_askers_relay_asking_acknowledgment() {
    let (side, recorder) = side().await;
    let asker = (Ipv4Addr::new(44, 0, 0, 2), ham("NA1SS"));
    side.answer(Ipv4Addr::new(44, 0, 0, 1), Some(asker));
    let to = Destination::Station(ham("NA1SS"));
    let expected = packet(to, Some(ham("K1RLY")), true, reply_to_na1ss());
    assert_eq!(sent(&recorder, 1).await, vec![expected]);
}

#[tokio::test]
async fn an_unacknowledged_arp_reply_is_heard_unsent() {
    let (mut side, recorder) = side().await;
    recorder.acknowledges(false);
    let asker = (Ipv4Addr::new(44, 0, 0, 2), ham("NA1SS"));
    side.answer(Ipv4Addr::new(44, 0, 0, 1), Some(asker));
    assert_eq!(next(&mut side).await, Heard::Unsent);
}

fn heard(payload: Bytes) -> arngll::wire::Received {
    arngll::wire::Received {
        port: uhf(),
        at: jiff::Timestamp::UNIX_EPOCH,
        source: ham("NA1SS"),
        destination: Destination::Station(ham("N6DRC")),
        relayed: None,
        payload,
        reception: None,
        protocol: Protocol::new(4),
    }
}

#[tokio::test]
async fn ipv4_and_arp_are_told_apart_by_the_first_nibble() {
    let (mut side, recorder) = side().await;
    let packet = ipv4(Ipv4Addr::new(44, 0, 0, 1));
    recorder.arngll_hears(0, heard(packet.clone()));
    assert_eq!(
        next(&mut side).await,
        Heard::Packet { from: ham("NA1SS"), everyone: false, packet }
    );
    let reply = Packet {
        operation: Operation::Reply,
        sender_hardware: ham("NA1SS"),
        sender: Ipv4Addr::new(44, 0, 0, 2),
        target_hardware: Some(ham("N6DRC")),
        target: Ipv4Addr::new(44, 0, 0, 1),
    };
    let arp = crate::arp::encode_arngll(&reply);
    assert_eq!(&arp[..2], &[0x22, 0x01]);
    recorder.arngll_hears(0, heard(Bytes::from(arp)));
    let payload = Bytes::from(crate::arp::encode_arngll(&reply));
    let neighbor =
        Heard::Neighbor { heard: reply.into(), from: ham("NA1SS"), everyone: false, payload };
    assert_eq!(next(&mut side).await, neighbor);
    recorder.arngll_hears(0, heard(Bytes::from_static(b"neither")));
    assert_eq!(next(&mut side).await, Heard::Unreadable);
}

#[tokio::test]
async fn the_groups_are_replaced_keeping_all_hosts() {
    let (side, recorder) = side().await;
    side.set_groups([Ipv4Addr::new(224, 0, 0, 251)]).await;
    let groups = recorder.groups_set();
    let expected: Vec<v1::arngll::Group> =
        [Group::Ipv4([0, 0, 1]), Group::Ipv4([0, 0, 251])].into_iter().map(Into::into).collect();
    assert_eq!(groups[0].groups, expected);
}

const HOSTS: [Ipv4Addr; 2] = [Ipv4Addr::new(44, 0, 0, 1), Ipv4Addr::new(44, 0, 0, 2)];
const HOSTS6: [Ipv6Addr; 2] =
    [Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 1), Ipv6Addr::new(0xFE80, 0, 0, 0, 0, 0, 0, 2)];

fn is_from_a_payload<V>(heard: &Heard<V>) -> bool {
    matches!(heard, Heard::Packet { .. } | Heard::Neighbor { .. } | Heard::Unreadable)
}

fn on_air() -> impl Strategy<Value = Bytes> {
    let (_, arp) = Ipv4Addr::ask(ham("NA1SS"), HOSTS[0], HOSTS[1]);
    let (_, solicitation) = Ipv6Addr::ask(ham("NA1SS"), HOSTS6[0], HOSTS6[1]);
    let written = prop::sample::select(vec![Bytes::new(), arp, solicitation, ipv4(HOSTS[0])]);
    let changes = proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..4);
    let rest = proptest::collection::vec(any::<u8>(), 0..8);
    (written, changes, rest).prop_map(|(written, changes, rest)| {
        let mut octets = [&written[..], &rest].concat();
        for (index, octet) in changes {
            if !octets.is_empty() {
                *index.get_mut(&mut octets) = octet;
            }
        }
        Bytes::from(octets)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_payload_is_a_packet_a_neighbors_message_or_unreadable(payload in on_air()) {
        prop_assert!(is_from_a_payload(&Ipv4Addr::read(heard(payload.clone()))));
        prop_assert!(is_from_a_payload(&Ipv6Addr::read(heard(payload.clone()))));
        let compressed = arngll::wire::Received { protocol: Protocol::new(LOWPAN), ..heard(payload.clone()) };
        prop_assert_eq!(
            Ipv6Addr::read(compressed),
            Heard::Compressed {
                source: ham("NA1SS"),
                destination: Destination::Station(ham("N6DRC")),
                frame: payload,
            }
        );
    }
}
