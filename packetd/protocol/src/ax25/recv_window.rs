//! Receive-side resequencing buffer for AX.25 I-frames.
//!
//! Buffers out-of-order I-frames and delivers contiguous runs when
//! gaps are filled.  O(1) insert and drain via modular indexing.
//!
//! Two cursors, and the difference between them matters.  `vr` is
//! V(R), one past the last frame received in sequence: what N(R)
//! reports, so a frame is acknowledged when it arrives, not when the
//! session gets round to it.  `read` is where the session is up to.
//! What lies between them is what the session has not taken, and when
//! that fills the buffer the link says RNR, which is what AX.25 has
//! for a receiver that cannot take more.  Acknowledging late instead
//! is indistinguishable, to the far end, from having lost the frame.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use bytes::Bytes;

use super::frame::Seq;

/// Bounded ring buffer indexed by sequence number.
///
/// Frames are inserted at their N(S) position.  The daemon takes
/// deliverable frames one at a time via `take_next`.  When the buffer
/// fills, the link should assert own_busy and send RNR.
///
/// `read` and `high` form a half-open range `[read, high)` of
/// sequence numbers the window knows about.  When `read == high`, the
/// window is empty.  `vr` sits between them: at `high` when nothing
/// is missing, and at the hole when something is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReceiveWindow {
    /// Ring buffer slots, sized to window_size.
    buf: Box<[Option<(super::frame::Pid, Bytes)>]>,
    /// Buffer index of the `low` slot.  Increments modulo capacity
    /// independently of the sequence modulus, avoiding aliasing.
    head: usize,
    /// First sequence number the session has not taken.
    read: Seq,
    /// V(R): one past the last frame received in sequence, which is
    /// what N(R) reports.
    vr: Seq,
    /// One past the highest received sequence number.
    /// When `read == high`, the window is empty.
    high: Seq,
    /// How many slots hold a frame.  A window with a hole in it has
    /// room for the frame that fills the hole, however far its extent
    /// reaches, so what says the receiver is full is this.
    held: usize,
}

impl ReceiveWindow {
    /// Create a new receive window.
    pub(crate) fn new(window_size: u8, initial_vr: Seq) -> Self {
        Self {
            buf: vec![None; window_size as usize].into_boxed_slice(),
            head: 0,
            read: initial_vr,
            vr: initial_vr,
            high: initial_vr,
            held: 0,
        }
    }

    /// Buffer index for a sequence number.
    fn slot(&self, ns: Seq) -> usize {
        (self.head + ns.distance_from(self.read) as usize) % self.buf.len()
    }

    /// Insert a frame at its sequence number.
    ///
    /// Returns `true` if the frame was buffered (new, within window).
    /// Returns `false` if the slot was already occupied (duplicate) or
    /// the sequence number is outside the window.
    pub(crate) fn insert(&mut self, ns: Seq, pid: super::frame::Pid, data: Bytes) -> bool {
        let distance = ns.distance_from(self.read) as usize;
        if distance >= self.buf.len() {
            return false; // outside window
        }
        let slot = &mut self.buf[self.slot(ns)];
        if slot.is_some() {
            return false; // duplicate
        }
        *slot = Some((pid, data));
        self.held += 1;
        // high is one past the highest received.
        let new_high = ns.next();
        if new_high.distance_from(self.read) > self.high.distance_from(self.read) {
            self.high = new_high;
        }
        // V(R) follows the run that has no hole in it: what arrived
        // in sequence is received, and is acknowledged as such.
        while self.vr != self.high && self.buf[self.slot(self.vr)].is_some() {
            self.vr = self.vr.next();
        }
        true
    }

    /// Take the next deliverable frame from the read end.
    ///
    /// Returns `Some((pid, data))` if the slot the session is up to is
    /// occupied, advancing `read` by one.  The caller loops until
    /// `None` to drain all contiguous frames.  V(R) does not move:
    /// the frame was acknowledged when it arrived.
    pub(crate) fn take_next(&mut self) -> Option<(super::frame::Pid, Bytes)> {
        let pair = self.buf[self.head].take()?;
        self.held -= 1;
        self.head = (self.head + 1) % self.buf.len();
        self.read = self.read.next();
        Some(pair)
    }

