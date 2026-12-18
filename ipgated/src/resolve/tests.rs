// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

use bytes::Bytes;
use proptest::prelude::*;
use urf::types::arp::{Operation, Packet};
use urf::types::station;
use urf::types::station::testing::id;

use super::*;

const HERE: Ipv4Addr = Ipv4Addr::new(44, 0, 0, 1);
const W1AW_AT: Ipv4Addr = Ipv4Addr::new(44, 0, 0, 9);
const OURS: &[Ipv4Addr] = &[HERE];

fn resolve() -> Resolve<station::Id> {
    Resolve::new(id("KZ2X-7"), BTreeMap::from([(Ipv4Addr::new(44, 0, 0, 7), id("K1ABC-4"))]))
}

fn packet(to: Ipv4Addr) -> Bytes {
    let mut bytes = vec![0x45, 0, 0, 0x1D, 0, 1, 0, 0, 0x40, 0x11, 0, 0, 44, 0, 0, 1];
    bytes.extend_from_slice(&to.octets());
    bytes.extend_from_slice(&[0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00, b'x']);
    Bytes::from(bytes)
}

fn request_for(target: Ipv4Addr) -> Action<station::Id> {
    Action::Ask(Packet {
        operation: Operation::Request,
        sender_hardware: id("KZ2X-7"),
        sender: HERE,
        target_hardware: None,
        target,
    })
}

fn reply_from_w1aw() -> Packet {
    Packet {
        operation: Operation::Reply,
        sender_hardware: id("W1AW-5"),
        sender: W1AW_AT,
        target_hardware: Some(id("KZ2X-7")),
        target: HERE,
    }
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[test]
fn a_packet_for_an_unknown_address_asks_and_waits() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    assert_eq!(resolve.packet(t0, OURS, W1AW_AT, packet(W1AW_AT)), vec![request_for(W1AW_AT)]);
    assert_eq!(resolve.deadline(), Some(t0 + secs(5)));
}

#[test]
fn the_reply_sends_the_packet_that_waited() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    resolve.packet(t0, OURS, W1AW_AT, packet(W1AW_AT));
    assert_eq!(
        resolve.heard(t0 + secs(1), OURS, reply_from_w1aw()),
        vec![Action::Send { to: id("W1AW-5"), via: W1AW_AT, packet: packet(W1AW_AT) }]
    );
    assert_eq!(
        resolve.packet(t0 + secs(2), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![Action::Send { to: id("W1AW-5"), via: W1AW_AT, packet: packet(W1AW_AT) }]
    );
}

#[test]
fn a_later_packet_replaces_the_one_waiting() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    let first = packet(W1AW_AT);
    let mut later = packet(W1AW_AT).to_vec();
    later[28] = b'y';
    let later = Bytes::from(later);
    resolve.packet(t0, OURS, W1AW_AT, first);
    assert_eq!(resolve.packet(t0 + secs(1), OURS, W1AW_AT, later.clone()), vec![]);
    assert_eq!(
        resolve.heard(t0 + secs(2), OURS, reply_from_w1aw()),
        vec![Action::Send { to: id("W1AW-5"), via: W1AW_AT, packet: later }]
    );
}

#[test]
fn three_requests_five_seconds_apart_then_host_unreachable() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    let waiting = packet(W1AW_AT);
    assert_eq!(resolve.packet(t0, OURS, W1AW_AT, waiting.clone()), vec![request_for(W1AW_AT)]);
    assert_eq!(resolve.tick(t0 + secs(4), OURS), vec![]);
    assert_eq!(resolve.tick(t0 + secs(5), OURS), vec![request_for(W1AW_AT)]);
    assert_eq!(resolve.tick(t0 + secs(10), OURS), vec![request_for(W1AW_AT)]);
    let unreachable = urf::codec::ip::host_unreachable(W1AW_AT, &waiting).unwrap();
    assert_eq!(resolve.tick(t0 + secs(15), OURS), vec![Action::Write(unreachable.clone())]);
    assert_eq!(
        resolve.packet(t0 + secs(40), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![Action::Write(unreachable)]
    );
    assert_eq!(
        resolve.packet(t0 + secs(75), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![request_for(W1AW_AT)]
    );
}

#[test]
fn an_entry_used_twenty_minutes_after_it_was_learned_is_asked_again_and_still_used() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    resolve.packet(t0, OURS, W1AW_AT, packet(W1AW_AT));
    resolve.heard(t0, OURS, reply_from_w1aw());
    let send = Action::Send { to: id("W1AW-5"), via: W1AW_AT, packet: packet(W1AW_AT) };
    assert_eq!(resolve.packet(t0 + secs(1199), OURS, W1AW_AT, packet(W1AW_AT)), vec![send.clone()]);
    assert_eq!(
        resolve.packet(t0 + secs(1200), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![send, request_for(W1AW_AT)]
    );
}

#[test]
fn a_stale_entry_is_asked_once_every_five_seconds_however_often_it_is_used() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    resolve.packet(t0, OURS, W1AW_AT, packet(W1AW_AT));
    resolve.heard(t0, OURS, reply_from_w1aw());
    let send = Action::Send { to: id("W1AW-5"), via: W1AW_AT, packet: packet(W1AW_AT) };
    let used = |resolve: &mut Resolve<station::Id>, at| {
        resolve.packet(t0 + at, OURS, W1AW_AT, packet(W1AW_AT))
    };
    assert_eq!(used(&mut resolve, secs(1200)), vec![send.clone(), request_for(W1AW_AT)]);
    assert_eq!(used(&mut resolve, secs(1204)), vec![send.clone()]);
    assert_eq!(used(&mut resolve, secs(1205)), vec![send, request_for(W1AW_AT)]);
}

