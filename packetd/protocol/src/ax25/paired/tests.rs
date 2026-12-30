// SPDX-License-Identifier: ISC

//! Two AX.25 links, N7LEM calling NJ7P, joined by a channel that
//! loses and repeats frames but keeps each direction in order, as a
//! radio channel does, and driven through random schedules of writes,
//! deliveries and timer expiries.  Whatever the schedule, NJ7P hands
//! its session an in-order run of what N7LEM's session wrote, nothing
//! repeated, and neither side holds more frames outstanding than its
//! window: the safety properties of docs/packetd/formal/ax25_connected.tla,
//! checked on the code itself.  Left to run on a channel that has
//! stopped losing frames, everything written arrives unless a side
//! gave up.

use std::collections::VecDeque;
use std::num::{NonZeroU8, NonZeroU16, NonZeroU32};

use bytes::Bytes;
use proptest::prelude::*;

use super::link::{Event, Link};
use super::state::{
    Disconnected, Effects, Indication, LinkContext, NegotiatedParams, RejectMode, Version,
};
use crate::tests::strategy;
use crate::timers::TimerChange;
use urf::ax25::codec::{CommandResponse, Frame, Unnumbered};
use urf::station;
use urf_protocol::ax25::{ControlField, Final, Pid, PollFinal, UnnumberedKind};

#[path = "trace_tests.rs"]
mod trace;

/// What a station speaks: its version and what it offers, and whether
/// it knows XID at all.
#[derive(Debug, Clone, Copy)]
struct Station {
    version: Version,
    params: NegotiatedParams,
    answers_xid: bool,
}

/// A station speaking AX.25 2.0, at its defaults.
fn v20() -> Station {
    Station { version: Version::V20, params: NegotiatedParams::v2_0_defaults(), answers_xid: true }
}

/// A station speaking AX.25 2.2, offering modulo 128.
fn v22() -> Station {
    Station {
        version: Version::V22,
        params: NegotiatedParams::defaults_at(urf_protocol::ax25::Modulus::Mod128),
        answers_xid: true,
    }
}

/// A station speaking AX.25 2.2 under `auto`, the default: it
/// negotiates, and a DM to its XID draws a tentative SABME.
fn auto() -> Station {
    Station { version: Version::Auto, ..v22() }
}

/// A 2.2 station with no XID in it, which answers one with DM and
/// takes a SABME, as Linux `net/ax25` and JNOS2 with no link up do.
fn linux() -> Station {
    Station { answers_xid: false, ..v22() }
}

/// A station told by its operator that the far end takes SABME: it
/// opens with one, asking nothing first.
fn v20_plus() -> Station {
    Station { version: Version::V20Plus, ..v22() }
}

fn v22_minus() -> Station {
    Station { version: Version::V22Minus, ..v22() }
}

fn offering_less(station: Station) -> Station {
    let n1 = NonZeroU16::new(300).expect("an N1");
    let n2 = NonZeroU8::new(12).expect("an N2");
    let params = station.params.with_max_info_len(n1).with_max_retries(n2);
    Station { params, ..station }
}

/// A 2.0 station with no XID in it, which answers one with DM as
/// Linux `net/ax25` does.
fn no_xid() -> Station {
    Station { answers_xid: false, ..v20() }
}

/// One end: its link, the timers it has running, what its session
/// has written that the link has not yet taken, what its session has
/// been handed, whether its link was ever reset or lost, and, when the
/// run records one, its trace.
struct End {
    ctx: LinkContext,
    link: Link,
    answers_xid: bool,
    running: [bool; 4],
    held: VecDeque<Bytes>,
    refused: Option<Bytes>,
    delivered: Vec<u32>,
    reset: bool,
    trace: Option<Vec<String>>,
}

const T1: usize = 0;
const T2: usize = 1;
const T3: usize = 2;
const LIFETIME: usize = 3;

impl End {
    fn new(local: &str, remote: &str, station: Station) -> Self {
        let id = |call: &str| call.parse::<station::Id>().expect("a station");
        let mut ctx = LinkContext::new(
            id(local),
            id(remote),
            station.params,
            NonZeroU32::new(1200).expect("a baud rate"),
        );
        ctx.version = station.version;
        Self {
            ctx,
            link: Link::Disconnected(Disconnected),
            answers_xid: station.answers_xid,
            running: [false; 4],
            held: VecDeque::new(),
            refused: None,
            delivered: Vec::new(),
            reset: false,
            trace: None,
        }
    }

