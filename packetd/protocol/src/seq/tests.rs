// SPDX-License-Identifier: ISC

use super::*;
use urf_protocol::ax25::Modulus;
use urf_protocol::seq::Mod8;

impl<M: Modulo, T> Unacknowledged<M, T> {
    /// Start counting from `seq`, for a test that wants the wrap.
    pub(crate) fn skip_to(&mut self, seq: Seq<M>) {
        debug_assert!(self.held.is_empty());
        self.va = seq;
        self.vs = seq;
    }
}

impl<M: Modulo, T> ReceiveWindow<M, T> {
    /// How many slots are occupied.
    pub(crate) fn occupancy(&self) -> usize {
        self.held
    }

    /// The sequence numbers held, for a test to check against V(R).
    pub(crate) fn kept(&self) -> impl Iterator<Item = Seq<M>> + '_ {
        (0..self.buf.len())
            .filter(|&k| self.buf[(self.head + k) % self.buf.len()].is_some())
            .map(|k| self.read.advance(k as u8))
    }
}

fn seq8(value: u8) -> Seq<Mod8> {
    Seq::at(value).unwrap()
}

#[test]
fn a_number_wraps_at_its_modulus() {
    assert_eq!(seq8(7).next(), seq8(0));
    assert_eq!(seq8(6).advance(3), seq8(1));
    assert_eq!(crate::seq::wire(255).next(), crate::seq::wire(0));
    assert_eq!(Seq::<Mod8>::at(8), None);
    assert_eq!(Seq::<Mod256>::at(255), Some(crate::seq::wire(255)));
}

#[test]
fn distance_counts_forward_from_the_other_number() {
    assert_eq!(seq8(1).distance_from(seq8(6)), 3);
    assert_eq!(seq8(6).distance_from(seq8(1)), 5);
    assert_eq!(crate::seq::wire(2).distance_from(crate::seq::wire(250)), 8);
}

#[test]
fn an_acknowledgment_is_in_the_window_from_va_to_vs_inclusive() {
    let (va, vs) = (seq8(6), seq8(1));
    assert!(seq8(6).in_window(va, vs));
    assert!(seq8(7).in_window(va, vs));
    assert!(seq8(0).in_window(va, vs));
    assert!(seq8(1).in_window(va, vs));
    assert!(!seq8(2).in_window(va, vs));
    assert!(!seq8(5).in_window(va, vs));
}

#[test]
fn a_window_as_wide_as_the_modulus_is_refused() {
    assert!(Unacknowledged::<Mod8, ()>::new(Mod8, NonZeroU8::new(8).unwrap()).is_none());
    assert!(Unacknowledged::<Mod8, ()>::new(Mod8, NonZeroU8::new(7).unwrap()).is_some());
}

#[test]
fn pieces_go_out_numbered_from_vs_until_the_window_is_full() {
    let mut window = Unacknowledged::<Mod8, &str>::new(Mod8, NonZeroU8::new(2).unwrap()).unwrap();
    assert_eq!(window.send("a"), Ok(seq8(0)));
    assert_eq!(window.send("b"), Ok(seq8(1)));
    assert_eq!(window.send("c"), Err("c"));
    assert_eq!((window.va(), window.vs(), window.outstanding()), (seq8(0), seq8(2), 2));
    assert_eq!(window.held().collect::<Vec<_>>(), vec![(seq8(0), &"a"), (seq8(1), &"b")]);
    assert_eq!(window.oldest(), Some((seq8(0), &"a")));
}

#[test]
fn an_acknowledgment_drops_what_it_names_and_the_rest_stay() {
    let mut window = Unacknowledged::<Mod8, &str>::new(Mod8, NonZeroU8::new(3).unwrap()).unwrap();
    for piece in ["a", "b", "c"] {
        window.send(piece).unwrap();
    }
    assert_eq!(window.acknowledge(seq8(0)), Ok(0), "V(A) itself acknowledges nothing");
    assert_eq!(window.acknowledge(seq8(2)), Ok(2));
    assert_eq!(window.held().collect::<Vec<_>>(), vec![(seq8(2), &"c")]);
    assert_eq!(window.acknowledge(seq8(4)), Err(Unacknowledgeable), "past V(S)");
    assert_eq!(window.acknowledge(seq8(1)), Err(Unacknowledgeable), "behind V(A)");
    assert_eq!((window.va(), window.vs()), (seq8(2), seq8(3)));
    assert_eq!(window.acknowledge(seq8(3)), Ok(1));
    assert!(window.is_empty());
}

