// SPDX-License-Identifier: ISC

use std::sync::Arc;

use bytes::Bytes;
use crossbeam_channel::Receiver;
use protocol::arngll::NetworkId;
use protocol::arngll::hello::HelloTime;
use protocol::arngll::security;
use urf::arngll::testing::ham;
use urf::ax25::codec::Frame;
use urf::packet::link;
use urf::station::testing::id;
use urf_protocol::ax25::Pid;

use super::*;
use crate::config::ArngllSecurity;
use crate::neighbor::tests::logged;
use crate::port::Answers;

const VHF: port::Num = port::num(1);
const UHF: port::Num = port::num(2);

const MINUTE: Duration = Duration::from_secs(60);
const SECOND: Duration = Duration::from_secs(1);

const TREE: SpanningTree = SpanningTree { hello: HelloTime::MINUTE, priority: 128 };

struct Station {
    handle: Handle,
    leaving: BTreeMap<port::Num, Receiver<Leaving>>,
    now: Instant,
}

impl Station {
    fn with(tree: Option<SpanningTree>, changed: impl Fn(Mac) -> Mac) -> Self {
        let mut leaving = BTreeMap::new();
        let mut port = |num, name| {
            let (tx, rx) = crossbeam_channel::unbounded();
            leaving.insert(num, rx);
            let mac = Mac::station_for_tests(name, "NJ7P", tx).with_switch("lan");
            (num, Arc::new(changed(mac)))
        };
        let ports = BTreeMap::from([port(VHF, "vhf"), port(UHF, "uhf")]);
        let (handle, _) = Handle::new(Arc::new(ports), id("NJ7P"));
        let trees = tree.map(|tree| (SwitchName::from("lan"), tree)).into_iter().collect();
        Self { handle: handle.with_spanning_trees(&trees), leaving, now: Instant::now() }
    }

    fn starting() -> Self {
        Self::with(Some(TREE), |mac| mac)
    }

    fn taking_part() -> Self {
        let mut station = Self::starting();
        station.say_hellos();
        station.hello_times(6);
        station
    }

    fn hears(&self, port: port::Num, raw: &[u8]) {
        self.handle.route_frame_at(port, raw, None, self.now);
    }

    fn leaving(&self) -> Vec<(port::Num, Leaving)> {
        self.leaving
            .iter()
            .flat_map(|(&port, leaving)| leaving.try_iter().map(move |sent| (port, sent)))
            .collect()
    }

    fn sent(&self) -> Vec<(port::Num, Bytes)> {
        self.leaving().into_iter().map(|(port, sent)| (port, sent.frame)).collect()
    }

    fn sent_after_hearing(&self, port: port::Num, raw: &[u8]) -> Vec<(port::Num, Bytes)> {
        self.hears(port, raw);
        self.sent()
    }

    fn say_hellos(&self) {
        self.say_hellos_that_go_out_on(&[VHF, UHF]);
    }

    fn say_hellos_that_go_out_on(&self, ports: &[port::Num]) {
        self.handle.say_due_hellos(VHF, self.now);
        for (port, hello) in self.leaving() {
            let Waits::HelloUntil { went_out, .. } = hello.waits else {
                panic!("not a hello: {hello:?}");
            };
            if ports.contains(&port) {
                went_out.tell();
            }
        }
    }

    fn hello_times(&mut self, count: usize) {
        for _ in 0..count {
            self.now += MINUTE;
            self.say_hellos();
        }
    }

    fn crosses(&self) -> [bool; 2] {
        [VHF, UHF].map(|from| !self.sent_after_hearing(from, &cq()).is_empty())
    }
}

fn data(dst: &str, src: &str) -> Vec<u8> {
    FrameInfo::data(ham(dst), ham(src), None).to_vec(b"hello")
}

fn cq() -> Vec<u8> {
    FrameInfo::data(HamAddr::BROADCAST, ham("N7LEM"), None).to_vec(b"hello")
}

fn command_to_all(from: &str) -> FrameInfo {
    FrameInfo::data(HamAddr::BROADCAST, ham(from), None)
        .as_type(FrameType::MacCommand)
        .on_network(NetworkId::default())
}

fn hello_payload(from: &str, port: u16) -> Vec<u8> {
    MacCommand::Hello(Hello {
        root: Identity { priority: 128, address: Address::parse(from).unwrap() },
        switches_to_root: 0,
        priority: 128,
        port,
        hello_time: HelloTime::MINUTE,
    })
    .encode()
}

fn hello(from: &str, port: u16) -> Vec<u8> {
    command_to_all(from).to_vec(&hello_payload(from, port))
}

fn on(port: port::Num, raw: &[u8]) -> Vec<(port::Num, Bytes)> {
    vec![(port, Bytes::copy_from_slice(raw))]
}