    /// Start this end's trace with the link as it is.
    fn record_from_here(&mut self) {
        self.trace = Some(vec![trace::observe(&self.link, "start", None)]);
    }

    /// The link after `event`, when this end keeps a trace.
    fn record(&mut self, event: &str, ns: Option<u8>) {
        if let Some(lines) = &mut self.trace {
            lines.push(trace::observe(&self.link, event, ns));
        }
    }

    /// Write this end's trace, if it keeps one, as `name` in `dir`.
    fn write_trace(&self, dir: &std::path::Path, name: &str) {
        if let Some(lines) = &self.trace {
            trace::write(dir, name, &trace::header(&self.ctx), lines);
        }
    }

    /// Hand the link `event`, then let the session take what arrived;
    /// what goes on the air is returned.  A station with no XID in it
    /// answers an XID command with DM where it has no link, and with
    /// nothing where it has one.
    fn handle(&mut self, event: Event) -> Vec<Frame> {
        let label = trace::event(&event);
        let ns = trace::received_ns(&event);
        if let Event::FrameReceived(frame) = &event
            && !self.answers_xid
            && frame.command_response() == CommandResponse::Command
            && matches!(frame.control(), ControlField::U { kind: UnnumberedKind::Xid, .. })
        {
            self.record(&label, ns);
            return self.unread_xid(frame);
        }
        let link = std::mem::replace(&mut self.link, Link::Disconnected(Disconnected));
        let (link, effects) = link.handle(&mut self.ctx, event);
        self.link = link;
        self.record(&label, ns);
        let mut out = self.apply(effects);
        while let Some((_, data, effects)) = self.link.take_rx_data(&self.ctx) {
            self.record("take", None);
            self.delivered.push(number(&data));
            out.extend(self.apply(effects));
        }
        out.extend(self.link.take_frames());
        out
    }

    fn unread_xid(&self, xid: &Frame) -> Vec<Frame> {
        if self.link.connected().is_some() {
            return Vec::new();
        }
        let dm = Unnumbered::Dm;
        let echoed = Final::from_bit(xid.poll_final());
        vec![Frame::response_u(self.ctx.remote_id, self.ctx.local_id, dm, echoed)]
    }

    /// Offer the link what the session has written, oldest first,
    /// while it is connected, not recovering, and takes it, as the
    /// link thread does.
    fn offer(&mut self) -> Vec<Frame> {
        let mut out = Vec::new();
        while matches!(self.link, Link::Connected(_)) {
            let Some(piece) = self.held.pop_front() else {
                break;
            };
            out.extend(self.handle(Event::DataRequest(Pid::NoLayer3, piece)));
            if let Some(piece) = self.refused.take() {
                self.held.push_front(piece);
                break;
            }
        }
        out
    }

    fn apply(&mut self, effects: Effects) -> Vec<Frame> {
        for (slot, change) in [
            (T1, effects.timers.t1),
            (T2, effects.timers.t2),
            (T3, effects.timers.t3),
            (LIFETIME, effects.timers.lifetime),
        ] {
            if let Some(change) = change {
                self.running[slot] = matches!(change, TimerChange::Start(_));
            }
        }
        for indication in &effects.indications {
            match indication {
                Indication::Disconnect { .. }
                | Indication::NoLink { .. }
                | Indication::Error { .. } => self.reset = true,
                Indication::Data { data, .. } => self.delivered.push(number(data)),
                Indication::DataRequestRejected { data, .. } => {
                    self.refused = Some(data.clone());
                }
                _ => {}
            }
        }
        effects.transmit
    }
}

/// The number written in a piece, which is how the receiver's
/// order is checked against the sender's.
fn number(data: &Bytes) -> u32 {
    u32::from_be_bytes(data[..4].try_into().expect("four bytes"))
}

