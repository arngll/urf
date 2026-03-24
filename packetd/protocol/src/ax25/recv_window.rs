//! Receive-side resequencing buffer for AX.25 I-frames.
//!
//! Buffers out-of-order I-frames and delivers contiguous runs when
//! gaps are filled.  O(1) insert and drain via modular indexing.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use bytes::Bytes;

use super::frame::Seq;

/// Bounded ring buffer indexed by sequence number.
///
/// Frames are inserted at their N(S) position.  The daemon takes
/// deliverable frames one at a time via `take_next`.  When the buffer
/// fills, the link should assert own_busy and send RNR.
#[derive(Debug, Clone)]
#[allow(dead_code)] // Integration in on_i_frame is the next step.
pub(crate) struct ReceiveWindow {
    /// Ring buffer slots, sized to window_size.
    buf: Box<[Option<Bytes>]>,
    /// Next expected sequence number (== V(R)).
    low: Seq,
    /// Highest received sequence number (for gap detection).
    high: Seq,
}

#[allow(dead_code)] // Integration in on_i_frame is the next step.
impl ReceiveWindow {
    /// Create a new receive window.
    pub(crate) fn new(window_size: u8, initial_vr: Seq) -> Self {
        Self {
            buf: vec![None; window_size as usize].into_boxed_slice(),
            low: initial_vr,
            high: initial_vr,
        }
    }

    /// Insert a frame at its sequence number.
    ///
    /// Returns `true` if the frame was buffered (new, within window).
    /// Returns `false` if the slot was already occupied (duplicate) or
    /// the sequence number is outside the window.
    pub(crate) fn insert(&mut self, ns: Seq, data: Bytes) -> bool {
        let distance = ns.distance_from(self.low) as usize;
        if distance >= self.buf.len() {
            return false; // outside window
        }
        let slot = &mut self.buf[distance];
        if slot.is_some() {
            return false; // duplicate
        }
        *slot = Some(data);
        if ns.distance_from(self.low) > self.high.distance_from(self.low) {
            self.high = ns;
        }
        true
    }

    /// Take the next deliverable frame from the low end.
    ///
    /// Returns `Some(data)` if `buf[0]` is occupied, advancing `low`
    /// (== V(R)) by one.  The caller loops until `None` to drain all
    /// contiguous frames.
    pub(crate) fn take_next(&mut self) -> Option<Bytes> {
        let data = self.buf[0].take()?;
        self.low = self.low.next();
        self.buf.rotate_left(1);
        Some(data)
    }

    /// How many slots are occupied.
    pub(crate) fn occupancy(&self) -> usize {
        self.buf.iter().filter(|s| s.is_some()).count()
    }

    /// True if all slots are occupied (link should send RNR).
    pub(crate) fn is_full(&self) -> bool {
        self.buf.iter().all(|s| s.is_some())
    }

    /// The current low sequence (== V(R)).
    pub(crate) fn low(&self) -> Seq {
        self.low
    }

    /// Highest received sequence number.
    pub(crate) fn high(&self) -> Seq {
        self.high
    }

    /// Sequence numbers with gaps (empty slots between low and high).
    /// Used to generate SREJ requests.
    pub(crate) fn missing_seqs(&self) -> Vec<Seq> {
        let range = self.high.distance_from(self.low) as usize;
        (0..range)
            .filter(|&i| self.buf[i].is_none())
            .map(|i| {
                let mut s = self.low;
                for _ in 0..i {
                    s = s.next();
                }
                s
            })
            .collect()
    }

    /// Window size (number of slots).
    pub(crate) fn capacity(&self) -> usize {
        self.buf.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax25::frame::Modulus;

    fn seq(v: u8) -> Seq {
        Seq::new(v, Modulus::Mod8).unwrap()
    }

    /// Drain all contiguous frames (test helper).
    fn drain_all(w: &mut ReceiveWindow) -> Vec<Bytes> {
        std::iter::from_fn(|| w.take_next()).collect()
    }

    #[test]
    fn in_order_delivery() {
        let mut w = ReceiveWindow::new(4, seq(0));
        assert!(w.insert(seq(0), Bytes::from_static(b"a")));
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 1);
        assert_eq!(&delivered[0][..], b"a");
        assert_eq!(w.low(), seq(1));
    }

    #[test]
    fn out_of_order_buffered_then_drained() {
        let mut w = ReceiveWindow::new(4, seq(0));
        // Receive frame 1 before frame 0.
        assert!(w.insert(seq(1), Bytes::from_static(b"b")));
        assert!(w.take_next().is_none(), "gap at 0, nothing to deliver");

        // Now receive frame 0 — fills the gap.
        assert!(w.insert(seq(0), Bytes::from_static(b"a")));
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 2);
        assert_eq!(&delivered[0][..], b"a");
        assert_eq!(&delivered[1][..], b"b");
        assert_eq!(w.low(), seq(2));
    }

    #[test]
    fn duplicate_rejected() {
        let mut w = ReceiveWindow::new(4, seq(0));
        assert!(w.insert(seq(0), Bytes::from_static(b"a")));
        assert!(!w.insert(seq(0), Bytes::from_static(b"dup")));
    }

    #[test]
    fn outside_window_rejected() {
        let mut w = ReceiveWindow::new(4, seq(0));
        // Window is [0, 1, 2, 3]. Seq 4 is outside.
        assert!(!w.insert(seq(4), Bytes::from_static(b"far")));
    }

    #[test]
    fn full_window() {
        let mut w = ReceiveWindow::new(3, seq(0));
        assert!(w.insert(seq(0), Bytes::from_static(b"a")));
        assert!(w.insert(seq(1), Bytes::from_static(b"b")));
        assert!(w.insert(seq(2), Bytes::from_static(b"c")));
        assert!(w.is_full());
        assert_eq!(w.occupancy(), 3);
    }

    #[test]
    fn drain_partial_run() {
        let mut w = ReceiveWindow::new(4, seq(0));
        assert!(w.insert(seq(0), Bytes::from_static(b"a")));
        assert!(w.insert(seq(2), Bytes::from_static(b"c")));
        // Only frame 0 is contiguous.
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 1);
        assert_eq!(&delivered[0][..], b"a");
        assert_eq!(w.low(), seq(1));
        // Frame 2 is still buffered (now at slot 1).
        assert_eq!(w.occupancy(), 1);
    }

    #[test]
    fn wrapping_sequence() {
        // Mod-8: seq wraps at 7 → 0.
        let mut w = ReceiveWindow::new(4, seq(6));
        assert!(w.insert(seq(6), Bytes::from_static(b"a")));
        assert!(w.insert(seq(7), Bytes::from_static(b"b")));
        assert!(w.insert(seq(0), Bytes::from_static(b"c"))); // wrapped
        let delivered = drain_all(&mut w);
        assert_eq!(delivered.len(), 3);
        assert_eq!(w.low(), seq(1));
    }

    #[test]
    fn missing_seqs_for_srej() {
        let mut w = ReceiveWindow::new(4, seq(0));
        assert!(w.insert(seq(0), Bytes::from_static(b"a")));
        assert!(w.insert(seq(2), Bytes::from_static(b"c")));
        assert!(w.insert(seq(3), Bytes::from_static(b"d")));
        // Drain frame 0, leaving gap at 1.
        drain_all(&mut w);
        assert_eq!(w.missing_seqs(), vec![seq(1)]);
    }
}