#[test]
fn a_switch_whose_tree_is_off_says_no_hello_and_sends_one_on_as_any_frame_for_every_station() {
    let station = Station::with(None, |mac| mac);
    assert_eq!(station.handle.until_hellos(VHF, station.now), None);
    station.handle.say_due_hellos(VHF, station.now + 60 * MINUTE);
    assert_eq!(station.sent(), []);

    let better = hello("K1AAA", 1);
    assert_eq!(station.sent_after_hearing(VHF, &better), on(UHF, &better));
    assert_eq!(station.sent_after_hearing(UHF, &better), on(VHF, &better));
    assert_eq!(station.sent_after_hearing(VHF, &cq()), on(UHF, &cq()));

    station.hears(VHF, &cq());
    let sent = station.leaving();
    assert!(matches!(sent[0].1.waits, Waits::AsLongAsItTakes));
}

#[test]
fn a_switch_whose_tree_is_off_remembers_a_station_for_an_hour() {
    let mut station = Station::with(None, |mac| mac);
    station.hears(VHF, &data("NJ7P", "KZ2X"));
    let raw = data("KZ2X", "N7LEM");
    station.now += 60 * MINUTE - SECOND;
    assert_eq!(station.sent_after_hearing(VHF, &raw), []);
    station.now += SECOND;
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(UHF, &raw));
}

#[test]
fn a_hello_goes_out_on_each_port_from_the_stations_address_to_every_station() {
    let station = Station::starting();
    assert_eq!(station.handle.until_hellos(VHF, station.now), Some(Duration::ZERO));
    station.handle.say_due_hellos(VHF, station.now);
    let mut octets = vec![
        0x31, 0x40, 0x00, 0x00, 0xFF, 0xFF, 0x59, 0x32, 0x64, 0x00, 128, 128, 0x59, 0x32, 0x64, 0,
        0, 0, 0, 0, 0, 128, 0, 1, 0, 60,
    ];
    let on_vhf = Bytes::from(octets.clone());
    octets[23] = 2;
    let sent = station.leaving();
    let framing = |leaving: &Leaving| leaving.mode.map(|mode| mode.framing);
    assert!(sent.iter().all(|(_, hello)| framing(hello) == Some(link::Framing::Hdlc)));
    let sent: Vec<_> = sent.into_iter().map(|(port, hello)| (port, hello.frame)).collect();
    assert_eq!(sent, [(VHF, on_vhf), (UHF, octets.into())]);
}

#[test]
fn hellos_go_out_once_in_each_hello_time_whichever_port_asks() {
    let station = Station::starting();
    let said_at = |port, now| {
        station.handle.say_due_hellos(port, now);
        station.sent().len()
    };
    assert_eq!(said_at(VHF, station.now), 2);
    assert_eq!(said_at(UHF, station.now), 0);
    assert_eq!(said_at(UHF, station.now + MINUTE - SECOND), 0);
    assert_eq!(station.handle.until_hellos(UHF, station.now + MINUTE - SECOND), Some(SECOND));
    assert_eq!(said_at(UHF, station.now + MINUTE), 2);
    assert_eq!(said_at(VHF, station.now + MINUTE), 0);
}

#[test]
fn a_hello_waits_for_its_channel_until_the_next_is_due() {
    let station = Station::starting();
    station.handle.say_due_hellos(VHF, station.now);
    for (_, hello) in station.leaving() {
        assert_eq!(hello.waits.dropped_at(station.now + MINUTE - SECOND), None);
        assert_eq!(hello.waits.dropped_at(station.now + MINUTE), Some("hello_too_late"));
    }
}

#[test]
fn frames_cross_only_after_the_wait() {
    let mut station = Station::starting();
    assert_eq!(station.crosses(), [false, false]);
    station.say_hellos();
    station.hello_times(5);
    assert_eq!(station.crosses(), [false, false]);
    station.hello_times(1);
    assert_eq!(station.crosses(), [true, true]);
}

#[test]
fn a_better_hello_on_both_ports_blocks_one_and_frames_stop_crossing_at_once() {
    let station = Station::taking_part();
    station.hears(VHF, &hello("K1AAA", 1));
    assert_eq!(station.crosses(), [true, true]);
    station.hears(UHF, &hello("K1AAA", 2));
    assert_eq!(station.crosses(), [false, false]);
}

#[test]
fn a_hello_is_not_sent_on_and_any_other_frame_for_every_station_is() {
    let station = Station::taking_part();
    assert_eq!(station.sent_after_hearing(VHF, &hello("W1AW", 1)), []);
    let request =
        command_to_all("W1AW").to_vec(&MacCommand::BeaconRequest { nonce: None }.encode());
    assert_eq!(station.sent_after_hearing(VHF, &request), on(UHF, &request));
}