/// What the schedule does next.
#[derive(Debug, Clone)]
enum Step {
    /// The caller's session writes its next piece.
    Write,
    /// The channel delivers the oldest frame in flight to the caller
    /// (true) or the called (false).
    Deliver(bool),
    /// The channel loses that frame.
    Drop(bool),
    /// The channel delivers that frame and keeps it in flight, to be
    /// delivered again.
    Duplicate(bool),
    /// A running timer at the caller (true) or the called (false) ends.
    Expire(bool, usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => Just(Step::Write),
        6 => any::<bool>().prop_map(Step::Deliver),
        1 => any::<bool>().prop_map(Step::Drop),
        1 => any::<bool>().prop_map(Step::Duplicate),
        2 => (any::<bool>(), 0..4usize).prop_map(|(caller, timer)| Step::Expire(caller, timer)),
    ]
}

/// What the channel may do with a frame across a T1 expiry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    /// Hold it for as long as the schedule says, as a digipeater path
    /// or an AXIP link with T1 shorter than its round trip does.
    Faulty,
    /// Hold nothing across a T1 expiry: what is in flight when T1 runs
    /// out is lost.  The assumption every retransmission in AX.25
    /// rests on, T1 being longer than the round trip; a frame that
    /// outlives a T1 is the stale frame ax25_collision_stale.cfg
    /// records.
    WithinT1,
}

fn expiry(slot: usize) -> Event {
    match slot {
        T1 => Event::T1Expired,
        T2 => Event::T2Expired,
        T3 => Event::T3Expired,
        _ => Event::LifetimeExpired,
    }
}

struct Pair {
    caller: End,
    called: End,
    // The channel: frames in flight, and which end each is for.
    air: Vec<(bool, Frame)>,
    written: Vec<u32>,
    next: u32,
}

impl Pair {
    fn new(caller: Station, called: Station) -> Self {
        Self {
            caller: End::new("N7LEM", "NJ7P", caller),
            called: End::new("NJ7P", "N7LEM", called),
            air: Vec::new(),
            written: Vec::new(),
            next: 0,
        }
    }

    fn connect(&mut self) {
        let frames = self.caller.handle(Event::ConnectRequest);
        self.send(true, frames);
    }

    fn call_from_both_ends(&mut self) {
        self.connect();
        let frames = self.called.handle(Event::ConnectRequest);
        self.send(false, frames);
    }

    fn settled_alike(&self) -> bool {
        let negotiated = self.caller.ctx.negotiated && self.called.ctx.negotiated;
        !negotiated || self.caller.ctx.params == self.called.ctx.params
    }

    fn end(&mut self, at_caller: bool) -> &mut End {
        if at_caller { &mut self.caller } else { &mut self.called }
    }

    fn send(&mut self, from_caller: bool, frames: Vec<Frame>) {
        self.air.extend(frames.into_iter().map(|frame| (!from_caller, frame)));
    }

    fn reset(&self) -> bool {
        self.caller.reset || self.called.reset
    }

    fn write(&mut self) {
        self.caller.held.push_back(Bytes::copy_from_slice(&self.next.to_be_bytes()));
        self.written.push(self.next);
        self.next += 1;
    }

    fn offer(&mut self) {
        let frames = self.caller.offer();
        self.send(true, frames);
    }

    fn deliver(&mut self, to: bool, keep: bool) -> bool {
        let Some(i) = self.air.iter().position(|(to_caller, _)| *to_caller == to) else {
            return false;
        };
        let frame = if keep { self.air[i].1.clone() } else { self.air.remove(i).1 };
        let frames = self.end(to).handle(Event::FrameReceived(frame));
        self.send(to, frames);
        true
    }

    fn lose(&mut self, to: bool) {
        if let Some(i) = self.air.iter().position(|(to_caller, _)| *to_caller == to) {
            self.air.remove(i);
        }
    }

    fn stop(&mut self, at_caller: bool, timer: usize) -> bool {
        let end = self.end(at_caller);
        std::mem::replace(&mut end.running[timer], false)
    }

    fn fire(&mut self, at_caller: bool, timer: usize) {
        let frames = self.end(at_caller).handle(expiry(timer));
        self.send(at_caller, frames);
    }

