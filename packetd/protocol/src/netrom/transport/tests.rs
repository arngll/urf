// SPDX-License-Identifier: ISC

//! The circuit's worked examples and theorems: connect, data, acknowledgment, choke and disconnect at each end, and the properties the model states.

use super::*;
use urf::station::testing::id;

impl Circuit {
    fn is_connected(&self) -> bool {
        matches!(self.state, State::Connected { .. })
    }

    /// The far end said stop.
    fn peer_choked(&self) -> bool {
        self.peer_choked
    }

    /// We said stop.
    fn choked(&self) -> bool {
        self.choked
    }
}

fn params() -> Params {
    Params {
        window: Window::new(4).unwrap(),
        paclen: NonZeroUsize::new(236).unwrap(),
        n2: 3,
        ack_delay: Duration::from_secs(1),
        min_rto: Duration::from_secs(10),
        max_rto: Duration::from_secs(600),
        busy: None,
        idle: None,
    }
}

fn windowed(frames: u8) -> Params {
    Params { window: Window::new(frames).unwrap(), ..params() }
}

const RTO: Duration = Duration::from_secs(10);
const LOCAL: CircuitId = CircuitId::new(1, 1);
const REMOTE: CircuitId = CircuitId::new(10, 20);

fn t0() -> Instant {
    Instant::now()
}

fn hdr(circuit: CircuitId, tx: u8, rx: u8, opcode: Opcode) -> TransportHeader {
    TransportHeader::new(circuit.index, circuit.id, tx, rx, opcode)
}

/// A frame from the far end, which names our circuit.
fn info(seq: u8, nr: u8, data: &'static [u8]) -> (TransportHeader, Bytes) {
    (hdr(LOCAL, seq, nr, Opcode::Information), Bytes::from_static(data))
}

fn iack(nr: u8) -> TransportHeader {
    hdr(LOCAL, 0, nr, Opcode::InformationAck)
}

fn connecting(params: Params) -> (Circuit, Effects) {
    Circuit::connect(LOCAL, id("N7LEM"), id("NJ7P-5"), id("NJ7P"), params)
}

fn connected(params: Params) -> Circuit {
    let (mut c, _) = connecting(params);
    let ack = hdr(LOCAL, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
    let effects = c.on_frame(t0(), &ack, Bytes::from_static(&[127]));
    assert!(matches!(effects.indications[..], [Indication::Connected { .. }]));
    c
}

fn sent(effects: &Effects) -> Vec<(u8, u8, Opcode, &[u8])> {
    effects
        .transmit
        .iter()
        .map(|o| (o.header.tx_seq(), o.header.rx_seq(), o.header.opcode(), &o.info[..]))
        .collect()
}

fn data(effects: &Effects) -> Vec<&[u8]> {
    effects
        .indications
        .iter()
        .filter_map(|i| match i {
            Indication::Data { data, .. } => Some(&data[..]),
            _ => None,
        })
        .collect()
}

fn heard(circuits: &mut Circuits, from: &str, header: &TransportHeader, info: Bytes) -> Demuxed {
    heard_at(circuits, from, "NJ7P", header, info)
}

fn heard_at(
    circuits: &mut Circuits,
    from: &str,
    dialled: &str,
    header: &TransportHeader,
    info: Bytes,
) -> Demuxed {
    circuits.on_frame(t0(), id(from), id(dialled), header, info, &params())
}

fn opened(circuits: &mut Circuits, node: &str) -> CircuitId {
    circuits.connect(id(node), id("NJ7P-5"), id("NJ7P"), params()).expect("a free name").0
}

// --- connecting ---

#[test]
fn a_connect_request_names_us_and_says_the_window_user_and_node() {
    let (c, effects) = connecting(params());
    assert_eq!(effects.transmit.len(), 1);
    let out = &effects.transmit[0];
    assert_eq!(out.header, hdr(LOCAL, 0, 0, Opcode::ConnectRequest));
    let request = ConnectRequestInfo::parse(&out.info).unwrap();
    assert_eq!(
        request,
        ConnectRequestInfo {
            window: 4,
            user: id("NJ7P-5"),
            node: id("NJ7P"),
            t1: Some(CircuitT1::new(10).unwrap()),
        }
    );
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));
    assert_eq!(effects.indications, vec![]);
    assert!(!c.is_connected());
    assert_eq!(c.remote(), None);
    assert_eq!(c.remote_node(), id("N7LEM"));
    assert_eq!(LOCAL.to_string(), "1/1");
}

#[test]
fn a_connect_ack_makes_the_circuit_at_the_smaller_window_and_stops_t1() {
    let (mut c, _) = connecting(params());
    let ack = hdr(LOCAL, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
    let effects = c.on_frame(t0(), &ack, Bytes::from_static(&[2]));
    assert_eq!(
        effects.indications,
        vec![Indication::Connected { window: Window::new(2).unwrap() }]
    );
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
    assert_eq!(effects.transmit, vec![]);
    assert!(c.is_connected());
    assert_eq!(c.remote(), Some(REMOTE));
    assert_eq!(c.window(), Window::new(2).unwrap());

    // A window bigger than ours, or none, is ours.
    let (mut c, _) = connecting(params());
    let effects = c.on_frame(t0(), &ack, Bytes::from_static(&[100]));
    assert_eq!(
        effects.indications,
        vec![Indication::Connected { window: Window::new(4).unwrap() }]
    );
    let (mut c, _) = connecting(params());
    let effects = c.on_frame(t0(), &ack, Bytes::new());
    assert_eq!(
        effects.indications,
        vec![Indication::Connected { window: Window::new(4).unwrap() }]
    );
}

#[test]
fn a_connect_ack_with_choke_is_a_refusal() {
    let (mut c, _) = connecting(params());
    let refused = hdr(LOCAL, 0, 0, Opcode::ConnectAck).with_flags(false, false, true);
    let effects = c.on_frame(t0(), &refused, Bytes::new());
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Refused)]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
    assert!(c.is_closed());
    assert_eq!(Closed::Refused.to_string(), "refused");
}

#[test]
fn a_connect_request_goes_again_on_t1_with_backoff_and_is_given_up_at_n2() {
    let (mut c, first) = connecting(Params { n2: 2, ..params() });
    let effects = c.t1_expired(t0());
    assert_eq!(effects.transmit, first.transmit);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO * 2)));
    let effects = c.t1_expired(t0());
    assert_eq!(effects.transmit, first.transmit);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO * 4)));
    let effects = c.t1_expired(t0());
    assert_eq!(effects.transmit, vec![]);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Timeout)]);
    assert_eq!(effects.timers.t1, None, "it was not running");
    assert!(c.is_closed());
}

#[test]
fn the_connect_requests_retries_are_forgotten_once_connected() {
    let (mut c, _) = connecting(params());
    let _ = c.t1_expired(t0());
    let _ = c.t1_expired(t0());
    let ack = hdr(LOCAL, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
    let _ = c.on_frame(t0(), &ack, Bytes::from_static(&[4]));
    let effects = c.send(t0(), Bytes::from_static(b"a"));
    assert_eq!(
        effects.timers.t1,
        Some(TimerChange::Start(RTO * 4)),
        "no round trip measured since the two expiries"
    );
    for after in [80, 160, 160] {
        let effects = c.t1_expired(t0());
        assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b"a"[..])]);
        assert_eq!(effects.timers.t1, Some(TimerChange::Start(Duration::from_secs(after))));
    }
    let effects = c.t1_expired(t0());
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Timeout)]);
}

#[test]
fn a_circuit_asking_to_connect_says_which_attempt_is_out_and_how_many_there_can_be() {
    let (mut c, _) = connecting(params());
    assert_eq!(c.attempt(), Some(Attempt { number: 1, of: 4 }));
    let _ = c.t1_expired(t0());
    let _ = c.t1_expired(t0());
    assert_eq!(c.attempt(), Some(Attempt { number: 3, of: 4 }));
    let ack = hdr(LOCAL, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
    let _ = c.on_frame(t0(), &ack, Bytes::from_static(&[4]));
    assert_eq!(c.attempt(), None);
}

#[test]
fn giving_up_while_connecting_closes_without_a_word() {
    let (mut c, _) = connecting(params());
    let effects = c.disconnect();
    assert_eq!(effects.transmit, vec![]);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
}

// --- being connected to ---

fn request(window: u8) -> (TransportHeader, ConnectRequestInfo) {
    (
        hdr(CircuitId::new(7, 9), 0, 0, Opcode::ConnectRequest),
        ConnectRequestInfo { window, user: id("N7LEM-3"), node: id("N7LEM"), t1: None },
    )
}

#[test]
fn a_request_from_the_far_end_is_asked_and_accept_answers_it() {
    let (header, info) = request(3);
    let (mut c, asked) = Circuit::answer(LOCAL, id("N7LEM"), id("NJ7P"), &header, &info, params());
    assert_eq!(
        asked,
        Asked { node: id("N7LEM"), user: id("N7LEM-3"), window: Window::new(3).unwrap() }
    );
    assert_eq!(c.remote(), Some(CircuitId::new(7, 9)));
    assert!(!c.is_connected());

    let effects = c.accept();
    assert_eq!(
        effects.transmit,
        vec![Outgoing {
            header: hdr(CircuitId::new(7, 9), LOCAL.index, LOCAL.id, Opcode::ConnectAck),
            info: Bytes::from_static(&[3]),
        }]
    );
    assert_eq!(effects.timers, Timers::default());
    assert!(c.is_connected());
    assert_eq!(c.window(), Window::new(3).unwrap());

    // The request again: our acknowledgment was lost, so again.
    let again = c.on_frame(t0(), &header, Bytes::copy_from_slice(&info.encode()));
    assert_eq!(again.transmit, effects.transmit);
    assert_eq!(again.indications, vec![]);
    // Accepting twice does nothing.
    assert_eq!(c.accept(), Effects::default());
}

/// The far end's T1, from a BPQ node's connect request, is what ours
/// is until a round trip is measured, within our floor of 10 s and our
/// cap, and only up to the 300 s LinBPQ takes (L4Code.c:2098-2111).
#[test]
fn the_far_ends_t1_is_ours_until_a_round_trip_is_measured() {
    for (theirs, first) in
        [(Some(30), 30), (Some(5), 10), (Some(301), 10), (Some(0), 10), (None, 10)]
    {
        let (header, info) = request(4);
        let info = ConnectRequestInfo {
            t1: theirs.map(|seconds| CircuitT1::new(seconds).unwrap()),
            ..info
        };
        let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), id("NJ7P"), &header, &info, params());
        let _ = c.accept();
        let effects = c.send(t0(), Bytes::from_static(b"x"));
        assert_eq!(
            effects.timers.t1,
            Some(TimerChange::Start(Duration::from_secs(first))),
            "{theirs:?}"
        );
    }
}

#[test]
fn a_proposed_window_of_zero_or_too_big_is_ours() {
    for proposed in [0, 200] {
        let (header, info) = request(proposed);
        let (_, asked) = Circuit::answer(LOCAL, id("N7LEM"), id("NJ7P"), &header, &info, params());
        assert_eq!(asked.window, Window::new(4).unwrap());
    }
}

#[test]
fn refuse_answers_with_choke_and_closes() {
    let (header, info) = request(4);
    let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), id("NJ7P"), &header, &info, params());
    let effects = c.refuse();
    assert_eq!(
        effects.transmit,
        vec![Outgoing {
            header: hdr(CircuitId::new(7, 9), LOCAL.index, LOCAL.id, Opcode::ConnectAck)
                .with_flags(false, false, true),
            info: Bytes::new(),
        }]
    );
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
    assert!(c.is_closed());
    // A disconnect while the request waits is a refusal too.
    let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), id("NJ7P"), &header, &info, params());
    assert_eq!(c.disconnect(), effects);
}

// --- sending ---

#[test]
fn send_numbers_frames_piggybacks_v_r_and_holds_what_the_window_cannot_take() {
    let mut c = connected(windowed(2));
    let a = c.send(t0(), Bytes::from_static(b"a"));
    assert_eq!(sent(&a), vec![(0, 0, Opcode::Information, &b"a"[..])]);
    assert_eq!(a.timers.t1, Some(TimerChange::Start(RTO)));
    let b = c.send(t0(), Bytes::from_static(b"b"));
    assert_eq!(sent(&b), vec![(1, 0, Opcode::Information, &b"b"[..])]);
    assert_eq!(b.timers.t1, None, "already running");
    let held = c.send(t0(), Bytes::from_static(b"c"));
    assert_eq!(held.transmit, vec![]);
    assert_eq!(c.queued(), 1);
    assert_eq!(c.outstanding(), 2);
    assert_eq!(c.send(t0(), Bytes::from_static(b"d")).transmit, vec![], "queued behind");

    // An acknowledgment of the first lets the third go.
    let effects = c.on_frame(t0(), &iack(1), Bytes::new());
    assert_eq!(sent(&effects), vec![(2, 0, Opcode::Information, &b"c"[..])]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)), "restarted");
    assert_eq!(c.queued(), 1);
    assert_eq!(c.outstanding(), 2);
    assert_eq!(c.remote(), Some(REMOTE));
    assert_eq!(
        effects.transmit[0].header.circuit_index(),
        REMOTE.index,
        "frames name the far end's circuit"
    );
}