#[test]
fn forgetting_what_waits_keeps_the_table() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    resolve.heard(t0, OURS, reply_from_w1aw());
    resolve.packet(t0, OURS, Ipv4Addr::new(44, 0, 0, 8), packet(Ipv4Addr::new(44, 0, 0, 8)));
    resolve.forget_waiting();
    assert_eq!(resolve.waiting(), 0);
    assert_eq!(resolve.deadline(), None);
    assert_eq!(
        resolve.packet(t0 + secs(1), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![Action::Send { to: id("W1AW-5"), via: W1AW_AT, packet: packet(W1AW_AT) }]
    );
}

#[test]
fn a_fixed_entry_is_never_asked() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    let k1abc_at = Ipv4Addr::new(44, 0, 0, 7);
    let send = Action::Send { to: id("K1ABC-4"), via: k1abc_at, packet: packet(k1abc_at) };
    assert_eq!(resolve.packet(t0, OURS, k1abc_at, packet(k1abc_at)), vec![send.clone()]);
    assert_eq!(resolve.packet(t0 + secs(7200), OURS, k1abc_at, packet(k1abc_at)), vec![send]);
}

#[test]
fn a_request_for_the_devices_address_is_answered_and_one_for_another_is_not() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    let asking = |target| Packet {
        operation: Operation::Request,
        sender_hardware: id("W1AW-5"),
        sender: W1AW_AT,
        target_hardware: None,
        target,
    };
    let answer = Action::Answer {
        to: id("W1AW-5"),
        arp: Packet {
            operation: Operation::Reply,
            sender_hardware: id("KZ2X-7"),
            sender: HERE,
            target_hardware: Some(id("W1AW-5")),
            target: W1AW_AT,
        },
    };
    assert_eq!(resolve.heard(t0, OURS, asking(HERE)), vec![answer]);
    assert_eq!(resolve.heard(t0, OURS, asking(Ipv4Addr::new(44, 0, 0, 2))), vec![]);
}

#[test]
fn a_request_heard_refreshes_its_senders_entry() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    let asking = Packet {
        operation: Operation::Request,
        sender_hardware: id("W1AW-5"),
        sender: W1AW_AT,
        target_hardware: None,
        target: Ipv4Addr::new(44, 0, 0, 2),
    };
    resolve.heard(t0, OURS, asking);
    assert_eq!(
        resolve.packet(t0 + secs(1), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![Action::Send { to: id("W1AW-5"), via: W1AW_AT, packet: packet(W1AW_AT) }]
    );
}

#[derive(Debug, Clone)]
enum Happening {
    Packet(u8, u8),
    Heard(u8, bool),
    Tick,
}

fn happening() -> impl Strategy<Value = (u64, Happening)> {
    let what = prop_oneof![
        (1..4u8, any::<u8>()).prop_map(|(to, mark)| Happening::Packet(to, mark)),
        (1..4u8, any::<bool>()).prop_map(|(from, reply)| Happening::Heard(from, reply)),
        Just(Happening::Tick),
    ];
    (0..30_000u64, what)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn at_most_one_packet_waits_for_an_address(steps in proptest::collection::vec(happening(), 0..40)) {
        let (mut resolve, mut now) = (resolve(), Instant::now());
        let at = |n: u8| Ipv4Addr::new(44, 0, 0, 10 + n);
        for (gap, step) in steps {
            now += Duration::from_millis(gap);
            match step {
                Happening::Packet(to, mark) => {
                    let mut bytes = packet(at(to)).to_vec();
                    bytes[28] = mark;
                    resolve.packet(now, OURS, at(to), Bytes::from(bytes));
                }
                Happening::Heard(from, reply) => {
                    let operation = if reply { Operation::Reply } else { Operation::Request };
                    let heard = Packet {
                        operation,
                        sender_hardware: id("W1AW-5"),
                        sender: at(from),
                        target_hardware: None,
                        target: HERE,
                    };
                    resolve.heard(now, OURS, heard);
                }
                Happening::Tick => {
                    resolve.tick(now, OURS);
                }
            }
            prop_assert!(resolve.waiting() <= 3);
        }
    }
}