    fn step(&mut self, step: &Step, channel: Channel) -> bool {
        match *step {
            Step::Write => {
                self.write();
                self.offer();
                true
            }
            Step::Deliver(to) => self.deliver(to, false),
            Step::Duplicate(to) => self.deliver(to, true),
            Step::Drop(to) => {
                self.lose(to);
                false
            }
            Step::Expire(at_caller, timer) => {
                if !self.stop(at_caller, timer) {
                    return false;
                }
                if timer == T1 && channel == Channel::WithinT1 {
                    self.air.clear();
                }
                self.fire(at_caller, timer);
                true
            }
        }
    }

    fn check(&self) -> Result<(), TestCaseError> {
        let delivered = &self.called.delivered;
        // What was handed over came in the order written, once each.
        prop_assert!(
            delivered.windows(2).all(|w| w[0] < w[1]),
            "out of order or repeated: {:?}",
            delivered
        );
        prop_assert!(delivered.iter().all(|n| self.written.contains(n)));
        // With no reset on either side, nothing was skipped either.
        if !self.reset() {
            prop_assert_eq!(&delivered[..], &self.written[..delivered.len()]);
        }
        // Neither side has more outstanding than the window it holds.
        for end in [&self.caller, &self.called] {
            prop_assert!(end.link.outstanding() <= end.ctx.params.recovery.window_size().get());
        }
        Ok(())
    }

    /// Pass everything in flight, oldest first, until the air is quiet,
    /// ending any T2 that holds an acknowledgment back.
    fn settle(&mut self) {
        for _ in 0..1000 {
            self.offer();
            if self.air.is_empty() {
                for at_caller in [true, false] {
                    if self.stop(at_caller, T2) {
                        self.fire(at_caller, T2);
                    }
                }
                if self.air.is_empty() {
                    return;
                }
            }
            let (to_caller, _) = self.air[0];
            self.deliver(to_caller, false);
        }
        panic!("the air never went quiet");
    }

    // Once the channel stops losing frames and the timers are left to
    // run, everything written arrives, unless a side gave up.
    fn run_out(&mut self) {
        for _ in 0..64 {
            self.settle();
            let Some(at_caller) =
                [true, false].into_iter().find(|&at_caller| self.end(at_caller).running[T1])
            else {
                break;
            };
            self.stop(at_caller, T1);
            self.fire(at_caller, T1);
        }
    }
}

fn walk(pair: &mut Pair, steps: &[Step], channel: Channel) -> Result<(), TestCaseError> {
    for step in steps {
        if pair.step(step, channel) {
            pair.offer();
            pair.check()?;
        }
    }
    pair.run_out();
    Ok(())
}