#[test]
fn an_ack_releases_frames_all_clear_stops_t1_and_a_wild_ack_is_ignored() {
    let mut c = connected(params());
    for d in [b"a", b"b", b"c"] {
        let _ = c.send(t0(), Bytes::from_static(d));
    }
    assert_eq!(c.outstanding(), 3);
    // Nothing new.
    let effects = c.on_frame(t0(), &iack(0), Bytes::new());
    assert_eq!(effects, Effects::default());
    // Beyond what was sent.
    let effects = c.on_frame(t0(), &iack(5), Bytes::new());
    assert_eq!(effects, Effects::default());
    assert_eq!(c.outstanding(), 3);
    // Behind what was acknowledged, later.
    let effects = c.on_frame(t0(), &iack(2), Bytes::new());
    assert_eq!(c.outstanding(), 1);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));
    let effects = c.on_frame(t0(), &iack(1), Bytes::new());
    assert_eq!(effects, Effects::default());
    // All clear.
    let effects = c.on_frame(t0(), &iack(3), Bytes::new());
    assert_eq!(c.outstanding(), 0);
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
}

#[test]
fn a_nak_sends_the_oldest_unacknowledged_frame_again() {
    let mut c = connected(params());
    for d in [b"a", b"b", b"c"] {
        let _ = c.send(t0(), Bytes::from_static(d));
    }
    let nak = iack(1).with_flags(false, true, false);
    let effects = c.on_frame(t0(), &nak, Bytes::new());
    assert_eq!(sent(&effects), vec![(1, 0, Opcode::Information, &b"b"[..])]);
    assert_eq!(c.outstanding(), 2);
    // A NAK with nothing outstanding asks for nothing.
    let effects = c.on_frame(t0(), &iack(3).with_flags(false, true, false), Bytes::new());
    assert_eq!(effects.transmit, vec![]);
}

#[test]
fn a_nak_for_every_resend_is_answered_at_once_only_n2_times() {
    // The class of linux-netdev/mod-orphan PR 8, on the NET/ROM
    // NAK: a far end that answers every resend with another would
    // otherwise have the circuit resend as fast as the link takes
    // it, uncounted.
    let mut c = connected(params());
    for d in [b"a", b"b"] {
        let _ = c.send(t0(), Bytes::from_static(d));
    }
    let nak = || iack(0).with_flags(false, true, false);
    for _ in 0..params().n2 {
        let effects = c.on_frame(t0(), &nak(), Bytes::new());
        assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b"a"[..])]);
    }
    let effects = c.on_frame(t0(), &nak(), Bytes::new());
    assert_eq!(effects.transmit, vec![], "past N2 the far end waits for T1");
    // A frame that got through resets the count.
    let effects = c.on_frame(t0(), &iack(1).with_flags(false, true, false), Bytes::new());
    assert_eq!(sent(&effects), vec![(1, 0, Opcode::Information, &b"b"[..])]);
}

#[test]
fn a_choke_with_a_piece_queued_and_nothing_outstanding_runs_t1() {
    let mut c = connected(params());
    let _ = c.on_frame(t0(), &iack(0).with_flags(false, false, true), Bytes::new());
    let effects = c.send(t0(), Bytes::from_static(b"a"));
    assert_eq!(effects.transmit, vec![]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));

    // The withdrawal of the choke is lost: T1 stops waiting on it.
    let effects = c.t1_expired(t0());
    assert!(!c.peer_choked());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b"a"[..])]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO * 2)));
}

#[test]
fn a_choke_holds_sending_until_it_is_withdrawn_or_t1_gives_up_waiting() {
    let mut c = connected(params());
    let _ = c.send(t0(), Bytes::from_static(b"a"));
    let choke = iack(1).with_flags(false, false, true);
    let effects = c.on_frame(t0(), &choke, Bytes::new());
    assert!(c.peer_choked());
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
    let effects = c.send(t0(), Bytes::from_static(b"b"));
    assert_eq!(effects.transmit, vec![]);
    assert_eq!(c.queued(), 1);
    // Withdrawn: what waited goes.
    let effects = c.on_frame(t0(), &iack(1), Bytes::new());
    assert!(!c.peer_choked());
    assert_eq!(sent(&effects), vec![(1, 0, Opcode::Information, &b"b"[..])]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));

    // Choked with a frame outstanding: T1 runs, and its expiry
    // stops waiting on the choke.
    let effects = c.on_frame(t0(), &iack(1).with_flags(false, false, true), Bytes::new());
    assert_eq!(effects, Effects::default());
    let _ = c.send(t0(), Bytes::from_static(b"c"));
    assert_eq!(c.queued(), 1);
    let effects = c.t1_expired(t0());
    assert!(!c.peer_choked());
    assert_eq!(
        sent(&effects),
        vec![(1, 0, Opcode::Information, &b"b"[..]), (2, 0, Opcode::Information, &b"c"[..])]
    );
}

#[test]
fn t1_sends_everything_unacknowledged_again_with_backoff_and_gives_up_at_n2() {
    let mut c = connected(params());
    for d in [b"a", b"b"] {
        let _ = c.send(t0(), Bytes::from_static(d));
    }
    let expected: Vec<(u8, u8, Opcode, &[u8])> =
        vec![(0, 0, Opcode::Information, b"a"), (1, 0, Opcode::Information, b"b")];
    for (retry, after) in [(1u32, 20u64), (2, 40), (3, 80)] {
        let effects = c.t1_expired(t0());
        assert_eq!(sent(&effects), expected, "retry {retry}");
        assert_eq!(effects.timers.t1, Some(TimerChange::Start(Duration::from_secs(after))));
    }
    let effects = c.t1_expired(t0());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Timeout)]);
    assert!(c.is_closed());
    assert_eq!(c.outstanding(), 0);
}

#[test]
fn backoff_is_capped_at_max_rto_and_kept_until_a_round_trip_is_measured() {
    let mut c = connected(Params { n2: 10, max_rto: Duration::from_secs(60), ..params() });
    let start = t0();
    let _ = c.send(start, Bytes::from_static(b"a"));
    let starts: Vec<_> = (0..6).map(|_| c.t1_expired(start).timers.t1).collect();
    let s = |n| Some(TimerChange::Start(Duration::from_secs(n)));
    assert_eq!(starts, vec![s(20), s(40), s(60), s(60), s(60), s(60)]);
    let _ = c.on_frame(start, &iack(1), Bytes::new());
    let effects = c.send(start, Bytes::from_static(b"b"));
    assert_eq!(
        effects.timers.t1,
        s(60),
        "an acknowledgment of a frame sent again measures nothing"
    );
    let _ = c.on_frame(start + Duration::from_secs(4), &iack(2), Bytes::new());
    let effects = c.send(start, Bytes::from_static(b"c"));
    assert_eq!(effects.timers.t1, s(12), "measured: SRTT 4 s, RTTVAR 2 s");
}

/// N2 counts T1 expiries with nothing acknowledged in between; the
/// backoff counts them since the last round trip measured (Karn).
#[test]
fn retries_are_forgotten_on_progress_and_the_backoff_is_not() {
    let mut c = connected(params());
    let start = t0();
    for d in [b"a", b"b"] {
        let _ = c.send(start, Bytes::from_static(d));
    }
    let s = |n| Some(TimerChange::Start(Duration::from_secs(n)));
    let starts: Vec<_> = (0..3).map(|_| c.t1_expired(start).timers.t1).collect();
    assert_eq!(starts, vec![s(20), s(40), s(80)]);
    let effects = c.on_frame(start, &iack(1), Bytes::new());
    assert_eq!(effects.timers.t1, s(80));
    let starts: Vec<_> = (0..3).map(|_| c.t1_expired(start).timers.t1).collect();
    assert_eq!(starts, vec![s(160), s(160), s(160)]);
    let effects = c.t1_expired(start);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Timeout)]);
}

#[test]
fn a_round_trip_is_measured_on_the_first_frame_and_not_after_a_retransmit() {
    let mut c = connected(params());
    let start = t0();
    let _ = c.send(start, Bytes::from_static(b"a"));
    let _ = c.send(start, Bytes::from_static(b"b"));
    // Acknowledged after four seconds: SRTT 4 s, RTTVAR 2 s, RTO 12 s.
    let effects = c.on_frame(start + Duration::from_secs(4), &iack(2), Bytes::new());
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
    let effects = c.send(start, Bytes::from_static(b"c"));
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(Duration::from_secs(12))));
    // Sent again on T1: Karn says the round trip of that frame is
    // not to be trusted, so an answer an hour later measures nothing,
    // and T1 stays doubled until a round trip is measured.
    let _ = c.t1_expired(start);
    let _ = c.on_frame(start + Duration::from_secs(3600), &iack(3), Bytes::new());
    let effects = c.send(start, Bytes::from_static(b"d"));
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(Duration::from_secs(24))));
}

/// An acknowledgment short of the frame being timed measures nothing.
#[test]
fn an_ack_short_of_the_timed_frame_measures_nothing() {
    let mut c = connected(params());
    let start = t0();
    let _ = c.send(start, Bytes::from_static(b"a"));
    let _ = c.send(start, Bytes::from_static(b"b"));
    let _ = c.on_frame(start + Duration::from_secs(4), &iack(1), Bytes::new());
    let _ = c.send(start + Duration::from_secs(4), Bytes::from_static(b"c"));
    let effects = c.on_frame(start + Duration::from_secs(14), &iack(2), Bytes::new());
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(Duration::from_secs(12))));
    let effects = c.on_frame(start + Duration::from_secs(14), &iack(3), Bytes::new());
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
    let effects = c.send(start, Bytes::from_static(b"d"));
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(Duration::from_millis(16_750))));
}

#[test]
fn sequence_numbers_wrap() {
    let mut c = connected(windowed(2));
    c.unacked.skip_to(crate::seq::wire(255));
    let _ = c.send(t0(), Bytes::from_static(b"a"));
    let effects = c.send(t0(), Bytes::from_static(b"b"));
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b"b"[..])]);
    assert_eq!(c.outstanding(), 2);
    let _ = c.on_frame(t0(), &iack(1), Bytes::new());
    assert_eq!(c.outstanding(), 0);
    assert_eq!(c.unacked.va(), crate::seq::wire(1));
}

#[test]
fn data_is_split_at_paclen_with_more_follows() {
    let mut c = connected(Params { paclen: NonZeroUsize::new(4).unwrap(), ..params() });
    let effects = c.send(t0(), Bytes::from_static(b"0123456789"));
    let pieces: Vec<(bool, &[u8])> =
        effects.transmit.iter().map(|o| (o.header.more_follows(), &o.info[..])).collect();
    assert_eq!(pieces, vec![(true, &b"0123"[..]), (true, b"4567"), (false, b"89")]);
    let effects = c.send(t0(), Bytes::from_static(b"abcd"));
    let pieces: Vec<(bool, &[u8])> =
        effects.transmit.iter().map(|o| (o.header.more_follows(), &o.info[..])).collect();
    assert_eq!(pieces, vec![(false, &b"abcd"[..])], "exactly paclen");
    assert_eq!(c.queued(), 0);
}

fn octets(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

fn pieces(effects: &Effects) -> Vec<(bool, &[u8])> {
    effects.transmit.iter().map(|o| (o.header.more_follows(), &o.info[..])).collect()
}

#[test]
fn a_piece_is_cut_to_what_is_carried_as_it_goes_and_goes_again_as_it_went() {
    let mut c = connected(Params { paclen: octets(6), ..windowed(2) });
    c.fit(octets(4));
    let effects = c.send(t0(), Bytes::from_static(b"0123456789abcd"));
    assert_eq!(pieces(&effects), vec![(true, &b"0123"[..]), (true, b"4567")]);
    assert_eq!((c.paclen(), c.queued(), c.unsent()), (octets(4), 2, 1));

    c.fit(octets(3));
    assert_eq!((c.paclen(), c.queued(), c.unsent()), (octets(3), 2, 1));
    let effects = c.t1_expired(t0());
    assert_eq!(pieces(&effects), vec![(true, &b"0123"[..]), (true, b"4567")]);
    let effects = c.on_frame(t0(), &iack(1), Bytes::new());
    assert_eq!(pieces(&effects), vec![(true, &b"89a"[..])]);

    c.fit(octets(1000));
    assert_eq!((c.paclen(), c.queued(), c.unsent()), (octets(6), 1, 1));
    let effects = c.on_frame(t0(), &iack(3), Bytes::new());
    assert_eq!(pieces(&effects), vec![(false, &b"bcd"[..])]);
    assert_eq!((c.queued(), c.unsent()), (0, 0));
}

#[test]
fn what_is_written_before_paclen_changes_goes_at_the_old_paclen_and_the_rest_at_the_new() {
    for (new, after) in
        [(2, vec![(true, &b"ab"[..]), (false, b"cd")]), (6, vec![(false, &b"abcd"[..])])]
    {
        let start = Params { paclen: octets(3), ..windowed(1) };
        let mut c = connected(start.clone());
        let _ = c.send(t0(), Bytes::from_static(b"01234567"));
        let _ = c.retune(t0(), Params { paclen: octets(new), ..start });
        let _ = c.send(t0(), Bytes::from_static(b"abcd"));
        let mut gone = Vec::new();
        for nr in 1..=4 {
            let effects = c.on_frame(t0(), &iack(nr), Bytes::new());
            gone.extend(pieces(&effects).into_iter().map(|(more, data)| (more, data.to_vec())));
        }
        let expected = [vec![(true, &b"345"[..]), (false, b"67")], after].concat();
        let expected: Vec<_> =
            expected.into_iter().map(|(more, data)| (more, data.to_vec())).collect();
        assert_eq!(gone, expected, "a paclen of {new}");
    }
}

#[test]
fn an_empty_message_is_an_information_frame_with_no_octets() {
    let mut c = connected(params());
    let effects = c.send(t0(), Bytes::new());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b""[..])]);
    assert!(!effects.transmit[0].header.more_follows());
    assert_eq!(c.outstanding(), 1);
}