#[test]
fn a_window_holds_at_most_what_it_is_told_and_never_as_many_as_the_modulus() {
    let mut window = Unacknowledged::<Mod8, &str>::new(Mod8, NonZeroU8::new(4).unwrap()).unwrap();
    let mut told = |at_once| {
        window.hold_at_most(NonZeroU8::new(at_once).unwrap());
        window.at_once().get()
    };
    assert_eq!([2, 7, 8, 9].map(&mut told), [2, 7, 7, 7]);
}

#[test]
fn withdrawing_takes_everything_back_to_go_again_from_va() {
    let mut window = Unacknowledged::<Mod8, &str>::new(Mod8, NonZeroU8::new(7).unwrap()).unwrap();
    for piece in ["a", "b", "c"] {
        window.send(piece).unwrap();
    }
    window.acknowledge(seq8(1)).unwrap();
    assert_eq!(window.withdraw(), VecDeque::from(["b", "c"]));
    assert_eq!((window.va(), window.vs(), window.outstanding()), (seq8(1), seq8(1), 0));
    window.restart();
    assert_eq!((window.va(), window.vs()), (seq8(0), seq8(0)));
}

#[test]
fn a_window_of_one_wraps_the_whole_space_one_piece_at_a_time() {
    let mut window = Unacknowledged::<Mod8, u8>::new(Mod8, NonZeroU8::new(1).unwrap()).unwrap();
    for round in 0..10u8 {
        let ns = window.send(round).unwrap();
        assert_eq!(ns, seq8(round % 8));
        assert_eq!(window.send(99), Err(99));
        assert_eq!(window.acknowledge(ns.next()), Ok(1));
    }
}

fn every<M: Modulo>(modulus: M) -> impl Iterator<Item = Seq<M>> {
    (0..modulus.count()).map(move |value| Seq::new(value as u8, modulus).unwrap())
}

/// Advancing stays in the space, is addition modulo its size, and
/// never panics.
fn advancing<M: Modulo>(modulus: M) {
    for seq in every(modulus) {
        for n in 0..=u8::MAX {
            assert_eq!(
                u16::from(seq.advance(n).value()),
                (u16::from(seq.value()) + u16::from(n)) % modulus.count(),
                "{seq:?} + {n}"
            );
        }
    }
}

/// The distance from `a` to `b` is less than the space and is what
/// advancing `a` by takes it to `b`.
fn distance<M: Modulo>(modulus: M) {
    for a in every(modulus) {
        for b in every(modulus) {
            let d = b.distance_from(a);
            assert!(u16::from(d) < modulus.count(), "{b:?} - {a:?} = {d}");
            assert_eq!(a.advance(d), b, "{b:?} - {a:?} = {d}");
        }
    }
}

/// `n` lies in `[va, vs]` exactly when stepping from `va` one at a
/// time reaches it no later than `vs`.
fn in_window<M: Modulo>(modulus: M) {
    for va in every(modulus) {
        let mut reached = vec![false; usize::from(modulus.count())];
        let mut vs = va;
        loop {
            reached[usize::from(vs.value())] = true;
            for n in every(modulus) {
                assert_eq!(
                    n.in_window(va, vs),
                    reached[usize::from(n.value())],
                    "{n:?} in [{va:?}, {vs:?}]"
                );
            }
            vs = vs.next();
            if vs == va {
                break;
            }
        }
    }
}

#[test]
fn advancing_is_modular_addition() {
    advancing(Mod8);
    advancing(Modulus::Mod8);
    advancing(Modulus::Mod128);
    advancing(Mod256);
}