/// Run `steps` between N7LEM set up as `caller` says and NJ7P as
/// `called` says, checking the invariants after each, over `channel`.
fn run(
    steps: &[Step],
    caller: Station,
    called: Station,
    channel: Channel,
) -> Result<(), TestCaseError> {
    let mut pair = Pair::new(caller, called);
    let slot = trace::slot();
    if slot.is_some() {
        pair.caller.record_from_here();
        pair.called.record_from_here();
    }
    pair.connect();
    walk(&mut pair, steps, channel)?;
    if let Some((dir, run)) = slot {
        pair.caller.write_trace(&dir, &format!("{run:04}-caller.jsonl"));
        pair.called.write_trace(&dir, &format!("{run:04}-called.jsonl"));
    }
    if !pair.reset() {
        prop_assert_eq!(pair.called.delivered, pair.written);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_v20_link_delivers_in_order_once_over_a_faulty_channel(
        steps in prop::collection::vec(step(), 0..120),
    ) {
        run(&steps, v20(), v20(), Channel::Faulty)?;
    }

    #[test]
    fn a_v22_link_negotiated_to_mod128_delivers_in_order_once_over_a_faulty_channel(
        steps in prop::collection::vec(step(), 0..120),
    ) {
        run(&steps, v22(), v22(), Channel::Faulty)?;
    }

    /// A 2.2 station calling a 2.0 one: the XID answer offers modulo
    /// 8, and the link made with SABM delivers as a 2.0 link does.
    #[test]
    fn a_v22_station_negotiates_down_to_a_v20_station_over_a_faulty_channel(
        steps in prop::collection::vec(step(), 0..120),
    ) {
        run(&steps, v22(), v20(), Channel::Faulty)?;
    }

    /// A 2.2 station calling a 2.0 one with no XID in it: the DM to its
    /// XID draws a tentative SABME, the DM to that a SABM, and the link
    /// it makes delivers as a 2.0 link does.
    #[test]
    fn a_station_that_dms_the_xid_and_the_sabme_is_called_with_sabm_over_a_faulty_channel(
        steps in prop::collection::vec(step(), 0..120),
    ) {
        run(&steps, auto(), no_xid(), Channel::Faulty)?;
    }

    /// A 2.2 station calling a 2.2 one with no XID in it: the DM to its
    /// XID draws a tentative SABME, which it takes, and the link at
    /// modulo 128 delivers, whatever the channel loses or copies
    /// within a T1.  A copy of the DM is not a refusal
    /// until T1 runs out, and the UA comes before; a channel that holds
    /// the UA across a T1 is the stale-frame class, which the SABM that
    /// T1 sends cannot be told from.
    #[test]
    fn a_station_that_dms_the_xid_and_takes_the_sabme_comes_up_at_mod_128_within_t1(
        steps in prop::collection::vec(step(), 0..120),
    ) {
        run(&steps, auto(), linux(), Channel::WithinT1)?;
    }

    /// A station opening with SABME to a 2.0 one is refused and makes
    /// no link, whatever the channel does; nothing is delivered out of
    /// order or twice on the way.
    #[test]
    fn a_sabme_refused_by_a_v20_station_makes_no_link_over_a_faulty_channel(
        steps in prop::collection::vec(step(), 0..120),
    ) {
        run(&steps, v20_plus(), v20(), Channel::Faulty)?;
    }

    #[test]
    fn what_is_written_while_the_xid_is_out_on_a_link_arrives_in_order_over_a_faulty_channel(
        steps in prop::collection::vec(step(), 0..120),
        answers_xid in any::<bool>(),
    ) {
        let called = Station { answers_xid, ..offering_less(auto()) };
        run(&steps, v22_minus(), called, Channel::Faulty)?;
    }

    #[test]
    fn two_ends_that_have_both_settled_an_xid_on_a_link_run_the_same_parameters(
        steps in prop::collection::vec(step(), 0..120),
        both in any::<bool>(),
    ) {
        let mut pair = Pair::new(v22_minus(), offering_less(v22_minus()));
        if both {
            pair.call_from_both_ends();
        } else {
            pair.connect();
        }
        walk(&mut pair, &steps, Channel::Faulty)?;
        if !pair.reset() {
            prop_assert_eq!(&pair.called.delivered, &pair.written);
        }
        prop_assert!(
            pair.settled_alike(),
            "{:?} and {:?}",
            pair.caller.ctx.params,
            pair.called.ctx.params
        );
    }
}

/// On a channel that loses nothing, each pairing opens the link it
/// should and every piece written arrives, in order: two 2.0 stations
/// at modulo 8, two 2.2 stations at modulo 128, a 2.2 station calling
/// a 2.0 one that answers the XID at modulo 8.  A station told to
/// negotiate whose XID draws DM, and a SABME to a 2.0 station, are
/// refused: no link is made, and nothing arrives.
#[test]
fn a_clean_channel_opens_the_link_each_pairing_should() {
    use urf_protocol::ax25::Modulus::{Mod8, Mod128};
    for (ours, theirs, modulus) in [
        (v20(), v20(), Some(Mod8)),
        (v22(), v22(), Some(Mod128)),
        (v22(), v20(), Some(Mod8)),
        (v22(), no_xid(), None),
        (v20_plus(), v20(), None),
    ] {
        let mut pair = Pair::new(ours, theirs);
        pair.connect();
        pair.settle();
        for _ in 0..10 {
            pair.write();
            pair.settle();
        }
        let Pair { caller, called, .. } = pair;
        let pairing = (ours, theirs);
        let Some(modulus) = modulus else {
            assert!(caller.reset, "{pairing:?}");
            assert!(matches!(caller.link, Link::Disconnected(_)), "{pairing:?}");
            assert_eq!(called.delivered, Vec::<u32>::new(), "{pairing:?}");
            continue;
        };
        assert_eq!(
            (caller.ctx.params.modulus(), called.ctx.params.modulus()),
            (modulus, modulus),
            "{pairing:?}"
        );
        assert_eq!(called.delivered, (0..10).collect::<Vec<u32>>(), "{pairing:?}");
    }
}

#[test]
fn stations_that_ask_an_xid_on_the_link_end_with_the_same_parameters_whichever_asks() {
    use urf_protocol::ax25::Modulus::Mod128;
    for both in [false, true] {
        let mut pair = Pair::new(v22_minus(), offering_less(v22_minus()));
        if both {
            pair.call_from_both_ends();
        } else {
            pair.connect();
        }
        for _ in 0..3 {
            pair.write();
        }
        pair.settle();
        for end in [&pair.caller, &pair.called] {
            let params = &end.ctx.params;
            assert_eq!(end.link.to_string(), "Connected", "{both}");
            assert!(end.ctx.negotiated, "{both}");
            assert_eq!(
                (
                    params.modulus(),
                    params.recovery.window_size().get(),
                    params.max_info_len().get()
                ),
                (Mod128, 32, 256),
                "{both}"
            );
            assert_eq!(params.max_retries(), 12, "{both}");
            assert_eq!(params.recovery.reject_mode(), RejectMode::SrejMultiframe, "{both}");
        }
        assert_eq!(pair.called.delivered, [0, 1, 2], "{both}");
        assert_eq!(pair.reset(), both, "each end's UA is error C at the other");
    }
}

#[test]
fn two_stations_that_negotiate_recover_lost_frames_with_one_srej_before_any_timer() {
    use urf_protocol::ax25::SupervisoryKind::Srej;
    for (theirs, written, lost, list) in [
        (v22(), 5, &[1][..], &[][..]),
        (v22(), 5, &[1, 2, 3], &[0x04, 0x06]),
        (v20(), 4, &[1], &[]),
        (v20(), 4, &[1, 2], &[0x40]),
    ] {
        let mut pair = Pair::new(v22(), theirs);
        pair.connect();
        pair.settle();
        for _ in 0..written {
            pair.write();
        }
        pair.offer();
        let mut n = 0;
        pair.air.retain(|_| {
            n += 1;
            !lost.contains(&(n - 1))
        });
        while pair.deliver(false, false) {}
        let asked: Vec<_> = pair
            .air
            .iter()
            .map(|(to_caller, frame)| (*to_caller, frame.control(), frame.info().to_vec()))
            .collect();
        let [(true, ControlField::S { kind: Srej, nr, poll_final }, info)] = &asked[..] else {
            panic!("one SREJ to the caller, not {asked:?}");
        };
        assert_eq!((nr.value(), &info[..]), (1, list), "{lost:?}");
        assert_eq!(*poll_final, PollFinal::Final(Final::Final), "{lost:?}");
        pair.settle();
        assert_eq!(pair.called.delivered, (0..written).collect::<Vec<u32>>(), "{lost:?}");
        assert!(!pair.reset());
    }
}

#[test]
fn the_f_bit_of_an_srej_acknowledges_nothing_the_peer_did_not_receive() {
    let mut pair = Pair::new(v22(), v22());
    pair.connect();
    pair.settle();
    for _ in 0..5 {
        pair.write();
    }
    pair.offer();
    pair.air.remove(3);
    pair.air.remove(1);
    while pair.deliver(false, false) {}
    let asked: Vec<_> = pair.air.iter().map(|(_, frame)| frame.control().to_string()).collect();
    assert_eq!(asked, ["SREJ r1 f", "SREJ r3"]);
    assert_eq!(pair.called.delivered, [0]);

    while pair.deliver(true, false) {}
    assert_eq!(pair.caller.link.outstanding(), 4);
    let again: Vec<_> = pair.air.iter().map(|(_, frame)| frame.control().to_string()).collect();
    assert_eq!(again, ["I s1 r0", "I s3 r0"]);
    pair.air.clear();

    pair.run_out();
    assert_eq!(pair.called.delivered, [0, 1, 2, 3, 4]);
    assert_eq!(pair.caller.link.outstanding(), 0);
    assert!(!pair.reset());
}