#[test]
fn a_send_while_connecting_is_held_and_goes_when_the_circuit_is_made() {
    let (mut c, _) = connecting(params());
    assert_eq!(c.send(t0(), Bytes::from_static(b"a")), Effects::default());
    assert_eq!(c.queued(), 1);
    assert_eq!(c.t2_expired(), Effects::default());

    let ack = hdr(LOCAL, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
    let effects = c.on_frame(t0(), &ack, Bytes::from_static(&[4]));
    assert_eq!(
        effects.indications,
        vec![Indication::Connected { window: Window::new(4).unwrap() }]
    );
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b"a"[..])]);
    assert_eq!(c.queued(), 0);
    assert_eq!(c.outstanding(), 1);
}

#[test]
fn a_goodbye_while_connecting_waits_for_what_was_held() {
    let (mut c, _) = connecting(params());
    let _ = c.send(t0(), Bytes::from_static(b"greeting"));
    assert_eq!(c.disconnect(), Effects::default());
    assert!(!c.is_closed());

    let ack = hdr(LOCAL, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
    let effects = c.on_frame(t0(), &ack, Bytes::from_static(&[4]));
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b"greeting"[..])]);
    let effects = c.on_frame(t0(), &iack(1), Bytes::new());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]);
}

#[test]
fn a_goodbye_while_connecting_with_nothing_held_closes_at_once() {
    let (mut c, _) = connecting(params());
    let effects = c.disconnect();
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
    assert!(c.is_closed());
}

#[test]
fn a_send_on_a_circuit_not_yet_accepted_does_nothing() {
    let (header, info) = request(4);
    let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), id("NJ7P"), &header, &info, params());
    assert_eq!(c.send(t0(), Bytes::from_static(b"a")), Effects::default());
    assert_eq!(c.t1_expired(t0()), Effects::default());
}

// --- receiving ---

#[test]
fn data_in_order_is_delivered_and_acknowledged_after_t2_or_when_the_window_fills() {
    let mut c = connected(windowed(2));
    let (h, d) = info(0, 0, b"one");
    let effects = c.on_frame(t0(), &h, d);
    assert_eq!(data(&effects), vec![&b"one"[..]]);
    assert_eq!(effects.transmit, vec![]);
    assert_eq!(effects.timers.t2, Some(TimerChange::Start(Duration::from_secs(1))));
    let effects = c.t2_expired();
    assert_eq!(sent(&effects), vec![(0, 1, Opcode::InformationAck, &b""[..])]);
    assert_eq!(effects.timers.t2, None, "it had run out");

    let (h, d) = info(1, 0, b"two");
    let effects = c.on_frame(t0(), &h, d);
    assert_eq!(effects.timers.t2, Some(TimerChange::Start(Duration::from_secs(1))));
    let (h, d) = info(2, 0, b"three");
    let effects = c.on_frame(t0(), &h, d);
    assert_eq!(data(&effects), vec![&b"three"[..]]);
    assert_eq!(sent(&effects), vec![(0, 3, Opcode::InformationAck, &b""[..])]);
    assert_eq!(effects.timers.t2, Some(TimerChange::Stop), "the window filled");
}

#[test]
fn a_frame_ahead_is_kept_and_answered_with_a_nak_and_delivered_in_order_later() {
    let mut c = connected(params());
    let (h, d) = info(1, 0, b"1");
    let effects = c.on_frame(t0(), &h, d);
    assert_eq!(data(&effects), Vec::<&[u8]>::new());
    assert_eq!(effects.transmit.len(), 1);
    assert_eq!(effects.transmit[0].header.opcode(), Opcode::InformationAck);
    assert_eq!(effects.transmit[0].header.rx_seq(), 0);
    assert!(effects.transmit[0].header.nak());
    for (seq, d) in [(3u8, b"3"), (2, b"2"), (1, b"1")] {
        let (h, d) = info(seq, 0, d);
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(effects.transmit.len(), 0, "one NAK for the gap");
    }
    let (h, d) = info(0, 0, b"0");
    let effects = c.on_frame(t0(), &h, d);
    assert_eq!(data(&effects), vec![&b"0"[..], b"1", b"2", b"3"]);
    // Four unacknowledged fills the window: acknowledged at once,
    // with nothing more to ask for.
    assert_eq!(sent(&effects), vec![(0, 4, Opcode::InformationAck, &b""[..])]);
    assert!(!effects.transmit[0].header.nak());
    assert_eq!(c.reseq.occupancy(), 0);
}

#[test]
fn a_new_gap_after_progress_is_naked_again() {
    let mut c = connected(params());
    let (h, d) = info(1, 0, b"1");
    assert!(c.on_frame(t0(), &h, d).transmit[0].header.nak());
    let (h, d) = info(0, 0, b"0");
    assert_eq!(data(&c.on_frame(t0(), &h, d)), vec![&b"0"[..], b"1"]);
    let (h, d) = info(3, 0, b"3");
    let effects = c.on_frame(t0(), &h, d);
    assert_eq!(effects.transmit.len(), 1);
    assert_eq!(effects.transmit[0].header.rx_seq(), 2);
    assert!(effects.transmit[0].header.nak());
}

#[test]
fn a_frame_that_arrives_twice_is_delivered_once_wherever_its_copies_land() {
    let mut c = connected(params());
    let (h, d) = info(1, 0, b"1");
    assert_eq!(data(&c.on_frame(t0(), &h, d)), Vec::<&[u8]>::new());
    // The copy ahead again: kept once, still missing 0.
    let (h, d) = info(1, 0, b"1");
    let effects = c.on_frame(t0(), &h, d);
    assert_eq!(data(&effects), Vec::<&[u8]>::new());
    assert_eq!(effects.transmit.len(), 0, "the gap is NAKed once");
    let (h, d) = info(0, 0, b"0");
    assert_eq!(data(&c.on_frame(t0(), &h, d)), vec![&b"0"[..], b"1"]);
    // Both again, behind now: acknowledged, delivered no more.
    for (seq, d) in [(0u8, b"0"), (1, b"1")] {
        let (h, d) = info(seq, 0, d);
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(data(&effects), Vec::<&[u8]>::new());
        assert_eq!(effects.transmit[0].header.rx_seq(), 2);
        assert!(!effects.transmit[0].header.nak());
    }
    assert_eq!(c.reseq.vr(), crate::seq::wire(2));
    assert_eq!(c.reseq.occupancy(), 0);
}

#[test]
fn a_frame_behind_is_answered_with_an_ack_and_one_beyond_the_window_is_dropped() {
    let mut c = connected(windowed(2));
    let (h, d) = info(0, 0, b"0");
    let _ = c.on_frame(t0(), &h, d);
    let _ = c.t2_expired();
    // Our acknowledgment was lost: the frame again.
    let (h, d) = info(0, 0, b"0");
    let effects = c.on_frame(t0(), &h, d);
    assert_eq!(data(&effects), Vec::<&[u8]>::new());
    assert_eq!(sent(&effects), vec![(0, 1, Opcode::InformationAck, &b""[..])]);
    // Beyond the window: not kept, and answered the same way.
    let (h, d) = info(3, 0, b"3");
    let effects = c.on_frame(t0(), &h, d);
    assert_eq!(sent(&effects), vec![(0, 1, Opcode::InformationAck, &b""[..])]);
    assert_eq!(c.reseq.occupancy(), 0);
}

#[test]
fn a_frame_takes_the_acknowledgment_with_it_when_there_is_one_to_send() {
    let mut c = connected(params());
    let (h, d) = info(0, 0, b"in");
    let _ = c.on_frame(t0(), &h, d);
    let effects = c.send(t0(), Bytes::from_static(b"out"));
    assert_eq!(sent(&effects), vec![(0, 1, Opcode::Information, &b"out"[..])]);
    assert_eq!(effects.timers.t2, Some(TimerChange::Stop));
    // Nothing owed: T2 does not start again for a frame behind.
    let (h, d) = info(0, 0, b"in");
    let effects = c.on_frame(t0(), &h, d);
    assert_eq!(effects.timers.t2, None);
}

#[test]
fn a_frames_own_acknowledgment_counts_and_a_gap_it_reports_is_answered() {
    let mut c = connected(params());
    for d in [b"a", b"b"] {
        let _ = c.send(t0(), Bytes::from_static(d));
    }
    // The far end's frame acknowledges our first and NAKs.
    let (h, d) = info(0, 1, b"x");
    let effects = c.on_frame(t0(), &h.with_flags(false, true, false), d);
    assert_eq!(c.outstanding(), 1);
    assert_eq!(
        sent(&effects),
        vec![(1, 1, Opcode::Information, &b"b"[..])],
        "b again, acknowledging x"
    );
    assert_eq!(data(&effects), vec![&b"x"[..]]);
    assert_eq!(effects.timers.t2, None, "the acknowledgment rode on b");
}

#[test]
fn no_room_is_our_choke_at_once_and_room_again_withdraws_it() {
    let mut c = connected(params());
    let effects = c.room(false);
    assert!(c.choked());
    assert_eq!(effects.transmit.len(), 1);
    assert!(effects.transmit[0].header.choke());
    assert_eq!(effects.transmit[0].header.opcode(), Opcode::InformationAck);
    assert_eq!(c.room(false), Effects::default(), "said once");
    let effects = c.send(t0(), Bytes::from_static(b"a"));
    assert!(effects.transmit[0].header.choke(), "every frame says so");
    let effects = c.room(true);
    assert!(!c.choked());
    assert!(!effects.transmit[0].header.choke());
    // Before the circuit is up, it is only remembered.
    let (mut c, _) = connecting(params());
    assert_eq!(c.room(false), Effects::default());
    assert!(c.choked());
}

#[test]
fn a_far_end_that_ignores_our_choke_is_taken_up_to_a_limit() {
    let mut c = connected(params());
    let _ = c.room(false);
    for n in 0..127 {
        let (header, piece) = info(n, 0, b"x");
        assert_eq!(data(&c.on_frame(t0(), &header, piece)), vec![&b"x"[..]], "frame {n}");
    }
    for n in 127..131 {
        let (header, piece) = info(n, 0, b"y");
        assert_eq!(data(&c.on_frame(t0(), &header, piece)), Vec::<&[u8]>::new(), "frame {n}");
    }
    for n in 131..200 {
        let (header, piece) = info(n, 0, b"z");
        let refused = c.on_frame(t0(), &header, piece);
        assert_eq!(data(&refused), Vec::<&[u8]>::new());
        assert_eq!(sent(&refused), vec![(0, 131, Opcode::InformationAck, &b""[..])]);
        assert!(refused.transmit[0].header.choke());
        assert!(!refused.transmit[0].header.nak());
    }

    let (header, piece) = info(128, 0, b"y");
    let copy = c.on_frame(t0(), &header, piece);
    assert_eq!(sent(&copy), vec![(0, 131, Opcode::InformationAck, &b""[..])]);
    assert!(!copy.transmit[0].header.nak());

    let caught_up = c.room(true);
    assert_eq!(data(&caught_up), vec![&b"y"[..]; 4]);
    assert_eq!(sent(&caught_up), vec![(0, 131, Opcode::InformationAck, &b""[..])]);
    assert!(!caught_up.transmit[0].header.choke());

    let _ = c.room(false);
    let (header, piece) = info(131, 0, b"z");
    assert_eq!(data(&c.on_frame(t0(), &header, piece)), vec![&b"z"[..]]);
}

#[test]
fn what_was_acknowledged_past_the_limit_is_handed_out_when_the_far_end_disconnects() {
    let mut c = connected(params());
    let _ = c.room(false);
    for n in 0..130 {
        let (header, piece) = info(n, 0, b"x");
        let _ = c.on_frame(t0(), &header, piece);
    }
    let ended = c.on_frame(t0(), &hdr(LOCAL, 0, 0, Opcode::DisconnectRequest), Bytes::new());
    assert_eq!(data(&ended), vec![&b"x"[..]; 3]);
    assert_eq!(ended.indications.last(), Some(&Indication::Closed(Closed::Peer)));
}

// --- disconnecting ---

#[test]
fn a_disconnect_waits_for_what_the_session_wrote_to_be_acknowledged() {
    let mut c = connected(params());

    // The session says a greeting and is done with the circuit.
    let effects = c.send(t0(), Bytes::from_static(b"greeting"));
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b"greeting"[..])]);
    let effects = c.disconnect();
    assert_eq!(sent(&effects), vec![], "the far end has not said it has the greeting");
    assert!(c.is_connected());
    assert_eq!(c.outstanding(), 1);

    // The far end acknowledges it: the disconnect request goes now.
    let effects = c.on_frame(t0(), &iack(1), Bytes::new());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]);
    assert!(!c.is_connected());
}

#[test]
fn a_disconnect_waits_for_what_the_far_end_choked() {
    let mut c = connected(params());

    // The far end chokes us, so nothing the session writes goes.
    let choke = iack(0).with_flags(false, false, true);
    let _ = c.on_frame(t0(), &choke, Bytes::new());
    let effects = c.send(t0(), Bytes::from_static(b"greeting"));
    assert_eq!(sent(&effects), vec![], "the far end is choked");
    let effects = c.disconnect();
    assert_eq!(sent(&effects), vec![]);
    assert_eq!(c.queued(), 1, "the greeting is still waiting");

    // The choke lifts: the greeting goes, and the disconnect
    // request waits for its acknowledgment.
    let effects = c.on_frame(t0(), &iack(0), Bytes::new());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b"greeting"[..])]);
    let effects = c.on_frame(t0(), &iack(1), Bytes::new());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]);
}