#[test]
fn distance_is_what_advancing_undoes() {
    distance(Mod8);
    distance(Modulus::Mod8);
    distance(Modulus::Mod128);
    distance(Mod256);
}

#[test]
fn the_window_is_the_numbers_from_va_to_vs_mod8() {
    in_window(Mod8);
    in_window(Modulus::Mod8);
}

#[test]
fn the_window_is_the_numbers_from_va_to_vs_mod128() {
    in_window(Modulus::Mod128);
}

mod theorems {
    use super::*;
    use proptest::prelude::*;

    #[derive(Debug, Clone)]
    enum Step {
        Send,
        Acknowledge(u8),
    }

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![Just(Step::Send), (0..8u8).prop_map(Step::Acknowledge)]
    }

    proptest! {
        #[test]
        fn what_is_out_is_exactly_va_to_vs_and_never_more_than_the_window(
            at_once in 1..8u8,
            steps in proptest::collection::vec(step(), 1..64),
        ) {
            let mut window = Unacknowledged::<Mod8, u8>::new(Mod8, NonZeroU8::new(at_once).unwrap()).unwrap();
            let mut sent = 0u8;
            for step in steps {
                match step {
                    Step::Send => {
                        if let Ok(ns) = window.send(sent) {
                            prop_assert_eq!(ns.value(), sent % 8);
                            sent = sent.wrapping_add(1);
                        }
                    }
                    Step::Acknowledge(nr) => {
                        let _ = window.acknowledge(seq8(nr));
                    }
                }
                prop_assert_eq!(window.outstanding(), window.vs().distance_from(window.va()));
                prop_assert!(window.outstanding() <= at_once);
                let numbered: Vec<u8> = window.held().map(|(ns, piece)| (ns.value(), *piece)).map(|(ns, piece)| { prop_assert_eq!(ns, piece % 8); Ok(ns) }).collect::<Result<_, _>>()?;
                prop_assert_eq!(numbered.len(), usize::from(window.outstanding()));
            }
        }
    }
}

// --- the receive window ---

fn window(size: u8, at: Seq<Mod8>) -> ReceiveWindow<Mod8, &'static str> {
    ReceiveWindow::new(size, at)
}

/// Drain all contiguous frames (test helper).
fn drain_all(w: &mut ReceiveWindow<Mod8, &'static str>) -> Vec<&'static str> {
    std::iter::from_fn(|| w.take_next()).collect()
}

/// First contiguous gap in `[read, high)` (test helper).
fn gap(w: &ReceiveWindow<Mod8, &str>) -> Option<(Seq<Mod8>, Seq<Mod8>)> {
    let len = w.high.distance_from(w.read) as usize;
    let mut gap_start = None;
    for k in 0..len {
        let idx = (w.head + k) % w.buf.len();
        if w.buf[idx].is_none() {
            if gap_start.is_none() {
                gap_start = Some(k);
            }
        } else if let Some(s) = gap_start {
            return Some((w.read.advance(s as u8), w.read.advance(k as u8)));
        }
    }
    gap_start.map(|s| (w.read.advance(s as u8), w.high))
}

#[test]
fn in_order_delivery() {
    let mut w = window(4, seq8(0));
    assert!(w.insert(seq8(0), "a"));
    let delivered = drain_all(&mut w);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0], "a");
    assert_eq!(w.read(), seq8(1));
}

#[test]
fn out_of_order_buffered_then_drained() {
    let mut w = window(4, seq8(0));
    // Receive frame 1 before frame 0.
    assert!(w.insert(seq8(1), ""));
    assert!(w.take_next().is_none(), "gap at 0, nothing to deliver");

    // Now receive frame 0 — fills the gap.
    assert!(w.insert(seq8(0), "a"));
    let delivered = drain_all(&mut w);
    assert_eq!(delivered.len(), 2);
    assert_eq!(delivered[0], "a");
    assert_eq!(delivered[1], "");
    assert_eq!(w.read(), seq8(2));
}