    /// How many slots are occupied.
    #[cfg(test)]
    pub(crate) fn occupancy(&self) -> usize {
        self.held
    }

    /// True if there is no room for another frame, which is what RNR
    /// tells the peer.
    pub(crate) fn is_full(&self) -> bool {
        self.held == self.buf.len()
    }

    /// The PID of the frame at the head, if the head is occupied:
    /// what `take_next` would hand out, so a caller can decide
    /// whether to take it.
    pub(crate) fn peek_pid(&self) -> Option<super::frame::Pid> {
        self.buf[self.head].as_ref().map(|(pid, _)| *pid)
    }

    /// Where the session is up to: the oldest frame it has not taken.
    pub(crate) fn read(&self) -> Seq {
        self.read
    }

    /// V(R): what N(R) reports, one past the last frame received in
    /// sequence, whether or not the session has read it.
    pub(crate) fn vr(&self) -> Seq {
        self.vr
    }

    /// One past the highest received sequence number.
    pub(crate) fn high(&self) -> Seq {
        self.high
    }

    /// True if any slot in `[read, high)` is empty: something between
    /// what the session is up to and the highest frame received has
    /// not arrived.
    pub(crate) fn has_gap(&self) -> bool {
        let len = self.high.distance_from(self.read) as usize;
        (0..len).any(|k| self.buf[(self.head + k) % self.buf.len()].is_none())
    }