#[test]
fn an_unacknowledged_station_is_unreachable_for_a_minute_fixed_or_learned() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    let fixed = Ipv4Addr::new(44, 0, 0, 7);
    resolve.heard(t0, OURS, reply_from_w1aw());
    resolve.unacknowledged(t0, id("W1AW-5"));
    resolve.unacknowledged(t0, id("K1ABC-4"));
    let unreachable =
        |to| Action::Write(urf::codec::ip::host_unreachable(to, &packet(to)).unwrap());
    assert_eq!(
        resolve.packet(t0 + secs(30), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![unreachable(W1AW_AT)]
    );
    assert_eq!(resolve.packet(t0 + secs(30), OURS, fixed, packet(fixed)), vec![unreachable(fixed)]);
    assert_eq!(
        resolve.packet(t0 + secs(61), OURS, fixed, packet(fixed)),
        vec![Action::Send { to: id("K1ABC-4"), via: fixed, packet: packet(fixed) }]
    );
    assert_eq!(
        resolve.packet(t0 + secs(61), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![request_for(W1AW_AT)]
    );
}

#[test]
fn a_table_over_arngll_asks_with_its_own_address() {
    let ham = |text| urf::types::arngll::Address::parse(text).unwrap();
    let mut resolve = Resolve::new(ham("N6DRC"), BTreeMap::new());
    let asked = resolve.packet(Instant::now(), OURS, W1AW_AT, packet(W1AW_AT));
    let request = Packet {
        operation: Operation::Request,
        sender_hardware: ham("N6DRC"),
        sender: HERE,
        target_hardware: None,
        target: W1AW_AT,
    };
    assert_eq!(asked, vec![Action::Ask(request)]);
}

#[test]
fn a_packet_through_a_gateway_that_never_answers_is_unreachable_from_the_gateway() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    let far = Ipv4Addr::new(44, 1, 2, 3);
    resolve.packet(t0, OURS, W1AW_AT, packet(far));
    resolve.tick(t0 + secs(5), OURS);
    resolve.tick(t0 + secs(10), OURS);
    let unreachable = urf::codec::ip::host_unreachable(W1AW_AT, &packet(far)).unwrap();
    assert_eq!(resolve.tick(t0 + secs(15), OURS), vec![Action::Write(unreachable.clone())]);
    assert_eq!(&unreachable[12..20], &[44, 0, 0, 9, 44, 0, 0, 1]);
}

fn arngll(callsign: &str) -> urf::types::arngll::Address {
    urf::types::arngll::Address::parse(callsign).unwrap()
}

#[test]
fn a_link_local_address_is_made_of_an_arnce_identifier_and_read_back() {
    let n6drc = arngll("N6DRC");
    let at: Ipv6Addr = "fe80::5c:acff:fe70:f800".parse().unwrap();
    assert_eq!(link_local(n6drc.ham_addr().eui64().unwrap()), at);
    assert_eq!(station_at(at), Some(n6drc));
    let long = arngll("VI2BMARC50-1");
    let at: Ipv6Addr = "fe80::b88b:50e:8971:18ae".parse().unwrap();
    assert_eq!(link_local(long.ham_addr().eui64().unwrap()), at);
    assert_eq!(station_at(at), Some(long));
}

#[test]
fn only_a_link_local_address_with_an_arnce_identifier_names_a_station() {
    assert_eq!(station_at("fe80::1".parse().unwrap()), None);
    assert_eq!(station_at("2001:db8::5c:acff:fe70:f800".parse().unwrap()), None);
    assert_eq!(station_at("fe80::25c:acff:fe70:f800".parse().unwrap()), None);
    assert_eq!(station_at("fe80:0:0:1:5c:acff:fe70:f800".parse().unwrap()), None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_station_reads_back_from_its_link_local_address(
        callsign in "[A-Z0-9/-]{1,11}|[A-Z0-9/-]{11}[1-4]",
    ) {
        let address = arngll(&callsign);
        let at = link_local(address.ham_addr().eui64().unwrap());
        prop_assert_eq!(at.segments()[..4].to_vec(), vec![0xFE80, 0, 0, 0]);
        prop_assert_eq!(station_at(at), Some(address));
    }
}