#[test]
fn duplicate_rejected() {
    let mut w = window(4, seq8(0));
    assert!(w.insert(seq8(0), "a"));
    assert!(!w.insert(seq8(0), "dup"));
}

#[test]
fn outside_window_rejected() {
    let mut w = window(4, seq8(0));
    // Window is [0, 1, 2, 3]. Seq 4 is outside.
    assert!(!w.insert(seq8(4), "far"));
}

#[test]
fn full_window() {
    let mut w = window(3, seq8(0));
    assert!(w.insert(seq8(0), "a"));
    assert!(w.insert(seq8(1), ""));
    assert!(w.insert(seq8(2), "c"));
    assert!(w.is_full());
    assert_eq!(w.occupancy(), 3);
}

#[test]
fn drain_partial_run() {
    let mut w = window(4, seq8(0));
    assert!(w.insert(seq8(0), "a"));
    assert!(w.insert(seq8(2), "c"));
    // Only frame 0 is contiguous.
    let delivered = drain_all(&mut w);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0], "a");
    assert_eq!(w.read(), seq8(1));
    // Frame 2 is still buffered.
    assert_eq!(w.occupancy(), 1);
}

#[test]
fn wrapping_sequence() {
    // Mod-8: seq wraps at 7 → 0.
    let mut w = window(4, seq8(6));
    assert!(w.insert(seq8(6), "a"));
    assert!(w.insert(seq8(7), ""));
    assert!(w.insert(seq8(0), "c")); // wrapped
    let delivered = drain_all(&mut w);
    assert_eq!(delivered.len(), 3);
    assert_eq!(w.read(), seq8(1));
}

#[test]
fn gap_for_srej() {
    let mut w = window(4, seq8(0));
    assert!(w.insert(seq8(0), "a"));
    assert!(w.insert(seq8(2), "c"));
    assert!(w.insert(seq8(3), "d"));
    // Drain frame 0, leaving gap at 1.
    drain_all(&mut w);
    assert_eq!(gap(&w), Some((seq8(1), seq8(2))));
}

#[test]
fn high_is_one_past_highest_received() {
    let mut w = window(4, seq8(0));
    // Empty: high == low.
    assert_eq!(w.high(), seq8(0));
    assert_eq!(w.read(), seq8(0));

    w.insert(seq8(0), "a");
    assert_eq!(w.high(), seq8(1)); // one past 0

    w.insert(seq8(2), "c");
    assert_eq!(w.high(), seq8(3)); // one past 2
}

#[test]
fn empty_window_has_no_gaps() {
    let w = window(4, seq8(0));
    assert_eq!(w.read(), w.high());
    assert!(!w.has_gap());
}

#[test]
fn has_gap_in_order_no_gap() {
    let mut w = window(4, seq8(0));
    w.insert(seq8(0), "a");
    assert!(!w.has_gap());
    w.insert(seq8(1), "");
    assert!(!w.has_gap());
}

#[test]
fn has_gap_out_of_order() {
    let mut w = window(4, seq8(0));
    w.insert(seq8(1), "");
    assert!(w.has_gap()); // missing seq 0
}

#[test]
fn has_gap_after_drain() {
    // Drain advances low.  Verify has_gap still works
    // with the shifted ring index.
    let mut w = window(4, seq8(0));
    w.insert(seq8(0), "a");
    w.insert(seq8(2), "c");
    w.take_next(); // drain seq 0, low → 1
    assert!(w.has_gap()); // seq 1 still missing
}

#[test]
fn has_gap_wrapping() {
    // Window near modulus boundary.
    let mut w = window(4, seq8(6));
    w.insert(seq8(6), "a");
    w.insert(seq8(0), "c"); // wraps
    assert!(w.has_gap()); // seq 7 missing
    w.insert(seq8(7), "");
    assert!(!w.has_gap()); // all filled
}

