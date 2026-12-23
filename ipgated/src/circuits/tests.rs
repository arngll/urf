// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use proptest::prelude::*;
use urf::types::station;
use urf::types::station::testing::id;

use super::*;

const NEXT: Ipv4Addr = Ipv4Addr::new(44, 0, 0, 9);

fn packet(mark: u8) -> Bytes {
    let mut bytes = vec![0x45, 0, 0, 0x1D, 0, mark, 0, 0, 0x40, 0x11, 0, 0, 44, 0, 0, 1];
    bytes.extend_from_slice(&[44, 0, 0, 9]);
    bytes.extend_from_slice(&[0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00, b'x']);
    Bytes::from(bytes)
}

fn unreachable(mark: u8) -> Action<station::Id> {
    Action::Unreachable(Some(urf::codec::ip::host_unreachable(NEXT, &packet(mark)).unwrap()))
}

fn w1aw() -> station::Id {
    id("W1AW-5")
}

fn send(mark: u8) -> Action<station::Id> {
    Action::Send { to: w1aw(), packet: packet(mark) }
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[test]
fn a_packet_for_a_neighbor_with_no_circuit_connects_and_waits() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    assert_eq!(circuits.packet(t0, w1aw(), NEXT, packet(1)), vec![Action::Connect(w1aw())]);
    assert_eq!(circuits.packet(t0, w1aw(), NEXT, packet(2)), vec![Action::Drop]);
    assert_eq!(circuits.connected(t0 + secs(1), w1aw()), vec![send(2)]);
}

#[test]
fn a_packet_on_a_circuit_that_is_up_goes_on_it() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    circuits.packet(t0, w1aw(), NEXT, packet(1));
    circuits.connected(t0, w1aw());
    assert_eq!(circuits.packet(t0 + secs(1), w1aw(), NEXT, packet(2)), vec![send(2)]);
}

#[test]
fn a_failed_call_answers_what_waited_and_makes_the_neighbor_unreachable_for_a_minute() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    circuits.packet(t0, w1aw(), NEXT, packet(1));
    assert_eq!(circuits.failed(t0 + secs(3), w1aw()), vec![unreachable(1)]);
    assert_eq!(circuits.packet(t0 + secs(30), w1aw(), NEXT, packet(2)), vec![unreachable(2)]);
    assert_eq!(circuits.deadline(), Some(t0 + secs(63)));
    assert_eq!(circuits.tick(t0 + secs(63)), vec![]);
    assert_eq!(circuits.deadline(), None);
    assert_eq!(
        circuits.packet(t0 + secs(64), w1aw(), NEXT, packet(3)),
        vec![Action::Connect(w1aw())]
    );
}

#[test]
fn a_circuit_idle_five_minutes_is_disconnected_and_a_packet_meanwhile_waits_for_its_close() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    circuits.packet(t0, w1aw(), NEXT, packet(1));
    circuits.connected(t0, w1aw());
    circuits.carried(t0 + secs(60), w1aw(), 1);
    assert_eq!(circuits.deadline(), Some(t0 + secs(360)));
    assert_eq!(circuits.tick(t0 + secs(359)), vec![]);
    assert_eq!(circuits.tick(t0 + secs(360)), vec![Action::Disconnect(w1aw())]);
    assert_eq!(circuits.packet(t0 + secs(361), w1aw(), NEXT, packet(2)), vec![]);
    assert_eq!(circuits.packet(t0 + secs(361), w1aw(), NEXT, packet(3)), vec![Action::Drop]);
    assert_eq!(circuits.closed(w1aw()), vec![Action::Connect(w1aw())]);
    assert_eq!(circuits.connected(t0 + secs(362), w1aw()), vec![send(3)]);
}

#[test]
fn a_circuit_closed_by_the_far_end_is_called_again_for_the_next_packet() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    circuits.packet(t0, w1aw(), NEXT, packet(1));
    circuits.connected(t0, w1aw());
    assert_eq!(circuits.closed(w1aw()), vec![]);
    assert_eq!(circuits.deadline(), None);
    assert_eq!(circuits.packet(t0, w1aw(), NEXT, packet(2)), vec![Action::Connect(w1aw())]);
}

#[test]
fn an_icmp_error_that_cannot_be_sent_is_unreachable_with_no_error_of_its_own() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    let mut icmp_error = packet(1).to_vec();
    icmp_error[9] = 1;
    icmp_error[20] = 3;
    let icmp_error = Bytes::from(icmp_error);
    circuits.packet(t0, w1aw(), NEXT, icmp_error.clone());
    assert_eq!(circuits.failed(t0, w1aw()), vec![Action::Unreachable(None)]);
    assert_eq!(
        circuits.packet(t0 + secs(1), w1aw(), NEXT, icmp_error),
        vec![Action::Unreachable(None)]
    );
}

#[test]
fn an_answered_circuit_is_used_and_disconnected_when_idle() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    assert_eq!(circuits.answered(t0, w1aw()), Some(vec![]));
    assert_eq!(circuits.packet(t0 + secs(1), w1aw(), NEXT, packet(1)), vec![send(1)]);
    assert_eq!(circuits.tick(t0 + secs(301)), vec![Action::Disconnect(w1aw())]);
}

