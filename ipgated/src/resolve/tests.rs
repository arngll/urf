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

fn resolve() -> Resolve<Ipv4Addr, station::Id> {
    Resolve::new(BTreeMap::from([(Ipv4Addr::new(44, 0, 0, 7), id("K1ABC-4"))]))
}

fn packet(to: Ipv4Addr) -> Bytes {
    let mut bytes = vec![0x45, 0, 0, 0x1D, 0, 1, 0, 0, 0x40, 0x11, 0, 0, 44, 0, 0, 1];
    bytes.extend_from_slice(&to.octets());
    bytes.extend_from_slice(&[0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00, b'x']);
    Bytes::from(bytes)
}

fn request_for(target: Ipv4Addr) -> Action<Ipv4Addr, station::Id> {
    Action::Ask { target, from: HERE }
}

fn reply_from_w1aw() -> Heard<Ipv4Addr, station::Id> {
    Heard { sender: Some(W1AW_AT), station: id("W1AW-5"), asking: None }
}

fn w1aw_asking(target: Ipv4Addr) -> Heard<Ipv4Addr, station::Id> {
    Heard { sender: Some(W1AW_AT), station: id("W1AW-5"), asking: Some(target) }
}

fn send_to_w1aw(packet: Bytes) -> Action<Ipv4Addr, station::Id> {
    Action::Send { to: id("W1AW-5"), via: W1AW_AT, packet }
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
        vec![send_to_w1aw(packet(W1AW_AT))]
    );
    assert_eq!(
        resolve.packet(t0 + secs(2), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![send_to_w1aw(packet(W1AW_AT))]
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
    assert_eq!(resolve.packet(t0 + secs(1), OURS, W1AW_AT, later.clone()), vec![Action::Drop]);
    assert_eq!(resolve.heard(t0 + secs(2), OURS, reply_from_w1aw()), vec![send_to_w1aw(later)]);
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
    assert_eq!(
        resolve.tick(t0 + secs(15), OURS),
        vec![Action::Unreachable(Some(unreachable.clone()))]
    );
    assert_eq!(
        resolve.packet(t0 + secs(40), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![Action::Unreachable(Some(unreachable))]
    );
    assert_eq!(
        resolve.packet(t0 + secs(75), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![request_for(W1AW_AT)]
    );
}

fn icmp_error(to: Ipv4Addr) -> Bytes {
    let mut bytes = packet(to).to_vec();
    bytes[9] = 1;
    bytes[20] = 3;
    Bytes::from(bytes)
}

#[test]
fn an_icmp_error_that_cannot_be_sent_is_unreachable_with_no_error_of_its_own() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    resolve.packet(t0, OURS, W1AW_AT, icmp_error(W1AW_AT));
    resolve.tick(t0 + secs(5), OURS);
    resolve.tick(t0 + secs(10), OURS);
    assert_eq!(resolve.tick(t0 + secs(15), OURS), vec![Action::Unreachable(None)]);
    assert_eq!(
        resolve.packet(t0 + secs(16), OURS, W1AW_AT, icmp_error(W1AW_AT)),
        vec![Action::Unreachable(None)]
    );
    let fixed = Ipv4Addr::new(44, 0, 0, 7);
    assert_eq!(
        resolve.unacknowledged(t0, OURS, id("K1ABC-4"), fixed, icmp_error(fixed)),
        vec![Action::Unreachable(None)]
    );
}

#[test]
fn an_unreachable_address_is_forgotten_after_its_minute() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    resolve.packet(t0, OURS, W1AW_AT, packet(W1AW_AT));
    for at in [5, 10, 15] {
        resolve.tick(t0 + secs(at), OURS);
    }
    assert_eq!(resolve.deadline(), Some(t0 + secs(75)));
    assert_eq!(resolve.tick(t0 + secs(75), OURS), vec![]);
    assert_eq!(resolve.deadline(), None);
}

#[test]
fn an_entry_used_twenty_minutes_after_it_was_learned_is_asked_again_and_still_used() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    resolve.packet(t0, OURS, W1AW_AT, packet(W1AW_AT));
    resolve.heard(t0, OURS, reply_from_w1aw());
    let send = send_to_w1aw(packet(W1AW_AT));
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
    let send = send_to_w1aw(packet(W1AW_AT));
    let used = |resolve: &mut Resolve<Ipv4Addr, station::Id>, at| {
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
    assert_eq!(resolve.forget_waiting(), vec![Action::Drop]);
    assert_eq!(resolve.waiting(), 0);
    assert_eq!(resolve.deadline(), None);
    assert_eq!(
        resolve.packet(t0 + secs(1), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![send_to_w1aw(packet(W1AW_AT))]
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
    let answer = Action::Answer { target: HERE, asker: Some((W1AW_AT, id("W1AW-5"))) };
    assert_eq!(resolve.heard(t0, OURS, w1aw_asking(HERE)), vec![answer]);
    assert_eq!(resolve.heard(t0, OURS, w1aw_asking(Ipv4Addr::new(44, 0, 0, 2))), vec![]);
}

#[test]
fn a_request_heard_refreshes_its_senders_entry() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    resolve.heard(t0, OURS, w1aw_asking(Ipv4Addr::new(44, 0, 0, 2)));
    assert_eq!(
        resolve.packet(t0 + secs(1), OURS, W1AW_AT, packet(W1AW_AT)),
        vec![send_to_w1aw(packet(W1AW_AT))]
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
                    let asking = (!reply).then_some(HERE);
                    let heard = Heard { sender: Some(at(from)), station: id("W1AW-5"), asking };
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
    let unreachable =
        |to| Action::Unreachable(Some(urf::codec::ip::host_unreachable(to, &packet(to)).unwrap()));
    assert_eq!(
        resolve.unacknowledged(t0, OURS, id("W1AW-5"), W1AW_AT, packet(W1AW_AT)),
        vec![unreachable(W1AW_AT)]
    );
    assert_eq!(
        resolve.unacknowledged(t0, OURS, id("K1ABC-4"), fixed, packet(fixed)),
        vec![unreachable(fixed)]
    );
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
fn arp_is_the_tables_asking_and_answering_in_arps_form() {
    let ham = |text| urf::types::arngll::Address::parse(text).unwrap();
    assert_eq!(
        request(ham("N6DRC"), HERE, W1AW_AT),
        Packet {
            operation: Operation::Request,
            sender_hardware: ham("N6DRC"),
            sender: HERE,
            target_hardware: None,
            target: W1AW_AT,
        }
    );
    let reply = Packet {
        operation: Operation::Reply,
        sender_hardware: id("KZ2X-7"),
        sender: HERE,
        target_hardware: Some(id("W1AW-5")),
        target: W1AW_AT,
    };
    assert_eq!(reply_to(id("KZ2X-7"), HERE, (W1AW_AT, id("W1AW-5"))), reply);
    let heard = Heard { sender: Some(HERE), station: id("KZ2X-7"), asking: None };
    assert_eq!(Heard::from(reply), heard);
    let asked = Packet { operation: Operation::Request, ..reply };
    assert_eq!(Heard::from(asked), Heard { asking: Some(W1AW_AT), ..heard });
}

#[test]
fn a_packet_through_a_gateway_that_never_answers_is_unreachable_from_the_gateway() {
    let (mut resolve, t0) = (resolve(), Instant::now());
    let far = Ipv4Addr::new(44, 1, 2, 3);
    resolve.packet(t0, OURS, W1AW_AT, packet(far));
    resolve.tick(t0 + secs(5), OURS);
    resolve.tick(t0 + secs(10), OURS);
    let unreachable = urf::codec::ip::host_unreachable(W1AW_AT, &packet(far)).unwrap();
    assert_eq!(
        resolve.tick(t0 + secs(15), OURS),
        vec![Action::Unreachable(Some(unreachable.clone()))]
    );
    assert_eq!(&unreachable[12..20], &[44, 0, 0, 9, 44, 0, 0, 1]);
}

const OURS6: &[Ipv6Addr] = &[Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, 1)];

fn global(n: u16) -> Ipv6Addr {
    Ipv6Addr::new(0x2001, 0xDB8, 0, 0, 0, 0, 0, n)
}

fn n6drc_at() -> Ipv6Addr {
    "fe80::5c:acff:fe70:f800".parse().unwrap()
}

fn packet6(to: Ipv6Addr) -> Bytes {
    Bytes::from(urf::codec::ipv6::write(OURS6[0], to, 64, 17, &[0x30, 0x39, 0, 0x35, 0, 8, 0, 0]))
}

fn neighbors() -> Resolve<Ipv6Addr, urf::types::arngll::Address> {
    Resolve::new(BTreeMap::new())
}

#[test]
fn a_global_next_hop_is_solicited_and_the_advertisement_sends_what_waited() {
    let (mut neighbors, t0) = (neighbors(), Instant::now());
    let asked = neighbors.packet(t0, OURS6, global(9), packet6(global(9)));
    assert_eq!(asked, vec![Action::Ask { target: global(9), from: OURS6[0] }]);
    let told = Heard { sender: Some(global(9)), station: arngll("W1AW"), asking: None };
    let sent = Action::Send { to: arngll("W1AW"), via: global(9), packet: packet6(global(9)) };
    assert_eq!(neighbors.heard(t0 + secs(1), OURS6, told), vec![sent]);
}

#[test]
fn a_link_local_next_hop_of_arnce_form_is_sent_to_at_once() {
    let (mut neighbors, t0) = (neighbors(), Instant::now());
    let sent = Action::Send { to: arngll("N6DRC"), via: n6drc_at(), packet: packet6(n6drc_at()) };
    assert_eq!(neighbors.packet(t0, OURS6, n6drc_at(), packet6(n6drc_at())), vec![sent]);
    assert_eq!(neighbors.waiting(), 0);
}

#[test]
fn three_unanswered_solicitations_write_address_unreachable() {
    let (mut neighbors, t0) = (neighbors(), Instant::now());
    let ask = Action::Ask { target: global(9), from: OURS6[0] };
    assert_eq!(neighbors.packet(t0, OURS6, global(9), packet6(global(9))), vec![ask.clone()]);
    assert_eq!(neighbors.tick(t0 + secs(5), OURS6), vec![ask.clone()]);
    assert_eq!(neighbors.tick(t0 + secs(10), OURS6), vec![ask]);
    let unreachable =
        urf::codec::ipv6::address_unreachable(global(9), &packet6(global(9))).unwrap();
    assert_eq!(neighbors.tick(t0 + secs(15), OURS6), vec![Action::Unreachable(Some(unreachable))]);
}

#[test]
fn a_solicitation_for_our_address_is_answered_and_one_from_nobody_answered_to_all() {
    let (mut neighbors, t0) = (neighbors(), Instant::now());
    let asking =
        Heard { sender: Some(n6drc_at()), station: arngll("N6DRC"), asking: Some(OURS6[0]) };
    let answer = Action::Answer { target: OURS6[0], asker: Some((n6drc_at(), arngll("N6DRC"))) };
    assert_eq!(neighbors.heard(t0, OURS6, asking), vec![answer]);
    let checking = Heard { sender: None, station: arngll("W1AW"), asking: Some(OURS6[0]) };
    assert_eq!(
        neighbors.heard(t0, OURS6, checking),
        vec![Action::Answer { target: OURS6[0], asker: None }]
    );
    let asked = neighbors.packet(t0, OURS6, global(9), packet6(global(9)));
    assert_eq!(asked, vec![Action::Ask { target: global(9), from: OURS6[0] }]);
}

#[test]
fn an_unacknowledged_station_read_from_its_identifier_is_solicited() {
    let (mut neighbors, t0) = (neighbors(), Instant::now());
    neighbors.packet(t0, OURS6, n6drc_at(), packet6(n6drc_at()));
    let ask = Action::Ask { target: n6drc_at(), from: OURS6[0] };
    let lost =
        neighbors.unacknowledged(t0, OURS6, arngll("N6DRC"), n6drc_at(), packet6(n6drc_at()));
    assert_eq!(lost, vec![ask]);
    let replacing = neighbors.packet(t0 + secs(1), OURS6, n6drc_at(), packet6(n6drc_at()));
    assert_eq!(replacing, vec![Action::Drop]);
    let told = Heard { sender: Some(n6drc_at()), station: arngll("N6DRC"), asking: None };
    let sent = Action::Send { to: arngll("N6DRC"), via: n6drc_at(), packet: packet6(n6drc_at()) };
    assert_eq!(neighbors.heard(t0 + secs(2), OURS6, told), vec![sent]);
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
    fn a_next_hop_read_from_its_identifier_is_sent_to_its_station(
        callsign in "[A-Z0-9/-]{1,11}|[A-Z0-9/-]{11}[1-4]",
    ) {
        let address = arngll(&callsign);
        let at = link_local(address.ham_addr().eui64().unwrap());
        let sent = Action::Send { to: address, via: at, packet: packet6(at) };
        prop_assert_eq!(neighbors().packet(Instant::now(), OURS6, at, packet6(at)), vec![sent]);
    }

    #[test]
    fn a_station_reads_back_from_its_link_local_address(
        callsign in "[A-Z0-9/-]{1,11}|[A-Z0-9/-]{11}[1-4]",
    ) {
        let address = arngll(&callsign);
        let at = link_local(address.ham_addr().eui64().unwrap());
        prop_assert_eq!(at.segments()[..4].to_vec(), vec![0xFE80, 0, 0, 0]);
        prop_assert_eq!(station_at(at), Some(address));
    }

    #[test]
    fn any_address_is_the_one_made_for_its_station_or_names_none(
        callsign in "[A-Z0-9/-]{1,11}|[A-Z0-9/-]{11}[1-4]",
        changed in proptest::option::of((any::<prop::sample::Index>(), any::<u8>())),
    ) {
        let mut octets = link_local(arngll(&callsign).ham_addr().eui64().unwrap()).octets();
        if let Some((index, octet)) = changed {
            *index.get_mut(&mut octets) = octet;
        }
        let at = Ipv6Addr::from(octets);
        if let Some(station) = station_at(at) {
            prop_assert_eq!(link_local(station.ham_addr().eui64().unwrap()), at);
        }
    }
}