#[test]
fn command_128_that_is_not_a_hello_is_dropped() {
    let station = Station::taking_part();
    let short = command_to_all("K1AAA").to_vec(&hello_payload("K1AAA", 1)[..15]);
    assert_eq!(station.sent_after_hearing(VHF, &short), []);
    assert_eq!(station.sent_after_hearing(UHF, &short), []);
    assert_eq!(station.crosses(), [true, true]);
}

#[test]
fn a_hello_of_another_network_is_neither_taken_nor_sent_on() {
    let station = Station::taking_part();
    let elsewhere = command_to_all("K1AAA").on_network(NetworkId::new(7));
    for (port, number) in [(VHF, 1), (UHF, 2)] {
        let foreign = elsewhere.to_vec(&hello_payload("K1AAA", number));
        assert_eq!(station.sent_after_hearing(port, &foreign), []);
    }
    assert_eq!(station.crosses(), [true, true]);
}

#[test]
fn this_stations_own_frame_leaves_by_a_blocked_port() {
    let station = Station::taking_part();
    station.hears(VHF, &hello("K1AAA", 1));
    station.hears(UHF, &hello("K1AAA", 2));
    assert_eq!(station.crosses(), [false, false]);
    let ours = Bytes::from(data("KZ2X", "NJ7P"));
    station.handle.transmit_arngll(UHF, ours.clone(), None, Framing::Hdlc);
    let sent = station.leaving();
    assert_eq!((sent[0].0, &sent[0].1.frame), (UHF, &ours));
    assert!(matches!(sent[0].1.waits, Waits::AsLongAsItTakes));
}

#[test]
fn a_frame_sent_on_waits_for_its_channel_one_hello_time_at_most() {
    let station = Station::taking_part();
    station.hears(VHF, &cq());
    let ui = Frame::ui(id("KZ2X"), id("N7LEM"), &[], Pid::NoLayer3, b"hello");
    station.hears(VHF, &ui.encode());
    let mut through = ui;
    through.along(&[(id("NJ7P"), false)]);
    station.hears(VHF, &through.encode());

    let sent = station.leaving();
    let ports: Vec<_> = sent.iter().map(|&(port, _)| port).collect();
    assert_eq!(ports, [VHF, UHF, UHF, UHF]);
    for (_, frame) in sent {
        assert_eq!(frame.waits.dropped_at(station.now + MINUTE), None);
        let late = station.now + MINUTE + SECOND;
        assert_eq!(frame.waits.dropped_at(late), Some("switched_too_late"));
    }
}

#[test]
fn a_frame_is_digipeated_only_when_its_port_takes_part() {
    let mut through = Frame::ui(id("KZ2X"), id("N7LEM"), &[], Pid::NoLayer3, b"hello");
    through.along(&[(id("NJ7P"), false)]);
    let waiting = Station::starting();
    assert_eq!(waiting.sent_after_hearing(VHF, &through.encode()), []);
    let station = Station::taking_part();
    assert_eq!(station.sent_after_hearing(VHF, &through.encode()).len(), 2);
}

#[test]
fn a_port_whose_hello_does_not_go_out_three_times_in_a_row_stops_taking_part() {
    let mut station = Station::taking_part();
    let mut hellos_missed_on_uhf = |count| {
        for _ in 0..count {
            station.now += MINUTE;
            station.say_hellos_that_go_out_on(&[VHF]);
        }
        station.crosses()
    };
    assert_eq!(hellos_missed_on_uhf(3), [true, true]);
    assert_eq!(hellos_missed_on_uhf(1), [false, false]);
    station.hello_times(1);
    assert_eq!(station.crosses(), [false, false]);
    station.hello_times(6);
    assert_eq!(station.crosses(), [true, true]);
}

#[test]
fn a_switch_whose_tree_is_on_forgets_a_station_after_the_wait() {
    let mut station = Station::taking_part();
    station.hears(VHF, &data("NJ7P", "KZ2X"));
    let raw = data("KZ2X", "N7LEM");
    station.hello_times(4);
    station.now += MINUTE - SECOND;
    assert_eq!(station.sent_after_hearing(VHF, &raw), []);
    station.now += SECOND;
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(UHF, &raw));
}

#[test]
fn a_hello_teaches_nothing() {
    let station = Station::taking_part();
    station.hears(VHF, &hello("W1AW", 1));
    let raw = data("W1AW", "N7LEM");
    assert_eq!(station.sent_after_hearing(VHF, &raw), on(UHF, &raw));
}