#[test]
fn gap_before_wrap() {
    // low=5, receive 5 and 7 — gap at 6 (before the wrap).
    let mut w = window(4, seq8(5));
    w.insert(seq8(5), "five");
    w.insert(seq8(7), "seven");
    assert!(w.has_gap());
    assert_eq!(gap(&w), Some((seq8(6), seq8(7))));
    // Drain only seq 5.
    assert_eq!(w.take_next().unwrap(), "five");
    assert!(w.take_next().is_none()); // blocked by gap at 6
}

#[test]
fn gap_after_wrap() {
    // low=7, receive 7 and 1 — gap at 0 (just after the wrap).
    let mut w = window(4, seq8(7));
    w.insert(seq8(7), "seven");
    w.insert(seq8(1), "one");
    assert!(w.has_gap());
    assert_eq!(gap(&w), Some((seq8(0), seq8(1))));
    assert_eq!(w.take_next().unwrap(), "seven");
    assert!(w.take_next().is_none()); // blocked by gap at 0
}

#[test]
fn gap_spanning_modulus_boundary() {
    // low=6, receive seq 6 and seq 1 — gap spans the wrap
    // (seq 7 and seq 0 are both missing).
    let mut w = window(4, seq8(6));
    w.insert(seq8(6), "six");
    w.insert(seq8(1), "one");
    assert!(w.has_gap());
    assert_eq!(gap(&w), Some((seq8(7), seq8(1))));
    // Drain seq 6, then blocked by the gap at 7.
    assert_eq!(w.take_next().unwrap(), "six");
    assert!(w.take_next().is_none());
    // Fill 7 and 0, drain the whole run.
    w.insert(seq8(7), "seven");
    w.insert(seq8(0), "zero");
    assert!(!w.has_gap());
    let delivered = drain_all(&mut w);
    assert_eq!(delivered.len(), 3);
    assert_eq!(delivered[0], "seven");
    assert_eq!(delivered[1], "zero");
    assert_eq!(delivered[2], "one");
    assert_eq!(w.read(), seq8(2));
}

#[test]
fn gap_across_modulus_wrap() {
    // Window spans the Mod8 wrap: low=6, receive 6 and 0,
    // frame 7 is lost.  Verify gap detection, first_gap,
    // and drain all work correctly across the boundary.
    let mut w = window(4, seq8(6));
    w.insert(seq8(6), "six");
    w.insert(seq8(0), "zero");
    // Gap at seq 7 — the wrap point.
    assert!(w.has_gap());
    assert_eq!(gap(&w), Some((seq8(7), seq8(0))));
    // Can only drain seq 6 (gap blocks at 7).
    let delivered = drain_all(&mut w);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0], "six");
    assert_eq!(w.read(), seq8(7));
    // Fill the gap.
    w.insert(seq8(7), "seven");
    assert!(!w.has_gap());
    // Now drain 7 and 0.
    let delivered = drain_all(&mut w);
    assert_eq!(delivered.len(), 2);
    assert_eq!(delivered[0], "seven");
    assert_eq!(delivered[1], "zero");
    assert_eq!(w.read(), seq8(1));
}

#[test]
fn slot_no_aliasing_when_capacity_not_dividing_modulus() {
    // window_size=3, Mod8: capacity doesn't divide modulus.
    // Window at low=6 covers [6, 7, 0].  All three must map
    // to distinct buffer slots.
    let mut w = window(3, seq8(6));
    assert!(w.insert(seq8(6), "six"));
    assert!(w.insert(seq8(7), "seven"));
    assert!(w.insert(seq8(0), "zero"));
    // All three inserted — no aliasing.
    assert_eq!(w.occupancy(), 3);
    assert!(w.is_full());
    // Drain in order.
    let delivered = drain_all(&mut w);
    assert_eq!(delivered.len(), 3);
    assert_eq!(delivered[0], "six");
    assert_eq!(delivered[1], "seven");
    assert_eq!(delivered[2], "zero");
}