#[test]
fn an_abort_asks_to_disconnect_at_once_and_drops_what_was_not_acknowledged() {
    let mut c = connected(params());
    let _ = c.room(false);
    for n in 0..130 {
        let (header, piece) = info(n, 0, b"x");
        let _ = c.on_frame(t0(), &header, piece);
    }
    let _ = c.send(t0(), Bytes::from_static(b"greeting"));
    let _ = c.on_frame(t0(), &iack(0).with_flags(false, false, true), Bytes::new());
    let _ = c.send(t0(), Bytes::from_static(b"held back by the choke"));
    assert_eq!((c.outstanding(), c.queued()), (1, 1));

    let effects = c.abort();
    assert_eq!(data(&effects), vec![&b"x"[..]; 3]);
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));
    let effects = c.t1_expired(t0());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]);
    let effects = c.on_frame(t0(), &hdr(LOCAL, 0, 0, Opcode::DisconnectAck), Bytes::new());
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
}

#[test]
fn an_abort_gives_up_a_circuit_still_being_made_whatever_waits_to_go_on_it() {
    let (mut c, _) = Circuit::connect(LOCAL, id("N7LEM"), id("NJ7P-5"), id("NJ7P"), params());
    let _ = c.send(t0(), Bytes::from_static(b"early"));
    assert_eq!(c.abort().indications, vec![Indication::Closed(Closed::Local)]);
}

#[test]
fn nothing_the_session_writes_after_its_goodbye_is_taken() {
    let mut c = connected(params());
    let _ = c.send(t0(), Bytes::from_static(b"greeting"));
    let _ = c.disconnect();

    let effects = c.send(t0(), Bytes::from_static(b"too late"));
    assert_eq!(sent(&effects), vec![]);
    assert_eq!(c.queued(), 0, "the goodbye was the last thing it said");
}

#[test]
fn disconnect_asks_and_the_ack_closes_and_t1_asks_again() {
    let mut c = connected(params());
    let (h, d) = info(0, 0, b"in");
    let _ = c.on_frame(t0(), &h, d);
    let effects = c.disconnect();
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));
    assert_eq!(effects.timers.t2, Some(TimerChange::Stop));
    assert!(!c.is_connected());
    let effects = c.t1_expired(t0());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO * 2)));
    let ack = hdr(LOCAL, 0, 0, Opcode::DisconnectAck);
    let effects = c.on_frame(t0(), &ack, Bytes::new());
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
    assert!(c.is_closed());
    assert_eq!(c.disconnect(), Effects::default());
}

/// Our disconnect request goes again on T1, backing off, and is given
/// up at N2.
#[test]
fn a_disconnect_request_goes_again_on_t1_with_backoff_and_is_given_up_at_n2() {
    let mut c = connected(Params { n2: 2, ..params() });
    let first = c.disconnect();
    assert_eq!(sent(&first), vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]);
    assert_eq!(first.timers.t1, Some(TimerChange::Start(RTO)));
    let effects = c.t1_expired(t0());
    assert_eq!(effects.transmit, first.transmit);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO * 2)));
    let effects = c.t1_expired(t0());
    assert_eq!(effects.transmit, first.transmit);
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO * 4)));
    let effects = c.t1_expired(t0());
    assert_eq!(effects.transmit, vec![]);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Timeout)]);
    assert_eq!(effects.timers.t1, None, "it was not running");
    assert!(c.is_closed());
}

#[test]
fn the_far_ends_disconnect_request_is_acknowledged_and_closes() {
    let request = hdr(LOCAL, 0, 0, Opcode::DisconnectRequest);
    let mut c = connected(params());
    let effects = c.on_frame(t0(), &request, Bytes::new());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectAck, &b""[..])]);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Peer)]);
    // Both asked at once: theirs is acknowledged and ours is done.
    let mut c = connected(params());
    let _ = c.disconnect();
    let effects = c.on_frame(t0(), &request, Bytes::new());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectAck, &b""[..])]);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
    // While their request waits on the session: they gave up.
    let (header, info) = request_from_far_end();
    let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), id("NJ7P"), &header, &info, params());
    let effects = c.on_frame(t0(), &request, Bytes::new());
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Peer)]);
    assert_eq!(Closed::Peer.to_string(), "disconnected by the far end");
}

fn request_from_far_end() -> (TransportHeader, ConnectRequestInfo) {
    request(4)
}

/// A disconnect acknowledgment nobody asked for, or a refusing connect
/// acknowledgment, ends a circuit that is up, as Linux and LinBPQ have
/// it; while our disconnect request is out, the refusal is its answer.
#[test]
fn a_disconnect_ack_or_a_refusal_while_connected_ends_the_circuit() {
    let closed = |why| Effects {
        transmit: vec![],
        timers: Timers { t1: Some(TimerChange::Stop), ..Timers::default() },
        indications: vec![Indication::Closed(why)],
    };
    let refused = hdr(LOCAL, 0, 0, Opcode::ConnectAck).with_flags(false, false, true);
    let ack = hdr(LOCAL, 0, 0, Opcode::DisconnectAck);
    for frame in [&ack, &refused] {
        let mut c = connected(params());
        let _ = c.send(t0(), Bytes::from_static(b"a"));
        let ended = c.on_frame(t0(), frame, Bytes::new());
        assert_eq!(ended, closed(Closed::Peer), "{frame:?}");
        assert_eq!(c.messages_acknowledged(), 0, "{frame:?}");
        assert!(c.is_closed());
    }
    let mut c = connected(params());
    let _ = c.disconnect();
    assert_eq!(c.on_frame(t0(), &refused, Bytes::new()), closed(Closed::Local));
    assert!(c.is_closed());
}

#[test]
fn a_far_end_that_disconnects_before_it_acknowledges_our_data_leaves_it_unacknowledged() {
    let request = hdr(LOCAL, 0, 0, Opcode::DisconnectRequest);
    let mut c = connected(params());
    let _ = c.send(t0(), Bytes::from_static(b"73"));
    let effects = c.on_frame(t0(), &request, Bytes::new());
    assert_eq!(sent(&effects), vec![(0, 0, Opcode::DisconnectAck, &b""[..])]);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Peer)]);
    assert_eq!(c.messages_acknowledged(), 0);
}

#[test]
fn a_disconnect_request_that_overtakes_a_lost_connect_ack_ends_both_circuits() {
    let (mut calling, mut called) = (Circuits::default(), Circuits::default());
    let (ours, asks) = calling.connect(id("N7LEM"), id("W1AW"), id("NJ7P"), params()).unwrap();
    let [request] = &asks.transmit[..] else {
        panic!("one connect request");
    };
    let hears = |circuits: &mut Circuits, from: &str, to: &str, frame: &Outgoing| {
        let info = frame.info.clone();
        circuits.on_frame(t0(), id(from), id(to), &frame.header, info, &params())
    };
    let Demuxed::Asked(theirs, _) = hears(&mut called, "NJ7P", "N7LEM", request) else {
        panic!("a new circuit");
    };
    let _lost = called.drive(theirs, Circuit::accept).unwrap();
    let hangs_up = called.drive(theirs, Circuit::disconnect).unwrap();

    let Demuxed::On { circuit, effects, .. } =
        hears(&mut calling, "N7LEM", "NJ7P", &hangs_up.transmit[0])
    else {
        panic!("our circuit");
    };
    assert_eq!(circuit, ours);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Peer)]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
    let [answer] = &effects.transmit[..] else {
        panic!("one answer");
    };
    assert_eq!(answer.header, reset(ours));

    let Demuxed::On { circuit, effects, .. } = hears(&mut called, "NJ7P", "N7LEM", answer) else {
        panic!("their circuit");
    };
    assert_eq!(circuit, theirs);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
    assert!(calling.is_empty() && called.is_empty());
}

#[test]
fn a_circuit_a_late_copy_of_our_request_made_is_ended_when_it_acknowledges_the_request() {
    let (mut calling, mut called) = (Circuits::default(), Circuits::default());
    let at_the_caller = |circuits: &mut Circuits, frame: &Outgoing| {
        let info = frame.info.clone();
        circuits.on_frame(t0(), id("N7LEM"), id("NJ7P"), &frame.header, info, &params())
    };
    let at_the_called = |circuits: &mut Circuits, frame: &Outgoing| {
        let info = frame.info.clone();
        circuits.on_frame(t0(), id("NJ7P"), id("N7LEM"), &frame.header, info, &params())
    };
    let (ours, asks) = calling.connect(id("N7LEM"), id("W1AW"), id("NJ7P"), params()).unwrap();
    let Demuxed::Asked(first, _) = at_the_called(&mut called, &asks.transmit[0]) else {
        panic!("a new circuit");
    };
    let accepted = called.drive(first, Circuit::accept).unwrap();
    let _ = at_the_caller(&mut calling, &accepted.transmit[0]);
    let Demuxed::On { circuit, effects, .. } = at_the_caller(&mut calling, &accepted.transmit[0])
    else {
        panic!("our circuit");
    };
    assert_eq!((circuit, effects), (ours, Effects::default()));

    let writes = calling.drive(ours, |c| c.send(t0(), Bytes::from_static(b"73"))).unwrap();
    let _ = at_the_called(&mut called, &writes.transmit[0]);
    let Demuxed::AskedAnew { circuit: second, .. } = at_the_called(&mut called, &asks.transmit[0])
    else {
        panic!("the copy of the request makes a circuit");
    };
    let accepted = called.drive(second, Circuit::accept).unwrap();
    let ends_it = TransportHeader::new(second.index, second.id, 0, 0, Opcode::DisconnectRequest);
    assert_eq!(
        at_the_caller(&mut calling, &accepted.transmit[0]),
        Demuxed::Unknown { named: ours, answer: Some(ends_it.clone()) }
    );
    let _ = at_the_called(&mut called, &Outgoing { header: ends_it, info: Bytes::new() });
    assert!(called.is_empty());
}

/// A reset while our connect request is out names the pair the request
/// named, ours, in either place; it ends the circuit.
#[test]
fn a_reset_while_connecting_ends_the_circuit() {
    for header in [reset(LOCAL), TransportHeader::new(0, 0, LOCAL.index, LOCAL.id, Opcode::Reset)] {
        let mut circuits = Circuits::default();
        let ours = opened(&mut circuits, "N7LEM");
        assert_eq!(ours, LOCAL);
        assert_eq!(
            heard(&mut circuits, "W1AW", &header, Bytes::new()),
            Demuxed::Unknown {
                named: CircuitId::new(header.circuit_index(), header.circuit_id()),
                answer: None
            },
            "from another node: {header:?}"
        );
        assert_eq!(
            heard(&mut circuits, "N7LEM", &header, Bytes::new()),
            Demuxed::On {
                circuit: ours,
                local_node: id("NJ7P"),
                effects: Effects {
                    transmit: vec![],
                    timers: Timers { t1: Some(TimerChange::Stop), ..Timers::default() },
                    indications: vec![Indication::Closed(Closed::Peer)],
                },
            },
            "{header:?}"
        );
        assert!(circuits.is_empty());
    }
}

#[test]
fn frames_that_do_not_belong_to_the_state_are_ignored() {
    let mut c = connected(params());
    let cack = hdr(LOCAL, 5, 5, Opcode::ConnectAck);
    assert_eq!(c.on_frame(t0(), &cack, Bytes::new()), Effects::default());
    let (mut c, _) = connecting(params());
    let (h, d) = info(0, 0, b"early");
    assert_eq!(c.on_frame(t0(), &h, d), Effects::default());
    let _ = c.disconnect();
    assert_eq!(c.on_frame(t0(), &cack, Bytes::new()), Effects::default());
}

// --- naming and demultiplexing ---

#[test]
fn names_go_round_and_the_id_skips_zero() {
    let mut names = Allocator::default();
    assert_eq!(
        names.candidates().take(2).collect::<Vec<_>>(),
        vec![CircuitId::new(1, 1), CircuitId::new(2, 2)]
    );
    assert_eq!(names.candidates().next(), Some(CircuitId::new(3, 3)));
    let mut names = Allocator { next_index: 255, next_id: 255 };
    assert_eq!(
        names.candidates().take(2).collect::<Vec<_>>(),
        vec![CircuitId::new(255, 255), CircuitId::new(0, 1)]
    );
    let every: Vec<CircuitId> = Allocator::default().candidates().collect();
    assert_eq!(every.len(), 65280);
    assert_eq!(every.iter().collect::<std::collections::BTreeSet<_>>().len(), 65280);
    assert_eq!(every.iter().filter(|name| name.id == 0).count(), 0);
    assert_eq!(Window::new(0), None);
    assert_eq!(Window::new(128), None);
    assert_eq!(Window::MAX.get(), 127);
    assert_eq!(Window::MAX.to_string(), "127");
}