#[test]
fn a_circuit_that_is_only_read_is_disconnected_when_idle() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Placed), Instant::now());
    circuits.read(t0, 7);
    circuits.carried(t0 + secs(60), w1aw(), 7);
    assert_eq!(circuits.deadline(), Some(t0 + secs(360)));
    assert_eq!(circuits.tick(t0 + secs(359)), vec![]);
    assert_eq!(circuits.tick(t0 + secs(360)), vec![Action::StopReading(7)]);
    assert_eq!(circuits.deadline(), None);
}

#[test]
fn a_packet_on_a_circuit_that_is_only_read_leaves_the_sending_circuit_idle() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Placed), Instant::now());
    circuits.packet(t0, w1aw(), NEXT, packet(1));
    circuits.connected(t0, w1aw());
    circuits.read(t0, 7);
    circuits.carried(t0 + secs(60), w1aw(), 7);
    assert_eq!(circuits.tick(t0 + secs(300)), vec![Action::Disconnect(w1aw())]);
    assert_eq!(circuits.deadline(), Some(t0 + secs(360)));
}

#[test]
fn losing_the_endpoints_drops_a_packet_that_waits_for_a_circuit_to_close() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    circuits.answered(t0, w1aw());
    circuits.tick(t0 + secs(300));
    circuits.packet(t0 + secs(301), w1aw(), NEXT, packet(1));
    assert_eq!(circuits.lost(), vec![Action::Drop]);
}

#[test]
fn losing_the_endpoints_forgets_the_circuits_that_are_only_read() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Placed), Instant::now());
    circuits.read(t0, 7);
    assert_eq!(circuits.lost(), vec![]);
    assert_eq!(circuits.deadline(), None);
}

#[test]
fn an_answered_circuit_releases_what_waited_on_a_call() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    circuits.packet(t0, w1aw(), NEXT, packet(1));
    assert_eq!(circuits.answered(t0 + secs(1), w1aw()), Some(vec![send(1)]));
}

#[test]
fn an_answered_circuit_ends_a_neighbors_minute_unreachable() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    circuits.packet(t0, w1aw(), NEXT, packet(1));
    circuits.failed(t0, w1aw());
    circuits.answered(t0 + secs(10), w1aw());
    assert_eq!(circuits.packet(t0 + secs(11), w1aw(), NEXT, packet(2)), vec![send(2)]);
}

#[test]
fn losing_the_endpoints_drops_every_circuit_and_what_waits_and_ignores_what_was_in_flight() {
    let (mut circuits, t0) = (Circuits::<station::Id>::new(Crossing::Answered), Instant::now());
    circuits.packet(t0, w1aw(), NEXT, packet(1));
    circuits.packet(t0, id("N7LEM-1"), NEXT, packet(2));
    circuits.connected(t0, id("N7LEM-1"));
    assert_eq!(circuits.lost(), vec![Action::Drop]);
    assert_eq!(circuits.deadline(), None);
    assert_eq!(circuits.failed(t0 + secs(1), w1aw()), vec![]);
    assert_eq!(circuits.closed(id("N7LEM-1")), vec![]);
    assert_eq!(circuits.connected(t0 + secs(1), w1aw()), vec![Action::Disconnect(w1aw())]);
}

#[derive(Debug, Clone, Copy)]
enum Event {
    Packet(u8),
    Connected(u8),
    Failed(u8),
    Answered(u8),
    Carried(u8),
    Closed(u8),
    Tick,
    Lost,
}

fn event() -> impl Strategy<Value = (u64, Event)> {
    let what = prop_oneof![
        (0..3u8).prop_map(Event::Packet),
        (0..3u8).prop_map(Event::Connected),
        (0..3u8).prop_map(Event::Failed),
        (0..3u8).prop_map(Event::Answered),
        (0..3u8).prop_map(Event::Carried),
        (0..3u8).prop_map(Event::Closed),
        Just(Event::Tick),
        Just(Event::Lost),
    ];
    (0..200_000u64, what)
}

fn neighbor(n: u8) -> station::Id {
    [id("W1AW-5"), id("N7LEM-1"), id("K1ABC-4")][usize::from(n)]
}

#[derive(Default)]
struct Seen {
    written: BTreeSet<Bytes>,
    dialing: BTreeSet<station::Id>,
    up: BTreeSet<station::Id>,
    closing: BTreeSet<station::Id>,
}