#[test]
fn peek_borrows_the_head_without_consuming_it_across_wrap() {
    let mut w = window(3, seq8(7));
    assert_eq!(w.peek(), None);
    assert!(w.insert(seq8(0), "zero"));
    assert_eq!(w.peek(), None);
    assert!(w.insert(seq8(7), "seven"));
    assert_eq!(w.peek(), Some(&"seven"));
    assert_eq!(w.peek(), Some(&"seven"));
    assert_eq!(w.read(), seq8(7));
    assert_eq!(w.vr(), seq8(1));
    assert_eq!(w.occupancy(), 2);
    assert_eq!(w.take_next(), Some("seven"));
    assert_eq!(w.peek(), Some(&"zero"));
    assert_eq!(w.read(), seq8(0));
    assert_eq!(w.occupancy(), 1);
    assert_eq!(w.take_next(), Some("zero"));
    assert_eq!(w.peek(), None);
    assert_eq!(w.read(), seq8(1));
    assert_eq!(w.occupancy(), 0);
}

#[test]
fn missing_names_what_lies_between_vr_and_high_and_is_not_held() {
    let mut w = window(6, seq8(5));
    let missing = |w: &ReceiveWindow<Mod8, _>| w.missing().collect::<Vec<_>>();
    assert_eq!(missing(&w), []);
    w.insert(seq8(5), "five");
    assert_eq!(missing(&w), []);
    w.insert(seq8(7), "seven");
    w.insert(seq8(2), "two");
    assert_eq!(missing(&w), [seq8(6), seq8(0), seq8(1)]);
    w.insert(seq8(6), "six");
    assert_eq!(missing(&w), [seq8(0), seq8(1)]);
}

#[test]
fn a_window_made_larger_keeps_its_numbers_and_what_it_holds_and_takes_more() {
    let mut w = window(2, seq8(6));
    assert!(w.insert(seq8(6), "a"));
    assert_eq!(w.take_next(), Some("a"));
    assert!(w.insert(seq8(0), "c"));
    assert!(!w.insert(seq8(3), "f"));

    w.resize(5);
    assert_eq!([w.read(), w.vr(), w.high()], [seq8(7), seq8(7), seq8(1)]);
    assert_eq!((w.capacity(), w.occupancy()), (5, 1));
    assert!(w.insert(seq8(3), "f"));
    assert_eq!(w.missing().collect::<Vec<_>>(), [seq8(7), seq8(1), seq8(2)]);
    assert!(!w.insert(seq8(4), "g"));
    for (ns, item) in [(7, "b"), (1, "d"), (2, "e")] {
        assert!(w.insert(seq8(ns), item));
    }
    assert_eq!(drain_all(&mut w), ["b", "c", "d", "e", "f"]);
    assert_eq!([w.read(), w.vr(), w.high()], [seq8(4); 3]);
}

#[test]
fn a_window_made_smaller_keeps_what_it_holds_past_the_new_edge_and_takes_what_is_missing_before_it()
{
    let mut w = window(7, seq8(0));
    for (ns, item) in [(0, "a"), (2, "c"), (4, "e")] {
        assert!(w.insert(seq8(ns), item));
    }

    w.resize(2);
    assert_eq!([w.read(), w.vr(), w.high()], [seq8(0), seq8(1), seq8(5)]);
    assert_eq!((w.capacity(), w.occupancy()), (2, 3));
    assert_eq!(w.missing().collect::<Vec<_>>(), [seq8(1), seq8(3)]);
    assert!(!w.is_full(), "a frame is missing before one held");
    assert!(!w.insert(seq8(5), "f"));
    assert!(w.insert(seq8(1), "b"));
    assert!(w.insert(seq8(3), "d"));
    assert_eq!(w.vr(), seq8(5));
    assert!(w.is_full());

    assert_eq!([w.take_next(), w.take_next(), w.take_next()], [Some("a"), Some("b"), Some("c")]);
    assert!(w.is_full());
    assert_eq!(w.take_next(), Some("d"));
    assert!(!w.is_full());
    assert!(w.insert(seq8(5), "f"));
    assert!(!w.insert(seq8(6), "g"));
    assert_eq!(drain_all(&mut w), ["e", "f"]);
}