#[test]
fn circuits_are_found_by_our_name_and_a_request_by_the_far_ends() {
    let mut circuits = Circuits::default();
    let ours = opened(&mut circuits, "N7LEM");
    assert_eq!(ours, CircuitId::new(1, 1));
    let (header, info) = request(4);
    let bytes = Bytes::copy_from_slice(&info.encode());
    let Demuxed::Asked(theirs, asked) = heard(&mut circuits, "N7LEM", &header, bytes.clone())
    else {
        panic!("a new circuit");
    };
    assert_eq!(theirs, CircuitId::new(2, 2));
    assert_eq!(
        asked,
        Asked { node: id("N7LEM"), user: id("N7LEM-3"), window: Window::new(4).unwrap() }
    );
    assert_eq!(circuits.len(), 2);
    // The same request again finds the same circuit.
    let Demuxed::On { circuit: again, effects, .. } =
        heard(&mut circuits, "N7LEM", &header, bytes.clone())
    else {
        panic!("the same circuit");
    };
    assert_eq!(again, theirs);
    assert_eq!(effects, Effects::default(), "still waiting on the session");
    // From another node it is another circuit.
    let Demuxed::Asked(other, _) = heard(&mut circuits, "W1AW", &header, bytes.clone()) else {
        panic!("a new circuit");
    };
    assert_eq!(other, CircuitId::new(3, 3));
    // A request that does not parse names nothing.
    assert_eq!(
        heard(&mut circuits, "W1AW", &header, Bytes::new()),
        Demuxed::Unknown { named: CircuitId::new(7, 9), answer: None }
    );
    let effects = circuits.drive(theirs, Circuit::accept).unwrap();
    assert_eq!(effects.transmit[0].header.tx_seq(), theirs.index);
    assert!(circuits.get(theirs).unwrap().is_connected());
    assert_eq!(circuits.iter().count(), 3);
    // A frame names our circuit.
    let hi = hdr(theirs, 0, 0, Opcode::Information);
    let Demuxed::On { circuit: named, effects, .. } =
        heard(&mut circuits, "N7LEM", &hi, Bytes::from_static(b"hi"))
    else {
        panic!("found");
    };
    assert_eq!(named, theirs);
    assert_eq!(data(&effects), vec![&b"hi"[..]]);
    let stranger = hdr(CircuitId::new(9, 9), 0, 0, Opcode::Information);
    assert_eq!(
        heard(&mut circuits, "N7LEM", &stranger, Bytes::new()),
        Demuxed::Unknown { named: CircuitId::new(9, 9), answer: Some(reset(CircuitId::new(9, 9))) }
    );
}

#[test]
fn a_name_a_circuit_holds_is_not_given_to_another() {
    let mut circuits = Circuits::default();
    let held = made(&mut circuits);
    assert_eq!(held, CircuitId::new(1, 1));
    for _ in 1..65280 {
        let ours = opened(&mut circuits, "W1AW");
        assert_ne!(ours, held);
        let _ = circuits.drive(ours, Circuit::disconnect);
    }
    assert_eq!(circuits.len(), 1);
    assert_eq!(opened(&mut circuits, "W1AW"), CircuitId::new(2, 2));
    let circuit = circuits.get(held).expect("still held");
    assert!(circuit.is_connected());
    assert_eq!(circuit.remote_node(), id("N7LEM"));
    assert_eq!(circuit.remote(), Some(REMOTE));
}

#[test]
fn with_every_name_held_a_circuit_is_refused_until_one_is_free() {
    let mut circuits = Circuits::default();
    let (header, info) = request(4);
    let info = Bytes::copy_from_slice(&info.encode());
    let Demuxed::Asked(theirs, _) = heard(&mut circuits, "N7LEM", &header, info.clone()) else {
        panic!("a new circuit");
    };
    let held: Vec<CircuitId> = (1..65280).map(|_| opened(&mut circuits, "W1AW")).collect();
    assert_eq!(circuits.len(), 65280);
    assert_eq!(
        circuits.connect(id("W1AW"), id("NJ7P-5"), id("NJ7P"), params()).map(|(local, _)| local),
        Err(Full)
    );
    assert_eq!(
        heard(&mut circuits, "W1AW", &header, info.clone()),
        Demuxed::Unknown {
            named: CircuitId::new(7, 9),
            answer: Some(
                TransportHeader::new(7, 9, 0, 0, Opcode::ConnectAck).with_flags(false, false, true)
            ),
        }
    );
    assert_eq!(
        heard(&mut circuits, "N7LEM", &header, info),
        Demuxed::On { circuit: theirs, local_node: id("NJ7P"), effects: Effects::default() },
        "a request repeated finds its circuit"
    );
    assert_eq!(circuits.len(), 65280);
    let freed = held[100];
    let _ = circuits.drive(freed, Circuit::disconnect);
    assert_eq!(opened(&mut circuits, "W1AW"), freed);
}

#[test]
fn a_closed_circuit_is_forgotten() {
    let mut circuits = Circuits::default();
    let ours = opened(&mut circuits, "N7LEM");
    assert!(!circuits.is_empty());
    let refused = hdr(ours, 0, 0, Opcode::ConnectAck).with_flags(false, false, true);
    let Demuxed::On { effects, .. } = heard(&mut circuits, "N7LEM", &refused, Bytes::new()) else {
        panic!("found");
    };
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Refused)]);
    assert!(circuits.is_empty());
    assert_eq!(circuits.drive(ours, Circuit::disconnect), None);
    // Given up on by the session, likewise.
    let ours = opened(&mut circuits, "N7LEM");
    let effects = circuits.drive(ours, Circuit::disconnect).unwrap();
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
    assert!(circuits.is_empty());
}

// --- two ends against each other ---

/// One end with its timers, as the router would keep them.
struct End {
    circuit: Circuit,
    t1: Option<Duration>,
    t2: Option<Duration>,
    heard: Vec<Indication>,
}

impl End {
    fn new(circuit: Circuit, effects: Effects) -> (Self, Vec<Outgoing>) {
        let mut end = Self { circuit, t1: None, t2: None, heard: Vec::new() };
        let out = end.note(effects);
        (end, out)
    }

    fn note(&mut self, effects: Effects) -> Vec<Outgoing> {
        for (slot, change) in [(&mut self.t1, effects.timers.t1), (&mut self.t2, effects.timers.t2)]
        {
            match change {
                Some(TimerChange::Start(after)) => *slot = Some(after),
                Some(TimerChange::Stop) => *slot = None,
                None => {}
            }
        }
        self.heard.extend(effects.indications);
        effects.transmit
    }

    fn act(&mut self, act: impl FnOnce(&mut Circuit) -> Effects) -> Vec<Outgoing> {
        let effects = act(&mut self.circuit);
        self.note(effects)
    }

    fn take(&mut self) -> Vec<Indication> {
        std::mem::take(&mut self.heard)
    }

    fn hear(
        &mut self,
        now: Instant,
        frames: Vec<Outgoing>,
        lose: &mut impl FnMut(&Outgoing) -> bool,
    ) -> Vec<Outgoing> {
        let mut answers = Vec::new();
        for out in frames {
            if lose(&out) {
                continue;
            }
            answers.extend(self.act(|c| c.on_frame(now, &out.header, out.info)));
        }
        answers
    }

    fn t2_expiry(&mut self) -> Option<Vec<Outgoing>> {
        self.t2.take().map(|_| self.act(Circuit::t2_expired))
    }
}

fn call(a_params: Params, b_params: Params) -> (End, End, Asked) {
    let (a_circuit, effects) =
        Circuit::connect(CircuitId::new(1, 1), id("B"), id("A-5"), id("A"), a_params);
    let (a, to_b) = End::new(a_circuit, effects);
    let request = &to_b[0];
    let info = ConnectRequestInfo::parse(&request.info).unwrap();
    let (b_circuit, asked) =
        Circuit::answer(CircuitId::new(7, 7), id("A"), id("B"), &request.header, &info, b_params);
    let (b, _) = End::new(b_circuit, Effects::default());
    (a, b, asked)
}

/// Every frame reaches the other end, but those `lose` says, until
/// both are quiet; then T2 fires where it runs, and the exchange
/// that starts goes on the same way.
fn exchange(
    a: &mut End,
    b: &mut End,
    now: Instant,
    mut to_b: Vec<Outgoing>,
    mut to_a: Vec<Outgoing>,
    lose: &mut impl FnMut(&Outgoing) -> bool,
) {
    loop {
        while !to_b.is_empty() || !to_a.is_empty() {
            let next_to_a = b.hear(now, std::mem::take(&mut to_b), lose);
            to_b = a.hear(now, std::mem::take(&mut to_a), lose);
            to_a = next_to_a;
        }
        let (from_a, from_b) = (a.t2_expiry(), b.t2_expiry());
        if from_a.is_none() && from_b.is_none() {
            return;
        }
        to_b.extend(from_a.into_iter().flatten());
        to_a.extend(from_b.into_iter().flatten());
    }
}

fn first_of_two_lost(a: &mut End, b: &mut End, now: Instant) {
    let mut lost = 0;
    let mut to_b = a.act(|c| c.send(now, Bytes::from_static(b"hello")));
    to_b.extend(a.act(|c| c.send(now, Bytes::from_static(b"world"))));
    let mut lose_first_data = |out: &Outgoing| {
        let first = out.header.opcode() == Opcode::Information && out.header.tx_seq() == 0;
        if first && lost == 0 {
            lost += 1;
            return true;
        }
        false
    };
    exchange(a, b, now, to_b, vec![], &mut lose_first_data);
    assert_eq!(
        b.take(),
        vec![
            Indication::Data { data: Bytes::from_static(b"hello"), more_follows: false },
            Indication::Data { data: Bytes::from_static(b"world"), more_follows: false },
        ]
    );
    assert_eq!(a.circuit.outstanding(), 0, "both acknowledged");
    assert_eq!(a.t1, None);
}

fn reply_heard(a: &mut End, b: &mut End, now: Instant) {
    let to_a = b.act(|c| c.send(now, Bytes::from_static(b"reply")));
    assert_eq!(to_a.len(), 1);
    exchange(a, b, now, vec![], to_a, &mut |_| false);
    assert_eq!(
        a.take(),
        vec![Indication::Data { data: Bytes::from_static(b"reply"), more_follows: false }]
    );
    assert_eq!(b.circuit.outstanding(), 0);
}

fn held_while_choked(a: &mut End, b: &mut End, now: Instant) {
    let to_a = b.act(|c| c.room(false));
    exchange(a, b, now, vec![], to_a, &mut |_| false);
    assert!(a.circuit.peer_choked());
    let to_b = a.act(|c| c.send(now, Bytes::from_static(b"later")));
    assert!(to_b.is_empty());
    assert_eq!(a.circuit.queued(), 1);
    let to_a = b.act(|c| c.room(true));
    exchange(a, b, now, vec![], to_a, &mut |_| false);
    assert_eq!(
        b.take(),
        vec![Indication::Data { data: Bytes::from_static(b"later"), more_follows: false }]
    );
    assert_eq!(a.circuit.queued(), 0);
    assert_eq!(a.circuit.outstanding(), 0);
}

#[test]
fn two_circuits_connect_exchange_data_with_a_lost_frame_choke_and_disconnect() {
    let now = t0();

    // A asks; B is offered the request and takes it.
    let (mut a, mut b, asked) = call(windowed(2), windowed(4));
    assert_eq!(asked, Asked { node: id("A"), user: id("A-5"), window: Window::new(2).unwrap() });
    let to_a = b.act(Circuit::accept);
    exchange(&mut a, &mut b, now, vec![], to_a, &mut |_| false);
    assert_eq!(a.take(), vec![Indication::Connected { window: Window::new(2).unwrap() }]);
    assert!(a.circuit.is_connected() && b.circuit.is_connected());
    assert_eq!(a.circuit.remote(), Some(CircuitId::new(7, 7)));
    assert_eq!(b.circuit.remote(), Some(CircuitId::new(1, 1)));
    assert_eq!((a.t1, b.t1), (None, None));

    // A sends two frames; the first is lost.  B's NAK on the
    // second brings the first again, and both arrive in order.
    first_of_two_lost(&mut a, &mut b, now);

    // B answers, in three pieces at its paclen; A hears them in order.
    reply_heard(&mut a, &mut b, now);

    // B has no room: A's next frame waits; room again lets it go.
    held_while_choked(&mut a, &mut b, now);

    // A hangs up.
    let to_b = a.act(Circuit::disconnect);
    exchange(&mut a, &mut b, now, to_b, vec![], &mut |_| false);
    assert_eq!(a.take(), vec![Indication::Closed(Closed::Local)]);
    assert_eq!(b.take(), vec![Indication::Closed(Closed::Peer)]);
    assert!(a.circuit.is_closed() && b.circuit.is_closed());
    assert_eq!((a.t1, a.t2, b.t1, b.t2), (None, None, None, None));
}

#[test]
fn a_lost_acknowledgment_is_recovered_by_t1() {
    let now = t0();
    let (mut a, mut b, _) = call(windowed(2), windowed(2));
    let to_a = b.act(Circuit::accept);
    exchange(&mut a, &mut b, now, vec![], to_a, &mut |_| false);
    assert_eq!(a.take().len(), 1);
    assert_eq!(b.take(), vec![]);

    // B's acknowledgment is lost.  A's T1 sends the frame again;
    // B, behind, acknowledges again; A is clear.
    let to_b = a.act(|c| c.send(now, Bytes::from_static(b"once")));
    let mut lose_acks = |out: &Outgoing| out.header.opcode() == Opcode::InformationAck;
    exchange(&mut a, &mut b, now, to_b, vec![], &mut lose_acks);
    assert_eq!(b.take().len(), 1);
    assert_eq!(a.circuit.outstanding(), 1);
    assert_eq!(a.t1, Some(RTO));
    let to_b = a.act(|c| c.t1_expired(now));
    assert_eq!(a.t1, Some(RTO * 2));
    exchange(&mut a, &mut b, now, to_b, vec![], &mut |_| false);
    assert_eq!(b.take(), vec![], "not delivered twice");
    assert_eq!(a.circuit.outstanding(), 0);
    assert_eq!(a.t1, None);
}

// --- theorems ---

mod theorems {
    use super::*;
    use proptest::prelude::*;

    #[derive(Debug, Clone)]
    enum Step {
        Send(u8),
        PeerAck { ahead: u8, nak: bool, choke: bool },
        PeerData { ahead: u8, nr_ahead: u8 },
        PeerAgain,
        T1,
        T2,
        Room(bool),
    }