impl Seen {
    fn saw(&mut self, actions: Vec<Action<station::Id>>) -> Result<(), TestCaseError> {
        for action in actions {
            match action {
                Action::Connect(to) => {
                    prop_assert!(!self.dialing.contains(&to), "a second Connect to {to}");
                    prop_assert!(!self.up.contains(&to), "a Connect to {to}, which is up");
                    prop_assert!(!self.closing.contains(&to), "a Connect to {to}, closing");
                    self.dialing.insert(to);
                }
                Action::Send { to, packet } => {
                    prop_assert!(self.up.contains(&to), "a packet sent to {to}, not up");
                    prop_assert!(self.written.insert(packet), "a packet sent twice");
                }
                Action::Disconnect(to) => {
                    prop_assert!(self.up.remove(&to), "a Disconnect of {to}, not up");
                    self.closing.insert(to);
                }
                Action::Unreachable(Some(icmp)) => {
                    prop_assert!(self.written.insert(Bytes::from(icmp)), "an error written twice");
                }
                Action::StopReading(_) | Action::Drop | Action::Unreachable(None) => {}
            }
        }
        Ok(())
    }

    fn step(
        &mut self,
        circuits: &mut Circuits<station::Id>,
        now: Instant,
        step: Event,
        mark: u8,
    ) -> Vec<Action<station::Id>> {
        match step {
            Event::Packet(n) => {
                let mut bytes = packet(mark).to_vec();
                bytes[19] = n;
                circuits.packet(now, neighbor(n), NEXT, Bytes::from(bytes))
            }
            Event::Tick => circuits.tick(now),
            Event::Carried(n) => {
                if self.up.contains(&neighbor(n)) {
                    circuits.carried(now, neighbor(n), u64::from(n));
                }
                vec![]
            }
            Event::Lost => {
                self.dialing.clear();
                self.up.clear();
                self.closing.clear();
                circuits.lost()
            }
            call => self.call(circuits, now, call),
        }
    }

    fn call(
        &mut self,
        circuits: &mut Circuits<station::Id>,
        now: Instant,
        call: Event,
    ) -> Vec<Action<station::Id>> {
        match call {
            Event::Connected(n) if self.dialing.remove(&neighbor(n)) => {
                self.up.insert(neighbor(n));
                circuits.connected(now, neighbor(n))
            }
            Event::Failed(n) if self.dialing.remove(&neighbor(n)) => {
                circuits.failed(now, neighbor(n))
            }
            Event::Answered(n) if self.answerable(neighbor(n)) => {
                let Some(actions) = circuits.answered(now, neighbor(n)) else { return vec![] };
                self.dialing.remove(&neighbor(n));
                self.up.insert(neighbor(n));
                actions
            }
            Event::Closed(n) if self.closable(neighbor(n)) => circuits.closed(neighbor(n)),
            _ => vec![],
        }
    }

    fn answerable(&self, from: station::Id) -> bool {
        !self.up.contains(&from) && !self.closing.contains(&from)
    }

    fn closable(&mut self, to: station::Id) -> bool {
        self.up.remove(&to) || self.closing.remove(&to)
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_circuit_is_called_once_used_only_when_up_and_no_packet_goes_twice(
        steps in proptest::collection::vec(event(), 0..60),
        placed in any::<bool>(),
    ) {
        let crossing = if placed { Crossing::Placed } else { Crossing::Answered };
        let (mut circuits, mut now) = (Circuits::<station::Id>::new(crossing), Instant::now());
        let mut seen = Seen::default();
        for (mark, (gap, step)) in steps.into_iter().enumerate() {
            now += Duration::from_millis(gap);
            let actions = seen.step(&mut circuits, now, step, mark as u8);
            seen.saw(actions)?;
            if let Some(deadline) = circuits.deadline() {
                let before = deadline.checked_sub(Duration::from_millis(1)).unwrap_or(deadline);
                if before > now {
                    prop_assert_eq!(circuits.clone().tick(before), vec![]);
                }
            }
        }
    }
}

#[test]
fn while_calling_an_answered_call_carries_where_crossings_favor_the_answered() {
    let (mut circuits, t0) = (Circuits::new(Crossing::Answered), Instant::now());
    circuits.packet(t0, w1aw(), NEXT, packet(1));
    assert_eq!(circuits.answered(t0, w1aw()), Some(vec![send(1)]));
}

#[test]
fn while_calling_an_answered_call_is_only_read_where_crossings_favor_the_placed() {
    let (mut circuits, t0) = (Circuits::new(Crossing::Placed), Instant::now());
    circuits.packet(t0, w1aw(), NEXT, packet(1));
    assert_eq!(circuits.answered(t0, w1aw()), None);
    assert_eq!(circuits.connected(t0, w1aw()), vec![send(1)]);
}

#[test]
fn with_no_circuit_an_answered_call_carries_whichever_is_favored() {
    for crossing in [Crossing::Answered, Crossing::Placed] {
        let (mut circuits, t0) = (Circuits::new(crossing), Instant::now());
        assert_eq!(circuits.answered(t0, w1aw()), Some(vec![]));
        assert_eq!(circuits.packet(t0, w1aw(), NEXT, packet(1)), vec![send(1)]);
    }
}

#[test]
fn an_answered_call_while_one_carries_is_only_read() {
    for crossing in [Crossing::Answered, Crossing::Placed] {
        let (mut circuits, t0) = (Circuits::new(crossing), Instant::now());
        circuits.answered(t0, w1aw());
        assert_eq!(circuits.answered(t0, w1aw()), None);
    }
}