    /// Window size (number of slots).
    pub(crate) fn capacity(&self) -> usize {
        self.buf.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax25::frame::{Modulus, Pid};

    fn seq(v: u8) -> Seq {
        Seq::new(v, Modulus::Mod8).unwrap()
    }

    /// Drain all contiguous frames (test helper).
    fn drain_all(w: &mut ReceiveWindow) -> Vec<(Pid, Bytes)> {
        std::iter::from_fn(|| w.take_next()).collect()
    }

    /// First contiguous gap in `[read, high)` (test helper).
    fn gap(w: &ReceiveWindow) -> Option<(Seq, Seq)> {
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
        let mut w = ReceiveWindow::new(4, seq(0));
        assert!(w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"a")));
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 1);
        assert_eq!(&delivered[0].1[..], b"a");
        assert_eq!(w.read(), seq(1));
    }

    #[test]
    fn out_of_order_buffered_then_drained() {
        let mut w = ReceiveWindow::new(4, seq(0));
        // Receive frame 1 before frame 0.
        assert!(w.insert(seq(1), Pid::NoLayer3, Bytes::from_static(b"b")));
        assert!(w.take_next().is_none(), "gap at 0, nothing to deliver");

        // Now receive frame 0 — fills the gap.
        assert!(w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"a")));
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 2);
        assert_eq!(&delivered[0].1[..], b"a");
        assert_eq!(&delivered[1].1[..], b"b");
        assert_eq!(w.read(), seq(2));
    }

    #[test]
    fn duplicate_rejected() {
        let mut w = ReceiveWindow::new(4, seq(0));
        assert!(w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"a")));
        assert!(!w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"dup")));
    }

    #[test]
    fn outside_window_rejected() {
        let mut w = ReceiveWindow::new(4, seq(0));
        // Window is [0, 1, 2, 3]. Seq 4 is outside.
        assert!(!w.insert(seq(4), Pid::NoLayer3, Bytes::from_static(b"far")));
    }

    #[test]
    fn full_window() {
        let mut w = ReceiveWindow::new(3, seq(0));
        assert!(w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"a")));
        assert!(w.insert(seq(1), Pid::NoLayer3, Bytes::from_static(b"b")));
        assert!(w.insert(seq(2), Pid::NoLayer3, Bytes::from_static(b"c")));
        assert!(w.is_full());
        assert_eq!(w.occupancy(), 3);
    }

    #[test]
    fn drain_partial_run() {
        let mut w = ReceiveWindow::new(4, seq(0));
        assert!(w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"a")));
        assert!(w.insert(seq(2), Pid::NoLayer3, Bytes::from_static(b"c")));
        // Only frame 0 is contiguous.
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 1);
        assert_eq!(&delivered[0].1[..], b"a");
        assert_eq!(w.read(), seq(1));
        // Frame 2 is still buffered.
        assert_eq!(w.occupancy(), 1);
    }

    #[test]
    fn wrapping_sequence() {
        // Mod-8: seq wraps at 7 → 0.
        let mut w = ReceiveWindow::new(4, seq(6));
        assert!(w.insert(seq(6), Pid::NoLayer3, Bytes::from_static(b"a")));
        assert!(w.insert(seq(7), Pid::NoLayer3, Bytes::from_static(b"b")));
        assert!(w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"c"))); // wrapped
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 3);
        assert_eq!(w.read(), seq(1));
    }

    #[test]
    fn gap_for_srej() {
        let mut w = ReceiveWindow::new(4, seq(0));
        assert!(w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"a")));
        assert!(w.insert(seq(2), Pid::NoLayer3, Bytes::from_static(b"c")));
        assert!(w.insert(seq(3), Pid::NoLayer3, Bytes::from_static(b"d")));
        // Drain frame 0, leaving gap at 1.
        drain_all(&mut w);
        assert_eq!(gap(&w), Some((seq(1), seq(2))));
    }

    #[test]
    fn high_is_one_past_highest_received() {
        let mut w = ReceiveWindow::new(4, seq(0));
        // Empty: high == low.
        assert_eq!(w.high(), seq(0));
        assert_eq!(w.read(), seq(0));

        w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"a"));
        assert_eq!(w.high(), seq(1)); // one past 0

        w.insert(seq(2), Pid::NoLayer3, Bytes::from_static(b"c"));
        assert_eq!(w.high(), seq(3)); // one past 2
    }

    #[test]
    fn empty_window_has_no_gaps() {
        let w = ReceiveWindow::new(4, seq(0));
        assert_eq!(w.read(), w.high());
        assert!(!w.has_gap());
    }

    #[test]
    fn has_gap_in_order_no_gap() {
        let mut w = ReceiveWindow::new(4, seq(0));
        w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"a"));
        assert!(!w.has_gap());
        w.insert(seq(1), Pid::NoLayer3, Bytes::from_static(b"b"));
        assert!(!w.has_gap());
    }

    #[test]
    fn has_gap_out_of_order() {
        let mut w = ReceiveWindow::new(4, seq(0));
        w.insert(seq(1), Pid::NoLayer3, Bytes::from_static(b"b"));
        assert!(w.has_gap()); // missing seq 0
    }

    #[test]
    fn has_gap_after_drain() {
        // Drain advances low.  Verify has_gap still works
        // with the shifted ring index.
        let mut w = ReceiveWindow::new(4, seq(0));
        w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"a"));
        w.insert(seq(2), Pid::NoLayer3, Bytes::from_static(b"c"));
        w.take_next(); // drain seq 0, low → 1
        assert!(w.has_gap()); // seq 1 still missing
    }

    #[test]
    fn has_gap_wrapping() {
        // Window near modulus boundary.
        let mut w = ReceiveWindow::new(4, seq(6));
        w.insert(seq(6), Pid::NoLayer3, Bytes::from_static(b"a"));
        w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"c")); // wraps
        assert!(w.has_gap()); // seq 7 missing
        w.insert(seq(7), Pid::NoLayer3, Bytes::from_static(b"b"));
        assert!(!w.has_gap()); // all filled
    }

    #[test]
    fn gap_before_wrap() {
        // low=5, receive 5 and 7 — gap at 6 (before the wrap).
        let mut w = ReceiveWindow::new(4, seq(5));
        w.insert(seq(5), Pid::NoLayer3, Bytes::from_static(b"five"));
        w.insert(seq(7), Pid::NoLayer3, Bytes::from_static(b"seven"));
        assert!(w.has_gap());
        assert_eq!(gap(&w), Some((seq(6), seq(7))));
        // Drain only seq 5.
        assert_eq!(&w.take_next().unwrap().1[..], b"five");
        assert!(w.take_next().is_none()); // blocked by gap at 6
    }

    #[test]
    fn gap_after_wrap() {
        // low=7, receive 7 and 1 — gap at 0 (just after the wrap).
        let mut w = ReceiveWindow::new(4, seq(7));
        w.insert(seq(7), Pid::NoLayer3, Bytes::from_static(b"seven"));
        w.insert(seq(1), Pid::NoLayer3, Bytes::from_static(b"one"));
        assert!(w.has_gap());
        assert_eq!(gap(&w), Some((seq(0), seq(1))));
        assert_eq!(&w.take_next().unwrap().1[..], b"seven");
        assert!(w.take_next().is_none()); // blocked by gap at 0
    }

    #[test]
    fn gap_spanning_modulus_boundary() {
        // low=6, receive seq 6 and seq 1 — gap spans the wrap
        // (seq 7 and seq 0 are both missing).
        let mut w = ReceiveWindow::new(4, seq(6));
        w.insert(seq(6), Pid::NoLayer3, Bytes::from_static(b"six"));
        w.insert(seq(1), Pid::NoLayer3, Bytes::from_static(b"one"));
        assert!(w.has_gap());
        assert_eq!(gap(&w), Some((seq(7), seq(1))));
        // Drain seq 6, then blocked by the gap at 7.
        assert_eq!(&w.take_next().unwrap().1[..], b"six");
        assert!(w.take_next().is_none());
        // Fill 7 and 0, drain the whole run.
        w.insert(seq(7), Pid::NoLayer3, Bytes::from_static(b"seven"));
        w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"zero"));
        assert!(!w.has_gap());
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 3);
        assert_eq!(&delivered[0].1[..], b"seven");
        assert_eq!(&delivered[1].1[..], b"zero");
        assert_eq!(&delivered[2].1[..], b"one");
        assert_eq!(w.read(), seq(2));
    }

    #[test]
    fn gap_across_modulus_wrap() {
        // Window spans the Mod8 wrap: low=6, receive 6 and 0,
        // frame 7 is lost.  Verify gap detection, first_gap,
        // and drain all work correctly across the boundary.
        let mut w = ReceiveWindow::new(4, seq(6));
        w.insert(seq(6), Pid::NoLayer3, Bytes::from_static(b"six"));
        w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"zero"));
        // Gap at seq 7 — the wrap point.
        assert!(w.has_gap());
        assert_eq!(gap(&w), Some((seq(7), seq(0))));
        // Can only drain seq 6 (gap blocks at 7).
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 1);
        assert_eq!(&delivered[0].1[..], b"six");
        assert_eq!(w.read(), seq(7));
        // Fill the gap.
        w.insert(seq(7), Pid::NoLayer3, Bytes::from_static(b"seven"));
        assert!(!w.has_gap());
        // Now drain 7 and 0.
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 2);
        assert_eq!(&delivered[0].1[..], b"seven");
        assert_eq!(&delivered[1].1[..], b"zero");
        assert_eq!(w.read(), seq(1));
    }

    #[test]
    fn slot_no_aliasing_when_capacity_not_dividing_modulus() {
        // window_size=3, Mod8: capacity doesn't divide modulus.
        // Window at low=6 covers [6, 7, 0].  All three must map
        // to distinct buffer slots.
        let mut w = ReceiveWindow::new(3, seq(6));
        assert!(w.insert(seq(6), Pid::NoLayer3, Bytes::from_static(b"six")));
        assert!(w.insert(seq(7), Pid::NoLayer3, Bytes::from_static(b"seven")));
        assert!(w.insert(seq(0), Pid::NoLayer3, Bytes::from_static(b"zero")));
        // All three inserted — no aliasing.
        assert_eq!(w.occupancy(), 3);
        assert!(w.is_full());
        // Drain in order.
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 3);
        assert_eq!(&delivered[0].1[..], b"six");
        assert_eq!(&delivered[1].1[..], b"seven");
        assert_eq!(&delivered[2].1[..], b"zero");
    }
}