    fn any_step() -> impl Strategy<Value = Step> {
        prop_oneof![
            3 => (1u8..=3).prop_map(Step::Send),
            3 => (0u8..=5, any::<bool>(), any::<bool>())
                .prop_map(|(ahead, nak, choke)| Step::PeerAck { ahead, nak, choke }),
            3 => (0u8..=6, 0u8..=5).prop_map(|(ahead, nr_ahead)| Step::PeerData { ahead, nr_ahead }),
            2 => Just(Step::PeerAgain),
            1 => Just(Step::T1),
            1 => Just(Step::T2),
            1 => any::<bool>().prop_map(Step::Room),
        ]
    }

    proptest! {
        #[test]
        fn the_window_holds_and_data_is_delivered_in_order_once(
            steps in prop::collection::vec(any_step(), 0..60),
            window in 1u8..=4,
        ) {
            let mut c = connected(Params {
                n2: 100,
                ..windowed(window)
            });
            let now = t0();
            let mut delivered: u8 = 0;
            let mut peer_vs: u8 = 0;
            for step in steps {
                let effects = match step {
                    Step::Send(n) => {
                        let mut e = Effects::default();
                        for _ in 0..n {
                            e.transmit.extend(c.send(now, Bytes::from_static(b"x")).transmit);
                        }
                        e
                    }
                    Step::PeerAck { ahead, nak, choke } => {
                        let nr = c.unacked.va().advance(ahead).value();
                        c.on_frame(now, &iack(nr).with_flags(false, nak, choke), Bytes::new())
                    }
                    Step::PeerData { ahead, nr_ahead } => {
                        let seq = peer_vs.wrapping_add(ahead);
                        let nr = c.unacked.va().advance(nr_ahead).value();
                        let h = hdr(LOCAL, seq, nr, Opcode::Information);
                        let e = c.on_frame(now, &h, Bytes::from_static(b"y"));
                        // The far end sends in order from its side; what
                        // arrives ahead of that is the reordering we chose.
                        if ahead == 0 {
                            peer_vs = peer_vs.wrapping_add(1);
                        }
                        e
                    }
                    Step::PeerAgain => {
                        // The last in-order frame once more, as a
                        // retransmission after a lost acknowledgment
                        // or a channel that delivers twice would.
                        if peer_vs == 0 {
                            Effects::default()
                        } else {
                            let h = hdr(LOCAL, peer_vs.wrapping_sub(1), c.unacked.va().value(), Opcode::Information);
                            c.on_frame(now, &h, Bytes::from_static(b"y"))
                        }
                    }
                    Step::T1 => {
                        if c.t1_running { c.t1_expired(now) } else { Effects::default() }
                    }
                    Step::T2 => {
                        if c.t2_running { c.t2_expired() } else { Effects::default() }
                    }
                    Step::Room(has_room) => c.room(has_room),
                };
                for i in &effects.indications {
                    match i {
                        Indication::Data { .. } => delivered = delivered.wrapping_add(1),
                        other => prop_assert!(false, "{other:?}"),
                    }
                }
                prop_assert!(c.is_connected());
                prop_assert_eq!(c.unacked.vs().distance_from(c.unacked.va()), c.unacked.outstanding());
                prop_assert!(c.outstanding() <= window);
                prop_assert!(c.queued() == 0 || c.outstanding() == window || c.peer_choked());
                prop_assert_eq!(c.t1_running, !c.unacked.is_empty() || (c.peer_choked() && c.queued() > 0));
                prop_assert_eq!(c.reseq.vr().value(), delivered, "delivered in order, once");
                prop_assert_eq!(c.reseq.read(), c.reseq.vr(), "every frame taken as it arrives");
                for seq in c.reseq.kept() {
                    let ahead = seq.distance_from(c.reseq.vr());
                    prop_assert!(ahead >= 1 && ahead < window);
                }
                prop_assert!(c.reseq.vr().distance_from(c.last_acked) < window);
                for out in &effects.transmit {
                    prop_assert_eq!(out.header.choke(), c.choked());
                    prop_assert_eq!(out.header.circuit_index(), REMOTE.index);
                }
            }
        }
    }
}

// --- two circuits over a faulty channel ---

mod paired {
    use super::*;
    use crate::tests::strategy;
    use proptest::prelude::*;

    /// What the schedule does next; `true` names A, `false` B.
    #[derive(Debug, Clone)]
    enum Step {
        /// That end's session writes its next piece.
        Write(bool),
        /// The oldest frame in flight to that end arrives.
        Deliver(bool),
        /// It is lost.
        Drop(bool),
        /// It arrives and stays in flight, to arrive again.
        Duplicate(bool),
        /// That end's T1 runs out, if running.
        T1(bool),
        /// That end's T2 runs out, if running.
        T2(bool),
        /// B's session has room, or has none.
        Room(bool),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            3 => any::<bool>().prop_map(Step::Write),
            6 => any::<bool>().prop_map(Step::Deliver),
            1 => any::<bool>().prop_map(Step::Drop),
            1 => any::<bool>().prop_map(Step::Duplicate),
            1 => any::<bool>().prop_map(Step::T1),
            1 => any::<bool>().prop_map(Step::T2),
            1 => any::<bool>().prop_map(Step::Room),
        ]
    }

    /// One end, what its session wrote and what it was handed.
    struct Side {
        end: End,
        written: Vec<u32>,
        delivered: Vec<u32>,
        closed: bool,
    }

    impl Side {
        fn new(end: End) -> Self {
            Self { end, written: Vec::new(), delivered: Vec::new(), closed: false }
        }

        fn act(&mut self, act: impl FnOnce(&mut Circuit) -> Effects) -> Vec<Outgoing> {
            let out = self.end.act(act);
            for indication in self.end.take() {
                match indication {
                    Indication::Data { data, .. } => self
                        .delivered
                        .push(u32::from_be_bytes(data[..].try_into().expect("four bytes"))),
                    Indication::Closed(_) => self.closed = true,
                    Indication::Connected { .. } => {}
                }
            }
            out
        }
    }

    /// A and B connected over a clean channel, each end's frames in
    /// flight to the other in order, oldest first.
    struct Pair {
        a: Side,
        b: Side,
        to_a: VecDeque<Outgoing>,
        to_b: VecDeque<Outgoing>,
        next: u32,
        now: Instant,
    }

    impl Pair {
        fn new(window: u8) -> Self {
            let now = t0();
            let params = Params { n2: 10, ..windowed(window) };
            let (mut a, mut b, _) = call(params.clone(), params);
            let to_a = b.act(Circuit::accept);
            exchange(&mut a, &mut b, now, vec![], to_a, &mut |_| false);
            a.take();
            b.take();
            assert!(a.circuit.is_connected() && b.circuit.is_connected());
            Self {
                a: Side::new(a),
                b: Side::new(b),
                to_a: VecDeque::new(),
                to_b: VecDeque::new(),
                next: 0,
                now,
            }
        }

        /// Hand the end `at_a` names `act`, and put what it sends in
        /// flight to the other.
        fn act(&mut self, at_a: bool, act: impl FnOnce(&mut Circuit) -> Effects) {
            let (side, air) =
                if at_a { (&mut self.a, &mut self.to_b) } else { (&mut self.b, &mut self.to_a) };
            air.extend(side.act(act));
        }

        fn step(&mut self, step: &Step) {
            let now = self.now;
            match *step {
                Step::Write(at_a) => self.write(at_a),
                Step::Deliver(to_a) => self.deliver(to_a, false),
                Step::Duplicate(to_a) => self.deliver(to_a, true),
                Step::Drop(to_a) => {
                    self.air(to_a).pop_front();
                }
                Step::T1(at_a) => self.expire(at_a, |end| &mut end.t1, |c| c.t1_expired(now)),
                Step::T2(at_a) => self.expire(at_a, |end| &mut end.t2, Circuit::t2_expired),
                Step::Room(has_room) => self.act(false, |c| c.room(has_room)),
            }
        }

        fn write(&mut self, at_a: bool) {
            let now = self.now;
            let piece = Bytes::copy_from_slice(&self.next.to_be_bytes());
            let side = if at_a { &mut self.a } else { &mut self.b };
            side.written.push(self.next);
            self.next += 1;
            self.act(at_a, |c| c.send(now, piece));
        }

        fn air(&mut self, to_a: bool) -> &mut VecDeque<Outgoing> {
            if to_a { &mut self.to_a } else { &mut self.to_b }
        }

        fn deliver(&mut self, to_a: bool, keep: bool) {
            let now = self.now;
            let air = self.air(to_a);
            let frame = if keep { air.front().cloned() } else { air.pop_front() };
            if let Some(frame) = frame {
                self.act(to_a, |c| c.on_frame(now, &frame.header, frame.info));
            }
        }

        fn expire(
            &mut self,
            at_a: bool,
            timer: impl FnOnce(&mut End) -> &mut Option<Duration>,
            act: impl FnOnce(&mut Circuit) -> Effects,
        ) {
            if timer(self.end_mut(at_a)).take().is_some() {
                self.act(at_a, act);
            }
        }

        fn end_mut(&mut self, at_a: bool) -> &mut End {
            if at_a { &mut self.a.end } else { &mut self.b.end }
        }

        fn end(&self, at_a: bool) -> &End {
            if at_a { &self.a.end } else { &self.b.end }
        }

        /// Pass everything in flight until the air is quiet, ending
        /// T2 where it holds an acknowledgment back.
        fn settle(&mut self) {
            for _ in 0..10_000 {
                let Some(step) = self.pending() else {
                    return;
                };
                self.step(&step);
            }
            panic!("the air never went quiet");
        }

        fn pending(&self) -> Option<Step> {
            if !self.to_b.is_empty() {
                return Some(Step::Deliver(false));
            }
            if !self.to_a.is_empty() {
                return Some(Step::Deliver(true));
            }
            [true, false].into_iter().find(|&at_a| self.end(at_a).t2.is_some()).map(Step::T2)
        }
    }

    /// Everything said by `from` reached `to` in order, once; and, with
    /// neither end closed, nothing was skipped.
    fn check(from: &Side, to: &Side) -> Result<(), TestCaseError> {
        prop_assert!(
            to.delivered.windows(2).all(|w| w[0] < w[1]),
            "out of order or repeated: {:?}",
            to.delivered
        );
        prop_assert!(to.delivered.iter().all(|n| from.written.contains(n)));
        if !from.closed && !to.closed {
            prop_assert_eq!(&to.delivered[..], &from.written[..to.delivered.len()]);
        }
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

        /// Two circuits over a channel that loses and repeats frames
        /// but keeps each direction in order: each end hands its
        /// session an in-order run of what the other wrote, nothing
        /// repeated, and neither holds more outstanding than its
        /// window.  Left to run once the channel stops losing frames
        /// and B has room, everything written arrives unless a
        /// circuit gave up.
        #[test]
        fn two_circuits_deliver_in_order_once_over_a_faulty_channel(
            steps in prop::collection::vec(step(), 0..120),
            window in 1u8..=8,
        ) {
            let mut pair = Pair::new(window);
            for step in &steps {
                pair.step(step);
                check(&pair.a, &pair.b)?;
                check(&pair.b, &pair.a)?;
                prop_assert!(pair.a.end.circuit.outstanding() <= window);
                prop_assert!(pair.b.end.circuit.outstanding() <= window);
            }
            pair.step(&Step::Room(true));
            for _ in 0..64 {
                pair.settle();
                let Some(at_a) = [true, false].into_iter().find(|&at_a| pair.end(at_a).t1.is_some()) else {
                    break;
                };
                pair.step(&Step::T1(at_a));
            }
            if !pair.a.closed && !pair.b.closed {
                prop_assert_eq!(&pair.b.delivered, &pair.a.written);
                prop_assert_eq!(&pair.a.delivered, &pair.b.written);
            }
        }
    }
}

// --- resets: the far end does not have the circuit ---

/// Our circuit to N7LEM, made: its far end is REMOTE.
fn made(circuits: &mut Circuits) -> CircuitId {
    made_by(circuits, "N7LEM", "N7LEM")
}