#[test]
fn the_next_hellos_are_due_by_the_roots_hello_time() {
    let mut station = Station::starting();
    station.say_hellos();
    let from_the_root = |seconds| {
        let hello_time = HelloTime::of(Duration::from_secs(seconds)).unwrap();
        let root = Identity { priority: 128, address: Address::parse("K1AAA").unwrap() };
        let hello = Hello { root, switches_to_root: 0, priority: 128, port: 1, hello_time };
        command_to_all("K1AAA").to_vec(&MacCommand::Hello(hello).encode())
    };
    station.hears(VHF, &from_the_root(90));
    let until = |station: &Station| station.handle.until_hellos(VHF, station.now);
    assert_eq!(until(&station), Some(90 * SECOND));
    station.now += 20 * SECOND;
    station.hears(VHF, &from_the_root(30));
    assert_eq!(until(&station), Some(10 * SECOND));
}

#[test]
fn a_station_with_no_arngll_address_says_no_hello_and_no_port_of_its_switch_takes_part() {
    let unnamed = |mac: Mac| {
        mac.answer(Answers { address: Some(id("NJ7P")), ..Answers::default() });
        mac
    };
    let mut station = Station::with(Some(TREE), unnamed);
    assert_eq!(station.handle.until_hellos(VHF, station.now), None);
    station.hello_times(7);
    assert_eq!(station.crosses(), [false, false]);
}

#[test]
fn a_station_whose_address_changes_starts_its_tree_over() {
    let mut station = Station::taking_part();
    for port in [VHF, UHF] {
        let hamaddr = Some(ham("NJ7P-1"));
        station.handle.answer_on(port, Answers { hamaddr, ..Answers::default() });
    }
    assert_eq!(station.handle.until_hellos(VHF, station.now), Some(Duration::ZERO));
    station.say_hellos();
    assert_eq!(station.crosses(), [false, false]);
    station.hello_times(6);
    assert_eq!(station.crosses(), [true, true]);
}

#[test]
fn a_line_is_logged_when_a_port_or_the_root_changes_and_none_when_nothing_does() {
    let mut station = Station::starting();
    let say = |station: &Station| logged(|| station.say_hellos());
    assert_eq!(
        say(&station),
        " INFO spanning tree has a new root switch=lan root=NJ7P priority=128\n \
          INFO port is open and waits to take part switch=lan port=vhf root=NJ7P\n \
          INFO port is open and waits to take part switch=lan port=uhf root=NJ7P\n"
    );
    station.now += MINUTE;
    assert_eq!(say(&station), "");
    station.hello_times(4);
    station.now += MINUTE;
    assert_eq!(
        say(&station),
        " INFO port takes part switch=lan port=vhf root=NJ7P\n \
          INFO port takes part switch=lan port=uhf root=NJ7P\n"
    );
    station.hears(VHF, &hello("K1AAA", 1));
    assert_eq!(
        logged(|| station.hears(UHF, &hello("K1AAA", 2))),
        " INFO port is blocked switch=lan port=uhf root=K1AAA\n"
    );
}

fn secured(mac: Mac, counters: &std::path::Path) -> Mac {
    let key = security::Key::new(*b"the index key #1");
    let security = ArngllSecurity::keyless(counters.join(mac.name().to_string()))
        .sending_by(1, key.clone())
        .indexing(1, key);
    mac.with_security(security)
}

#[test]
fn a_hello_is_sealed_on_a_secured_port_and_one_that_does_not_open_is_sent_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut station = Station::with(Some(TREE), |mac| secured(mac, dir.path()));
    station.handle.say_due_hellos(VHF, station.now);
    let hellos = station.sent();
    let key = security::Key::new(*b"the index key #1");
    let (_, payload) = security::open(&key, &hellos[0].1).unwrap();
    assert!(matches!(MacCommand::parse(&payload), Ok(MacCommand::Hello(hello)) if hello.port == 1));

    station.hello_times(6);
    let unsecured = hello("K1AAA", 1);
    assert_eq!(station.sent_after_hearing(VHF, &unsecured), on(UHF, &unsecured));
}

#[test]
fn a_hello_whose_senders_counter_is_not_known_is_neither_taken_nor_sent_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut station = Station::with(Some(TREE), |mac| secured(mac, dir.path()));
    station.say_hellos();
    station.hello_times(6);

    let (tx, _rx) = crossbeam_channel::unbounded();
    let other = secured(Mac::station_for_tests("other", "K1AAA", tx), dir.path());
    let sealed = other.arngll_frame(&command_to_all("K1AAA"), &hello_payload("K1AAA", 2)).unwrap();
    let sent = station.sent_after_hearing(UHF, &sealed);
    let [(UHF, asking)] = &sent[..] else {
        panic!("not one frame on the port the hello was heard on: {sent:?}");
    };
    let (info, payload) = FrameInfo::parse(asking).unwrap();
    assert_eq!(info.dst(), ham("K1AAA"));
    assert!(matches!(MacCommand::parse(payload), Ok(MacCommand::BeaconRequest { .. })));
    assert_eq!(station.crosses(), [true, true]);
}