fn made_by(circuits: &mut Circuits, dialled: &str, answering: &str) -> CircuitId {
    let ours = opened(circuits, dialled);
    let ack = hdr(ours, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
    let Demuxed::On { effects, .. } = heard(circuits, answering, &ack, Bytes::from_static(&[4]))
    else {
        panic!("our circuit");
    };
    assert!(matches!(effects.indications[..], [Indication::Connected { .. }]));
    ours
}

fn reset(pair: CircuitId) -> TransportHeader {
    TransportHeader::new(pair.index, pair.id, pair.index, pair.id, Opcode::Reset)
}

#[test]
fn a_frame_for_no_circuit_is_answered_with_a_reset_naming_the_pair_it_named() {
    let mut circuits = Circuits::default();
    let named = CircuitId::new(9, 7);
    for opcode in [Opcode::Information, Opcode::InformationAck, Opcode::DisconnectRequest] {
        let header = hdr(named, 3, 4, opcode);
        assert_eq!(
            heard(&mut circuits, "N7LEM", &header, Bytes::new()),
            Demuxed::Unknown { named, answer: Some(reset(named)) },
            "{opcode:?}"
        );
    }
}

#[test]
fn a_reset_or_a_disconnect_ack_for_no_circuit_is_not_answered() {
    let mut circuits = Circuits::default();
    let named = CircuitId::new(9, 7);
    for header in [reset(named), hdr(named, 0, 0, Opcode::DisconnectAck)] {
        assert_eq!(
            heard(&mut circuits, "N7LEM", &header, Bytes::new()),
            Demuxed::Unknown { named, answer: None }
        );
    }
}

#[test]
fn a_connect_ack_for_a_call_given_up_is_answered_by_disconnecting_the_circuit_it_made() {
    let mut circuits = Circuits::default();
    let (ours, _) = circuits.connect(id("N7LEM"), id("N7LEM"), id("NJ7P"), params()).unwrap();
    let given_up = circuits.drive(ours, Circuit::disconnect).unwrap();
    assert_eq!(given_up.transmit, vec![]);
    assert_eq!(given_up.indications, vec![Indication::Closed(Closed::Local)]);
    let late = hdr(ours, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
    let goodbye = hdr(REMOTE, 0, 0, Opcode::DisconnectRequest);
    assert_eq!(
        heard(&mut circuits, "N7LEM", &late, Bytes::from_static(&[4])),
        Demuxed::Unknown { named: ours, answer: Some(goodbye) }
    );
}

#[test]
fn a_reset_closes_the_circuit_whose_far_end_it_names() {
    let mut circuits = Circuits::default();
    let ours = made(&mut circuits);
    // From another node, or naming another pair, it is not ours.
    assert_eq!(
        heard(&mut circuits, "W1AW", &reset(REMOTE), Bytes::new()),
        Demuxed::Unknown { named: REMOTE, answer: None }
    );
    let other = CircuitId::new(11, 21);
    assert_eq!(
        heard(&mut circuits, "N7LEM", &reset(other), Bytes::new()),
        Demuxed::Unknown { named: other, answer: None }
    );
    let Demuxed::On { circuit: closed, effects, .. } =
        heard(&mut circuits, "N7LEM", &reset(REMOTE), Bytes::new())
    else {
        panic!("our circuit");
    };
    assert_eq!(closed, ours);
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Reset)]);
    assert_eq!(effects.transmit, vec![]);
    assert_eq!(circuits.len(), 0);
}

#[test]
fn a_reset_while_disconnecting_is_the_disconnect_done() {
    let mut circuits = Circuits::default();
    let ours = made(&mut circuits);
    let _ = circuits.drive(ours, Circuit::disconnect);
    let Demuxed::On { effects, .. } = heard(&mut circuits, "N7LEM", &reset(REMOTE), Bytes::new())
    else {
        panic!("our circuit");
    };
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
    assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
}

/// A reset naming the far end's pair only in its sequence bytes, or
/// only in its index and id bytes, closes the circuit.
#[test]
fn a_reset_naming_the_pair_in_either_place_closes_the_circuit() {
    for header in [
        TransportHeader::new(0, 0, REMOTE.index, REMOTE.id, Opcode::Reset),
        TransportHeader::new(REMOTE.index, REMOTE.id, 0, 0, Opcode::Reset),
    ] {
        let mut circuits = Circuits::default();
        let ours = made(&mut circuits);
        let Demuxed::On { circuit: closed, effects, .. } =
            heard(&mut circuits, "N7LEM", &header, Bytes::new())
        else {
            panic!("our circuit: {header:?}");
        };
        assert_eq!(closed, ours);
        assert_eq!(effects.indications, vec![Indication::Closed(Closed::Reset)]);
        assert_eq!(effects.transmit, vec![]);
        assert_eq!(circuits.len(), 0);
    }
}

#[test]
fn a_closed_circuit_refuses_nothing_and_a_refusal_to_it_ends_nothing() {
    let (header, info) = request(4);
    let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), id("NJ7P"), &header, &info, params());
    let _ = c.refuse();
    assert!(c.is_closed());
    assert_eq!(c.refuse(), Effects::default());
    let choked = hdr(CircuitId::new(7, 9), LOCAL.index, LOCAL.id, Opcode::ConnectAck)
        .with_flags(false, false, true);
    assert_eq!(c.on_frame(t0(), &choked, Bytes::new()), Effects::default());
    assert!(c.is_closed());
}

fn strangers(named: CircuitId) -> Vec<(TransportHeader, Bytes)> {
    vec![
        (hdr(named, 0, 0, Opcode::Information), Bytes::from_static(b"not yours")),
        (hdr(named, 0, 0, Opcode::InformationAck), Bytes::new()),
        (hdr(named, 0, 0, Opcode::DisconnectRequest), Bytes::new()),
        (hdr(named, 0, 0, Opcode::DisconnectAck), Bytes::new()),
        (hdr(named, 0, 0, Opcode::ConnectAck).with_flags(false, false, true), Bytes::new()),
    ]
}

fn deaf_to(circuits: &mut Circuits, from: &str, named: CircuitId) {
    for (header, info) in strangers(named) {
        let answer = (header.opcode() != Opcode::DisconnectAck).then(|| reset(named));
        assert_eq!(
            heard(circuits, from, &header, info),
            Demuxed::Unknown { named, answer },
            "{:?} from {from}",
            header.opcode()
        );
        assert!(circuits.get(named).expect("still held").is_connected());
    }
}

fn delivered(circuits: &mut Circuits, from: &str, named: CircuitId, seq: u8) -> Vec<u8> {
    let header = hdr(named, seq, 0, Opcode::Information);
    let Demuxed::On { circuit: local, effects, .. } =
        heard(circuits, from, &header, Bytes::from_static(b"hi"))
    else {
        panic!("{from} drives {named}");
    };
    assert_eq!(local, named);
    data(&effects).concat()
}

#[test]
fn a_circuit_asked_for_hears_only_the_node_that_asked() {
    let mut circuits = Circuits::default();
    let (header, info) = request(4);
    let info = Bytes::copy_from_slice(&info.encode());
    let Demuxed::Asked(theirs, _) = heard(&mut circuits, "N7LEM", &header, info) else {
        panic!("a new circuit");
    };
    let _ = circuits.drive(theirs, Circuit::accept);
    deaf_to(&mut circuits, "W1AW", theirs);
    assert_eq!(delivered(&mut circuits, "N7LEM", theirs, 0), b"hi");
}

#[test]
fn a_circuit_asked_of_us_speaks_from_the_callsign_dialled() {
    let mut circuits = Circuits::default();
    let (header, info) = request(4);
    let info = Bytes::copy_from_slice(&info.encode());
    let Demuxed::Asked(theirs, _) = heard_at(&mut circuits, "N7LEM", "NJ7P-2", &header, info)
    else {
        panic!("a new circuit");
    };
    assert_eq!(circuits.get(theirs).expect("held").local_node(), id("NJ7P-2"));
    let _ = circuits.drive(theirs, Circuit::accept);
    let bye = hdr(theirs, 0, 0, Opcode::DisconnectRequest);
    let Demuxed::On { circuit, local_node, effects } =
        heard_at(&mut circuits, "N7LEM", "NJ7P-2", &bye, Bytes::new())
    else {
        panic!("{theirs} is held");
    };
    assert_eq!((circuit, local_node), (theirs, id("NJ7P-2")));
    assert_eq!(effects.indications, vec![Indication::Closed(Closed::Peer)]);
    assert!(circuits.get(theirs).is_none());
}

#[test]
fn a_circuit_we_open_speaks_from_our_node() {
    let mut circuits = Circuits::default();
    let ours = opened(&mut circuits, "N7LEM-7");
    assert_eq!(circuits.get(ours).expect("held").local_node(), id("NJ7P"));
    let (c, _) = connecting(params());
    assert_eq!(c.local_node(), id("NJ7P"));
}

#[test]
fn a_circuit_we_asked_for_hears_the_node_dialled_and_once_it_speaks_only_it() {
    let mut circuits = Circuits::default();
    let ours = made(&mut circuits);
    assert_eq!(delivered(&mut circuits, "N7LEM", ours, 0), b"hi");
    deaf_to(&mut circuits, "W1AW", ours);
    assert_eq!(delivered(&mut circuits, "N7LEM", ours, 1), b"hi");
}

#[test]
fn a_linbpq_application_answers_from_its_callsign_and_speaks_from_its_node() {
    let mut circuits = Circuits::default();
    let ours = made_by(&mut circuits, "N7LEM-7", "N7LEM-7");
    assert_eq!(delivered(&mut circuits, "N7LEM", ours, 0), b"hi");
    assert_eq!(delivered(&mut circuits, "N7LEM-7", ours, 1), b"hi");
    deaf_to(&mut circuits, "W1AW", ours);
    assert_eq!(delivered(&mut circuits, "N7LEM", ours, 2), b"hi");
    assert_eq!(circuits.get(ours).expect("held").remote_node(), id("N7LEM-7"));
}

#[test]
fn an_acknowledgment_from_a_node_other_than_dialled_fixes_that_node() {
    let mut circuits = Circuits::default();
    let ours = made_by(&mut circuits, "N7LEM-7", "N7LEM");
    deaf_to(&mut circuits, "W1AW", ours);
    assert_eq!(delivered(&mut circuits, "N7LEM", ours, 0), b"hi");
    assert_eq!(delivered(&mut circuits, "N7LEM-7", ours, 1), b"hi");
}

fn choking(c: &mut Circuit, nr: u8, choke: bool) -> Effects {
    let ack = hdr(LOCAL, 0, nr, Opcode::InformationAck).with_flags(false, false, choke);
    c.on_frame(t0(), &ack, Bytes::new())
}

#[test]
fn a_busy_time_asked_for_is_how_long_a_choke_is_waited_on() {
    let busy = Duration::from_secs(30);
    let mut c = connected(Params { busy: Some(busy), ..params() });
    let choked = choking(&mut c, 0, true);
    assert_eq!(choked.timers.busy, Some(TimerChange::Start(busy)));
    let held = c.send(t0(), Bytes::from_static(b"hello"));
    assert_eq!((held.transmit, held.timers.t1), (vec![], None));
    let over = c.busy_expired(t0());
    assert_eq!(over.transmit.len(), 1);
    assert_eq!(over.transmit[0].info, Bytes::from_static(b"hello"));
    assert_eq!(choking(&mut c, 1, true).timers.busy, Some(TimerChange::Start(busy)));
    assert_eq!(choking(&mut c, 1, false).timers.busy, Some(TimerChange::Stop));
    assert_eq!(choking(&mut c, 1, false).timers.busy, None);
}

#[test]
fn a_far_end_that_goes_on_choking_does_not_put_off_a_goodbye() {
    let busy = Duration::from_secs(30);
    let mut c = connected(Params { busy: Some(busy), n2: 1, ..params() });
    let _ = choking(&mut c, 0, true);
    let _ = c.send(t0(), Bytes::from_static(b"hello"));
    assert_eq!(choking(&mut c, 0, true).timers.busy, Some(TimerChange::Start(busy)));
    let _ = c.disconnect();
    assert_eq!(choking(&mut c, 0, true).timers.busy, None);

    let over = c.busy_expired(t0());
    assert_eq!(sent(&over), vec![(0, 0, Opcode::Information, &b"hello"[..])]);
    assert_eq!(choking(&mut c, 0, true).timers.busy, Some(TimerChange::Start(busy)));
    let _ = c.t1_expired(t0());
    let given_up = c.t1_expired(t0());
    assert_eq!(given_up.indications, vec![Indication::Closed(Closed::Timeout)]);
}

#[test]
fn a_t1_expiry_does_not_end_a_choke_with_a_busy_time_of_its_own() {
    let mut c = connected(Params { busy: Some(Duration::from_secs(30)), ..windowed(1) });
    let _ = c.send(t0(), Bytes::from_static(b"one"));
    let _ = c.send(t0(), Bytes::from_static(b"two"));
    let _ = choking(&mut c, 0, true);
    let again = c.t1_expired(t0());
    assert_eq!(again.transmit.len(), 1);
    assert!(choking(&mut c, 1, true).transmit.is_empty(), "the second waits for the choke");
}

#[test]
fn a_circuit_idle_for_as_long_as_it_may_be_is_disconnected_and_says_so() {
    let idle = Duration::from_secs(600);
    let restarted = Some(TimerChange::Start(idle));
    let mut c = connected(Params { idle: Some(idle), ..params() });
    assert_eq!(c.send(t0(), Bytes::from_static(b"hello")).timers.idle, restarted);
    let data = hdr(LOCAL, 0, 1, Opcode::Information);
    assert_eq!(c.on_frame(t0(), &data, Bytes::from_static(b"hi")).timers.idle, restarted);
    assert_eq!(choking(&mut c, 1, false).timers.idle, None, "an acknowledgment is not traffic");

    let goodbye = c.idle_expired();
    assert_eq!(goodbye.transmit.len(), 1);
    assert_eq!(goodbye.transmit[0].header.opcode(), Opcode::DisconnectRequest);
    let gone = c.on_frame(t0(), &hdr(LOCAL, 0, 0, Opcode::DisconnectAck), Bytes::new());
    assert_eq!(gone.indications, vec![Indication::Closed(Closed::Idle)]);
    assert_eq!(gone.timers.idle, Some(TimerChange::Stop));
}

#[test]
fn idleness_ends_no_circuit_that_is_not_up_or_is_already_ending() {
    let (mut asking, _) = connecting(params());
    assert_eq!(asking.idle_expired(), Effects::default());

    let mut c = connected(params());
    let _ = c.send(t0(), Bytes::from_static(b"hello"));
    assert_eq!(c.disconnect().transmit, vec![], "it waits for what was sent");
    assert_eq!(c.idle_expired(), Effects::default());
    let drained = c.on_frame(t0(), &iack(1), Bytes::new());
    assert_eq!(drained.transmit[0].header.opcode(), Opcode::DisconnectRequest);
    let gone = c.on_frame(t0(), &hdr(LOCAL, 0, 0, Opcode::DisconnectAck), Bytes::new());
    assert_eq!(gone.indications, vec![Indication::Closed(Closed::Local)]);
}

#[test]
fn a_circuit_is_accepted_as_it_is_asked_to_be_run() {
    let (header, info) = request(100);
    let (mut c, asked) = Circuit::answer(LOCAL, id("N7LEM"), id("NJ7P"), &header, &info, params());
    assert_eq!(asked.window, Window::new(100).unwrap(), "as proposed");
    let idle = Duration::from_secs(600);
    let wide = Params {
        paclen: NonZeroUsize::new(2).unwrap(),
        min_rto: Duration::from_secs(45),
        idle: Some(idle),
        ..windowed(20)
    };
    c.run_as(wide);
    let up = c.accept();
    assert_eq!(c.window(), Window::new(20).unwrap());
    assert_eq!(up.timers.idle, Some(TimerChange::Start(idle)));
    let sent = c.send(t0(), Bytes::from_static(b"four"));
    assert_eq!(sent.transmit.len(), 2, "cut to two octets");
    assert_eq!(sent.timers.t1, Some(TimerChange::Start(Duration::from_secs(45))));
}

#[test]
fn a_t1_shorter_than_the_default_is_used_before_a_round_trip_is_measured() {
    let short = Params { min_rto: Duration::from_secs(2), ..params() };
    for (theirs, first) in [(None, 2), (Some(5), 5), (Some(1), 2)] {
        let (header, info) = request(4);
        let info = ConnectRequestInfo {
            t1: theirs.map(|seconds| CircuitT1::new(seconds).unwrap()),
            ..info
        };
        let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), id("NJ7P"), &header, &info, params());
        c.run_as(short.clone());
        let _ = c.accept();
        let sent = c.send(t0(), Bytes::from_static(b"x"));
        let started = Some(TimerChange::Start(Duration::from_secs(first)));
        assert_eq!(sent.timers.t1, started, "{theirs:?}");
    }
    let mut c = connected(params());
    let _ = c.retune(t0(), short);
    let sent = c.send(t0(), Bytes::from_static(b"x"));
    assert_eq!(sent.timers.t1, Some(TimerChange::Start(Duration::from_secs(2))));
}

#[test]
fn a_window_changed_on_a_circuit_bounds_what_is_out_and_never_passes_the_one_agreed() {
    let mut c = connected(params());
    assert_eq!(c.at_once().get(), 4);
    let window = |frames| windowed(frames);
    assert_eq!(c.retune(t0(), window(2)), Effects::default());
    assert_eq!(c.at_once().get(), 2);
    let out = [b"a", b"b", b"c"].map(|data| c.send(t0(), Bytes::from_static(data)));
    assert_eq!(out.map(|effects| effects.transmit.len()), [1, 1, 0]);
    let widened = c.retune(t0(), window(100));
    assert_eq!(c.at_once().get(), 4, "the window agreed");
    assert_eq!(sent(&widened), vec![(2, 0, Opcode::Information, &b"c"[..])]);
}

#[test]
fn an_idle_time_changed_on_a_circuit_runs_from_the_change() {
    let mut c = connected(params());
    let idle = |idle| Params { idle, ..params() };
    let minute = Duration::from_secs(60);
    let timers = |c: &mut Circuit, time| c.retune(t0(), idle(time)).timers.idle;
    assert_eq!(timers(&mut c, Some(minute)), Some(TimerChange::Start(minute)));
    assert_eq!(timers(&mut c, Some(minute)), None, "nothing changed");
    assert_eq!(timers(&mut c, None), Some(TimerChange::Stop));
}

#[test]
fn a_busy_time_given_to_a_choked_circuit_starts_to_run() {
    let mut c = connected(params());
    let choke = iack(0).with_flags(false, false, true);
    let _ = c.on_frame(t0(), &choke, Bytes::new());
    assert!(c.peer_choked());
    let busy = Duration::from_secs(30);
    let effects = c.retune(t0(), Params { busy: Some(busy), ..params() });
    assert_eq!(effects.timers.busy, Some(TimerChange::Start(busy)));
}

#[test]
fn a_busy_time_runs_only_while_choked_and_is_not_started_twice() {
    let busy = |seconds| Params { busy: Some(Duration::from_secs(seconds)), ..params() };
    let mut c = connected(params());
    assert_eq!(c.retune(t0(), busy(30)).timers.busy, None, "nothing is choked");
    assert_eq!(
        choking(&mut c, 0, true).timers.busy,
        Some(TimerChange::Start(Duration::from_secs(30)))
    );
    assert_eq!(c.retune(t0(), busy(60)).timers.busy, None, "the choke's time is running");
}

#[test]
fn a_circuit_counts_what_it_sends_again_and_the_packets_whose_last_frame_has_yet_to_go() {
    let start = t0();
    let in_fours = Params { paclen: NonZeroUsize::new(4).unwrap(), ..windowed(2) };
    let mut c = connected(in_fours);
    let counts = |c: &Circuit| (c.unsent(), c.outstanding(), c.sent_again());
    assert_eq!(counts(&c), (0, 0, 0));
    let _ = c.send(start, Bytes::from_static(b"one two"));
    let _ = c.send(start, Bytes::from_static(b"three"));
    assert_eq!(counts(&c), (1, 2, 0));

    let _ = c.t1_expired(start);
    assert_eq!(counts(&c), (1, 2, 2));
    let nak = iack(0).with_flags(false, true, false);
    let _ = c.on_frame(start, &nak, Bytes::new());
    assert_eq!(counts(&c), (1, 2, 3));

    let _ = c.on_frame(start, &iack(1), Bytes::new());
    assert_eq!(counts(&c), (1, 2, 3), "the last frame of the second packet waits");
    let _ = c.on_frame(start, &iack(2), Bytes::new());
    assert_eq!(counts(&c), (0, 2, 3));
    let _ = c.on_frame(start, &iack(4), Bytes::new());
    assert_eq!(counts(&c), (0, 0, 3));
}

#[test]
fn a_circuits_round_trip_is_none_until_one_is_measured() {
    let start = t0();
    let mut c = connected(params());
    assert_eq!(c.round_trip(), None);
    let _ = c.send(start, Bytes::from_static(b"a"));
    assert_eq!(c.round_trip(), None);
    let _ = c.on_frame(start + Duration::from_secs(3), &iack(1), Bytes::new());
    assert_eq!(c.round_trip(), Some(Duration::from_secs(3)));
}

const T2: Duration = Duration::from_secs(10);

fn streaming(params: &Params) -> Circuit {
    let (mut c, _) = connecting(Params { paclen: NonZeroUsize::new(4).unwrap(), ..params.clone() });
    c.send_as_stream(T2);
    let ack = hdr(LOCAL, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
    let _ = c.on_frame(t0(), &ack, Bytes::from_static(&[127]));
    assert!(c.is_connected());
    c
}

fn writes(c: &mut Circuit, now: Instant, data: &'static [u8]) {
    let effects = c.send(now, Bytes::from_static(data));
    assert_eq!(effects.transmit, []);
}

fn streamed(effects: &Effects) -> Vec<(u8, &[u8])> {
    let frames = effects.transmit.iter();
    frames
        .map(|out| {
            assert_eq!(out.header.opcode(), Opcode::Information);
            assert!(!out.header.more_follows());
            (out.header.tx_seq(), &out.info[..])
        })
        .collect()
}

#[test]
fn a_stream_is_cut_at_the_paclen_and_its_remainder_goes_after_the_quiet_time() {
    let mut c = streaming(&params());
    let start = t0();
    let at = |seconds| start + Duration::from_secs(seconds);
    writes(&mut c, at(0), b"ab");
    writes(&mut c, at(1), b"cdef");
    assert_eq!(streamed(&c.cut(at(1))), [(0, &b"abcd"[..])]);
    assert_eq!(c.next_cut(), Some(at(3)));
    assert_eq!(streamed(&c.cut(at(2))), []);
    assert_eq!(streamed(&c.cut(at(3))), [(1, &b"ef"[..])]);
    assert_eq!(c.next_cut(), None);
}

#[test]
fn a_flushed_stream_sends_its_remainder_at_the_next_cut() {
    let mut c = streaming(&params());
    let start = t0();
    writes(&mut c, start, b"a");
    writes(&mut c, start + Duration::from_secs(1), b"b");
    let now = start + Duration::from_secs(1);
    assert_eq!(streamed(&c.cut(now)), []);
    assert_eq!(c.flush(), Effects::default());
    assert_eq!(streamed(&c.cut(now)), [(0, &b"ab"[..])]);
}

#[test]
fn a_stream_is_cut_no_further_than_the_window_and_an_acknowledgment_alone_cuts_nothing() {
    let mut c = streaming(&windowed(2));
    let now = t0();
    writes(&mut c, now, b"abcdefghijkl");
    assert_eq!(c.queued(), 3);
    assert_eq!(streamed(&c.cut(now)), [(0, &b"abcd"[..]), (1, b"efgh")]);
    assert_eq!((c.queued(), c.next_cut()), (1, None));
    assert_eq!(c.on_frame(now, &iack(1), Bytes::new()).transmit, []);
    assert_eq!(c.next_cut(), Some(now));
    assert_eq!(streamed(&c.cut(now)), [(2, &b"ijkl"[..])]);
}

#[test]
fn a_choked_circuit_does_not_cut_its_stream_and_t1_ends_the_wait() {
    let mut c = streaming(&params());
    let now = t0();
    writes(&mut c, now, b"abcd");
    let effects = c.on_frame(now, &iack(0).with_flags(false, false, true), Bytes::new());
    assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));
    assert_eq!(c.next_cut(), None);
    assert_eq!(streamed(&c.cut(now)), []);
    let _ = c.t1_expired(now + RTO);
    assert_eq!(streamed(&c.cut(now + RTO)), [(0, &b"abcd"[..])]);
}

#[test]
fn a_streams_goodbye_sends_what_it_holds_and_waits_for_its_acknowledgment() {
    let mut c = streaming(&params());
    let start = t0();
    let now = start + Duration::from_secs(1);
    writes(&mut c, start, b"7");
    writes(&mut c, now, b"3");
    assert_eq!(c.disconnect().transmit, []);
    assert_eq!(streamed(&c.cut(now)), [(0, &b"73"[..])]);
    let effects = c.on_frame(now, &iack(1), Bytes::new());
    assert_eq!(sent(&effects), [(0, 0, Opcode::DisconnectRequest, &b""[..])]);
}

#[test]
fn what_is_written_to_a_stream_before_its_circuit_is_up_is_cut_once_it_is() {
    let (mut c, _) = connecting(Params { paclen: NonZeroUsize::new(4).unwrap(), ..params() });
    c.send_as_stream(T2);
    let now = t0();
    writes(&mut c, now, b"abcd");
    assert_eq!(c.next_cut(), None);
    assert_eq!(c.cut(now), Effects::default());
    let ack = hdr(LOCAL, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
    assert_eq!(c.on_frame(now, &ack, Bytes::from_static(&[127])).transmit, []);
    assert_eq!(streamed(&c.cut(now)), [(0, &b"abcd"[..])]);
}

#[test]
fn each_write_of_a_stream_counts_once_when_the_frame_it_ends_in_is_acknowledged() {
    let mut c = streaming(&params());
    let now = t0();
    for write in [&b"ab"[..], b"cde", b"f"] {
        writes(&mut c, now, write);
    }
    assert_eq!(c.unsent(), 3);
    assert_eq!(streamed(&c.cut(now)), [(0, &b"abcd"[..]), (1, b"ef")]);
    assert_eq!(c.unsent(), 0);
    let _ = c.on_frame(now, &iack(1), Bytes::new());
    assert_eq!(c.messages_acknowledged(), 1);
    let _ = c.on_frame(now, &iack(2), Bytes::new());
    assert_eq!(c.messages_acknowledged(), 3);
}

#[test]
fn a_stream_is_cut_to_what_its_link_carries_from_the_next_cut_on() {
    let mut c = streaming(&windowed(1));
    let now = t0();
    writes(&mut c, now, b"abcdefg");
    assert_eq!(c.cut_size(), NonZeroUsize::new(4));
    assert_eq!(streamed(&c.cut(now)), [(0, &b"abcd"[..])]);
    c.fit(NonZeroUsize::new(2).unwrap());
    assert_eq!(c.cut_size(), NonZeroUsize::new(2));
    let _ = c.on_frame(now, &iack(1), Bytes::new());
    assert_eq!(streamed(&c.cut(now)), [(1, &b"ef"[..])]);
    assert_eq!(connected(params()).cut_size(), None);
}

#[test]
fn a_stream_is_cut_at_what_its_link_carries_of_a_stream_when_that_is_less_than_the_paclen() {
    let mut c = streaming(&windowed(1));
    let now = t0();
    c.fit_stream(NonZeroUsize::new(3).unwrap());
    writes(&mut c, now, b"abcdefg");
    assert_eq!((c.cut_size(), c.paclen()), (NonZeroUsize::new(3), NonZeroUsize::new(4).unwrap()));
    assert_eq!(streamed(&c.cut(now)), [(0, &b"abc"[..])]);
    c.fit_stream(NonZeroUsize::new(1000).unwrap());
    assert_eq!(c.cut_size(), NonZeroUsize::new(4));
}

#[test]
fn an_aborted_stream_drops_what_it_holds() {
    let mut c = streaming(&params());
    let now = t0();
    writes(&mut c, now, b"abcd");
    assert_eq!(sent(&c.abort()), [(0, 0, Opcode::DisconnectRequest, &b""[..])]);
    assert_eq!((c.unsent(), c.next_cut()), (0, None));
}
