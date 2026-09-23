//! Transmit window — the output-side analogue of [`recv_window`].
//!
//! Combines a ring buffer of pending (unacknowledged) I-frame data
//! with an output queue that applies S-frame suppression rules.
//!
//! The ring buffer mirrors [`ReceiveWindow`](super::recv_window::ReceiveWindow):
//! `low` (V(A)) and `high` (V(S)) form a half-open range of
//! unacknowledged sequence numbers.  `head` tracks the physical
//! buffer position.
//!
//! Suppression rules on the output queue:
//! - I-frame with N(R) supersedes any queued RR with N(R) ≤ that value
//! - REJ supersedes any queued RR
//! - Later RR supersedes earlier RR
//! - SREJ does not suppress RR
//! - RNR is never suppressed
//!
//! Design: [`docs/design/transmit-window.md`], TLA+ model: `ax25_tx_window.tla`

use bytes::Bytes;

use super::frame::{Frame, Modulus, Pid, Poll, Seq, SupervisoryKind};
use crate::station;

/// What the frame lifetime guard counts: frames acknowledged in this
/// epoch and the one before, each a lifetime long, and whether the
/// lifetime timer that turns them is running (ukza-ekp).
///
/// An acknowledgment counted is forgotten no sooner than a lifetime
/// after it was taken, since it moves to the older epoch when its own
/// ends and goes when that one does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Recent {
    epochs: [u16; 2],
    running: bool,
}

impl Recent {
    fn acknowledged(self) -> usize {
        usize::from(self.epochs[0]) + usize::from(self.epochs[1])
    }
}

/// Unified transmit window: pending I-frame ring buffer + output queue.
#[derive(Debug, Clone)]
pub(crate) struct TransmitWindow {
    /// Ring buffer: pending I-frame payloads (with PID) awaiting acknowledgment.
    pending: Box<[Option<(Pid, Bytes)>]>,
    /// Physical index of `low` in the ring buffer.
    head: usize,
    /// V(A): oldest unacknowledged sequence number.
    low: Seq,
    /// V(S): next sequence number to assign.
    high: Seq,
    /// On a port whose medium may hold a copy of a frame for a while,
    /// what the lifetime guard counts; `None` elsewhere.
    recent: Option<Recent>,
    /// Output queue with S-frame suppression.
    outbox: Vec<Frame>,
}

// PartialEq/Eq: compare only the protocol-significant state, not outbox
// (outbox is transient output, drained between events).
impl PartialEq for TransmitWindow {
    fn eq(&self, other: &Self) -> bool {
        self.pending == other.pending
            && self.head == other.head
            && self.low == other.low
            && self.high == other.high
            && self.recent == other.recent
    }
}
impl Eq for TransmitWindow {}

impl TransmitWindow {
    /// Create an empty transmit window.
    pub(crate) fn new(capacity: u8, modulus: Modulus) -> Self {
        Self {
            pending: vec![None; capacity as usize].into_boxed_slice(),
            head: 0,
            low: Seq::zero(modulus),
            high: Seq::zero(modulus),
            recent: None,
            outbox: Vec::new(),
        }
    }

    // ---------------------------------------------------------------
    // Ring buffer: send / ack / retransmit
    // ---------------------------------------------------------------

    /// Buffer index for a sequence number.
    fn slot(&self, ns: Seq) -> usize {
        (self.head + ns.distance_from(self.low) as usize) % self.pending.len()
    }

    /// Queue an I-frame for transmission.
    ///
    /// Stores the payload for retransmission, advances V(S), and
    /// pushes the I-frame to the output queue.  Returns `Err(data)`
    /// if the send window is full.
    pub(crate) fn send(
        &mut self,
        local: station::Id,
        remote: station::Id,
        vr: Seq,
        pid: Pid,
        data: Bytes,
    ) -> Result<(), Bytes> {
        if self.is_full() {
            return Err(data);
        }
        let ns = self.high;
        let slot = self.slot(ns);
        self.pending[slot] = Some((pid, data.clone()));
        self.high = self.high.next();

        let iframe = Frame::command_i(remote, local, ns, vr, Poll::NoPoll, pid, data);
        self.push(iframe);
        Ok(())
    }

    /// Count acknowledgments for the frame lifetime guard: a port
    /// whose medium may hold a copy of a frame for a lifetime.
    pub(crate) fn guard_lifetime(&mut self) {
        self.recent = Some(Recent::default());
    }

    /// A new frame went out: whether the lifetime timer must be
    /// started for it, which it must when guarding and not running.
    pub(crate) fn start_lifetime(&mut self) -> bool {
        match &mut self.recent {
            Some(recent) if !recent.running => {
                recent.running = true;
                true
            }
            _ => false,
        }
    }

    /// The lifetime timer expired: the epochs turn, and whether the
    /// timer runs on, which it does while anything is outstanding or
    /// still counted.
    pub(crate) fn turn_lifetime_epoch(&mut self) -> bool {
        let outstanding = self.outstanding();
        let Some(recent) = &mut self.recent else {
            return false;
        };
        recent.epochs = [0, recent.epochs[0]];
        recent.running = recent.epochs[1] > 0 || outstanding > 0;
        recent.running
    }

    /// Acknowledge frames up to `nr`.  Clears pending slots and
    /// advances V(A).
    pub(crate) fn acknowledge_up_to(&mut self, nr: Seq) {
        let count = nr.distance_from(self.low) as usize;
        if let Some(recent) = &mut self.recent {
            recent.epochs[0] += u16::from(nr.distance_from(self.low));
        }
        for k in 0..count {
            let idx = (self.head + k) % self.pending.len();
            self.pending[idx] = None;
        }
        self.head = (self.head + count) % self.pending.len();
        self.low = nr;
    }

    /// Retransmit all pending frames from `nr` to V(S) (REJ recovery).
    ///
    /// Re-queues each pending I-frame to the output queue with
    /// suppression applied.
    pub(crate) fn retransmit_from(
        &mut self,
        local: station::Id,
        remote: station::Id,
        vr: Seq,
        nr: Seq,
    ) {
        let count = self.high.distance_from(nr) as usize;
        for k in 0..count {
            let ns = nr.advance(u8::try_from(k).unwrap_or(u8::MAX));
            let slot = self.slot(ns);
            if let Some((pid, ref data)) = self.pending[slot] {
                let iframe =
                    Frame::command_i(remote, local, ns, vr, Poll::NoPoll, pid, data.clone());
                self.push(iframe);
            }
        }
    }

    /// Retransmit one specific pending frame (SREJ recovery).
    pub(crate) fn retransmit_one(
        &mut self,
        local: station::Id,
        remote: station::Id,
        vr: Seq,
        ns: Seq,
    ) {
        let slot = self.slot(ns);
        if let Some((pid, ref data)) = self.pending[slot] {
            let iframe = Frame::command_i(remote, local, ns, vr, Poll::NoPoll, pid, data.clone());
            self.push(iframe);
        }
    }

    // ---------------------------------------------------------------
    // Accessors (mirror ReceiveWindow)
    // ---------------------------------------------------------------

    /// V(S): next sequence number to assign.
    pub(crate) fn vs(&self) -> Seq {
        self.high
    }

    /// V(A): oldest unacknowledged sequence number.
    pub(crate) fn va(&self) -> Seq {
        self.low
    }

    /// Number of outstanding (unacknowledged) frames.
    pub(crate) fn outstanding(&self) -> u8 {
        self.high.distance_from(self.low)
    }

    /// True while nothing has been sent and nothing waits to go out:
    /// the window is as [`TransmitWindow::new`] made it, so a new one
    /// loses nothing.
    pub(crate) fn untouched(&self) -> bool {
        self.low == Seq::zero(self.low.modulus()) && self.high == self.low && self.outbox.is_empty()
    }

    /// True if the send window will take no new frame: k frames are
    /// outstanding, or, guarding a frame lifetime, the frames
    /// outstanding, a new one and those acknowledged within a lifetime
    /// would reach the modulus.  Past that, a copy of an acknowledgment
    /// from the last cycle could fall inside [V(A), V(S)], and a copy of
    /// an I-frame could be taken for the new frame with its number.
    pub(crate) fn is_full(&self) -> bool {
        let outstanding = usize::from(self.outstanding());
        outstanding >= self.pending.len()
            || self.recent.is_some_and(|recent| {
                outstanding + 1 + recent.acknowledged() >= usize::from(self.low.modulus().value())
            })
    }

    /// N(S) for the pending frame at the given index from V(A).
    #[cfg(test)]
    pub(crate) fn pending_ns(&self, index: usize) -> Seq {
        self.low.advance(index as u8)
    }

    /// Read the pending data at the given index from V(A).
    #[cfg(test)]
    pub(crate) fn pending_data(&self, index: usize) -> Option<&Bytes> {
        let ns = self.low.advance(index as u8);
        self.pending[self.slot(ns)].as_ref().map(|(_, data)| data)
    }

    /// Window capacity.
    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        self.pending.len()
    }

    // ---------------------------------------------------------------
    // Output queue (outbox) with S-frame suppression
    // ---------------------------------------------------------------

    /// Push a frame to the output queue, applying suppression rules.
    ///
    /// Sole public entry point — dispatch is internal.
    pub(crate) fn push(&mut self, frame: Frame) {
        use super::frame::ControlField;
        match &frame.control {
            ControlField::I { .. } => self.push_iframe(frame),
            ControlField::S { kind, .. } => match kind {
                SupervisoryKind::Rr => self.push_rr(frame),
                SupervisoryKind::Rej => self.push_rej(frame),
                SupervisoryKind::Rnr => self.push_rnr(frame),
                SupervisoryKind::Srej => self.push_srej(frame),
            },
            ControlField::U { .. } => self.push_unnumbered(frame),
        }
    }

    /// Drain the output queue — returns all frames for transmission.
    /// Send again every frame from V(A) that is not already waiting to
    /// go, which is what a DAMA master's poll asks for: how many went
    /// again (ukza-aqi.23).
    pub(crate) fn resend_unacknowledged(
        &mut self,
        local: station::Id,
        remote: station::Id,
        vr: Seq,
    ) -> usize {
        let mut again = 0;
        for k in 0..self.outstanding() {
            let ns = self.low.advance(k);
            if self.outbox.iter().any(|f| iframe_ns(f) == Some(ns)) {
                continue;
            }
            let slot = self.slot(ns);
            if let Some((pid, ref data)) = self.pending[slot] {
                let iframe =
                    Frame::command_i(remote, local, ns, vr, Poll::NoPoll, pid, data.clone());
                self.push(iframe);
                again += 1;
            }
        }
        again
    }

    /// Put what answers a poll before what uses the turn: a DAMA
    /// master is answered first, and its turn then holds the data
    /// (ukza-aqi.23).
    pub(crate) fn answer_first(&mut self) {
        let (answers, data): (Vec<Frame>, Vec<Frame>) = std::mem::take(&mut self.outbox)
            .into_iter()
            .partition(|f| iframe_ns(f).is_none());
        self.outbox = answers;
        self.outbox.extend(data);
    }

    pub(crate) fn take_frames(&mut self) -> Vec<Frame> {
        std::mem::take(&mut self.outbox)
    }

    // -- Private suppression dispatch --

    fn push_iframe(&mut self, frame: Frame) {
        let nr = iframe_nr(&frame);
        if let Some(nr) = nr {
            self.outbox.retain(|f| !is_rr_subsumed_by(f, nr));
        }
        self.outbox.push(frame);
    }

    fn push_rr(&mut self, frame: Frame) {
        self.outbox.retain(|f| !is_rr(f));
        self.outbox.push(frame);
    }

    fn push_rej(&mut self, frame: Frame) {
        self.outbox.retain(|f| !is_rr(f));
        self.outbox.push(frame);
    }

    fn push_srej(&mut self, frame: Frame) {
        self.outbox.push(frame);
    }

    fn push_rnr(&mut self, frame: Frame) {
        self.outbox.push(frame);
    }

    fn push_unnumbered(&mut self, frame: Frame) {
        self.outbox.push(frame);
    }

    // -- Test helpers --

    #[cfg(test)]
    fn rr_count(&self) -> usize {
        self.outbox.iter().filter(|f| is_rr(f)).count()
    }

    #[cfg(test)]
    fn outbox_len(&self) -> usize {
        self.outbox.len()
    }

    /// Frames waiting to go out.
    pub(crate) fn holding(&self) -> bool {
        !self.outbox.is_empty()
    }
}

// ---------------------------------------------------------------
// Frame classification helpers
// ---------------------------------------------------------------

fn is_rr(frame: &Frame) -> bool {
    matches!(
        frame.control,
        super::frame::ControlField::S {
            kind: SupervisoryKind::Rr,
            ..
        }
    )
}

fn iframe_ns(frame: &Frame) -> Option<Seq> {
    match frame.control {
        super::frame::ControlField::I { ns, .. } => Some(ns),
        _ => None,
    }
}

fn iframe_nr(frame: &Frame) -> Option<Seq> {
    match frame.control {
        super::frame::ControlField::I { nr, .. } => Some(nr),
        _ => None,
    }
}

fn is_rr_subsumed_by(frame: &Frame, nr: Seq) -> bool {
    match frame.control {
        // An RR response with F set answers a poll: an I-frame
        // acknowledges as much, but says nothing of the poll, so the
        // answer stands (ukza-aqi.23).
        super::frame::ControlField::S {
            poll_final: super::frame::PollFinal::Final(super::frame::Final::Final),
            ..
        } => false,
        super::frame::ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: rr_nr,
            ..
        } => {
            let distance = rr_nr.distance_from(nr);
            distance == 0 || distance >= nr.modulus().value() / 2
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax25::frame::*;
    use crate::station;
    use proptest::prelude::*;

    fn test_id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    fn seq(v: u8) -> Seq {
        Seq::new(v, Modulus::Mod8).unwrap()
    }

    fn local() -> station::Id {
        test_id("NJ7P")
    }
    fn remote() -> station::Id {
        test_id("N7LEM")
    }

    fn make_rr(nr: u8) -> Frame {
        Frame::response_s(
            test_id("NJ7P"),
            test_id("N7LEM"),
            SupervisoryKind::Rr,
            seq(nr),
            Final::NotFinal,
        )
    }

    fn make_rej(nr: u8) -> Frame {
        Frame::response_s(
            test_id("NJ7P"),
            test_id("N7LEM"),
            SupervisoryKind::Rej,
            seq(nr),
            Final::NotFinal,
        )
    }

    fn make_rnr(nr: u8) -> Frame {
        Frame::response_s(
            test_id("NJ7P"),
            test_id("N7LEM"),
            SupervisoryKind::Rnr,
            seq(nr),
            Final::NotFinal,
        )
    }

    fn make_iframe(ns: u8, nr: u8) -> Frame {
        Frame::command_i(
            test_id("NJ7P"),
            test_id("N7LEM"),
            seq(ns),
            seq(nr),
            Poll::NoPoll,
            Pid::NoLayer3,
            Bytes::from_static(b"data"),
        )
    }

    // =========================================================================
    // Ring buffer tests
    // =========================================================================

    #[test]
    fn send_advances_vs() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        assert_eq!(tw.vs(), seq(0));
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"a"),
        )
        .unwrap();
        assert_eq!(tw.vs(), seq(1));
        assert_eq!(tw.va(), seq(0));
        assert_eq!(tw.outstanding(), 1);
    }

    #[test]
    fn send_full_window_rejected() {
        let mut tw = TransmitWindow::new(2, Modulus::Mod8);
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"a"),
        )
        .unwrap();
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"b"),
        )
        .unwrap();
        assert!(tw.is_full());
        let err = tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"c"),
        );
        assert!(err.is_err());
        assert_eq!(tw.outstanding(), 2);
    }

    #[test]
    fn acknowledge_advances_va() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"a"),
        )
        .unwrap();
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"b"),
        )
        .unwrap();
        tw.acknowledge_up_to(seq(1));
        assert_eq!(tw.va(), seq(1));
        assert_eq!(tw.outstanding(), 1);
    }

    #[test]
    fn acknowledge_all_clears_window() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"a"),
        )
        .unwrap();
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"b"),
        )
        .unwrap();
        tw.acknowledge_up_to(seq(2));
        assert_eq!(tw.outstanding(), 0);
        assert!(!tw.is_full());
    }

    #[test]
    fn send_after_ack_reuses_slots() {
        let mut tw = TransmitWindow::new(2, Modulus::Mod8);
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"a"),
        )
        .unwrap();
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"b"),
        )
        .unwrap();
        assert!(tw.is_full());
        tw.acknowledge_up_to(seq(1));
        // Slot freed — can send again.
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"c"),
        )
        .unwrap();
        assert_eq!(tw.outstanding(), 2);
        assert_eq!(tw.vs(), seq(3));
        assert_eq!(tw.va(), seq(1));
    }

    #[test]
    fn retransmit_from_re_queues_to_outbox() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"a"),
        )
        .unwrap();
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"b"),
        )
        .unwrap();
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"c"),
        )
        .unwrap();
        // Drain initial I-frames.
        tw.take_frames();

        // REJ from nr=1: retransmit frames 1 and 2.
        tw.retransmit_from(local(), remote(), seq(0), seq(1));
        let frames = tw.take_frames();
        assert_eq!(frames.len(), 2);
        // Both are I-frames.
        assert!(matches!(frames[0].control, ControlField::I { .. }));
        assert!(matches!(frames[1].control, ControlField::I { .. }));
    }

    #[test]
    fn a_frame_sent_again_keeps_the_pid_it_was_sent_with() {
        // NET/ROM rides on PID 0xCF and text on 0xF0, and one link
        // has both on it at once.  A frame sent again is the same
        // frame: were the retransmission to write 0xF0 over 0xCF, a
        // neighbor's circuit traffic would arrive at the far end's
        // text service instead of its router.
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NetRom,
            Bytes::from_static(b"circuit"),
        )
        .unwrap();
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"text"),
        )
        .unwrap();
        tw.take_frames();

        // REJ from N(R) 0: both go again, each as it was sent.
        tw.retransmit_from(local(), remote(), seq(0), seq(0));
        let frames = tw.take_frames();
        assert_eq!(
            frames
                .iter()
                .map(|f| (f.pid, f.info.clone()))
                .collect::<std::vec::Vec<_>>(),
            std::vec![
                (Some(Pid::NetRom), Bytes::from_static(b"circuit")),
                (Some(Pid::NoLayer3), Bytes::from_static(b"text")),
            ]
        );

        // And the one frame SREJ asks for.
        tw.retransmit_one(local(), remote(), seq(0), seq(0));
        let frames = tw.take_frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].pid, Some(Pid::NetRom));
        assert_eq!(frames[0].info, Bytes::from_static(b"circuit"));
    }

    #[test]
    fn retransmit_one_re_queues_single_frame() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"a"),
        )
        .unwrap();
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"b"),
        )
        .unwrap();
        tw.take_frames();

        tw.retransmit_one(local(), remote(), seq(0), seq(1));
        let frames = tw.take_frames();
        assert_eq!(frames.len(), 1);
    }

    #[test]
    fn wrapping_send_and_ack() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        // Fill to seq 7, ack to 6.
        for _ in 0..4 {
            tw.send(
                local(),
                remote(),
                seq(0),
                Pid::NoLayer3,
                Bytes::from_static(b"x"),
            )
            .unwrap();
        }
        tw.acknowledge_up_to(seq(4));
        for _ in 0..4 {
            tw.send(
                local(),
                remote(),
                seq(0),
                Pid::NoLayer3,
                Bytes::from_static(b"y"),
            )
            .unwrap();
        }
        tw.acknowledge_up_to(seq(0)); // wrapped!
        assert_eq!(tw.va(), seq(0));
        assert_eq!(tw.vs(), seq(0));
        assert_eq!(tw.outstanding(), 0);
    }

    // =========================================================================
    // Outbox suppression tests (same as before)
    // =========================================================================

    #[test]
    fn push_rr_replaces_earlier_rr() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.push(make_rr(1));
        tw.push(make_rr(3));
        assert_eq!(tw.rr_count(), 1);
        assert_eq!(tw.outbox_len(), 1);
    }

    #[test]
    fn push_iframe_removes_subsumed_rr() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.push(make_rr(2));
        tw.push(make_iframe(0, 3));
        assert_eq!(tw.rr_count(), 0);
        assert_eq!(tw.outbox_len(), 1);
    }

    #[test]
    fn push_rej_removes_rr() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.push(make_rr(2));
        tw.push(make_rej(0));
        assert_eq!(tw.rr_count(), 0);
    }

    #[test]
    fn rnr_not_suppressed() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.push(make_rnr(2));
        tw.push(make_rr(3));
        assert_eq!(tw.outbox_len(), 2);
    }

    #[test]
    fn send_iframe_suppresses_queued_rr() {
        // Integration: send() pushes an I-frame with piggybacked N(R).
        // If an RR is already queued with lower N(R), it should be suppressed.
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.push(make_rr(1));
        tw.send(
            local(),
            remote(),
            seq(2),
            Pid::NoLayer3,
            Bytes::from_static(b"data"),
        )
        .unwrap();
        // The RR(1) should be suppressed by the I-frame's N(R)=2.
        assert_eq!(tw.rr_count(), 0);
    }

    #[test]
    fn retransmit_suppresses_subsumed_rr() {
        // REJ retransmit re-queues I-frames.  If the I-frame's piggybacked
        // N(R) subsumes a queued RR's N(R), the RR is suppressed.
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.send(
            local(),
            remote(),
            seq(0),
            Pid::NoLayer3,
            Bytes::from_static(b"a"),
        )
        .unwrap();
        tw.take_frames();

        // RR with N(R)=0 — retransmit with vr=2 produces I-frame with N(R)=2,
        // which subsumes RR(0).
        tw.push(make_rr(0));
        tw.retransmit_from(local(), remote(), seq(2), seq(0));
        assert_eq!(tw.rr_count(), 0, "I-frame N(R)=2 should subsume RR(0)");
    }

    #[test]
    fn drain_empties_outbox() {
        let mut tw = TransmitWindow::new(4, Modulus::Mod8);
        tw.push(make_rr(1));
        let frames = tw.take_frames();
        assert_eq!(frames.len(), 1);
        assert!(tw.take_frames().is_empty());
    }

    // =========================================================================
    // Property-based tests
    // =========================================================================

    #[derive(Debug, Clone)]
    enum TxEvent {
        Send,
        Ack(u8),
        PushRR(u8),
        PushREJ(u8),
        PushRNR(u8),
        Drain,
    }

    fn tx_event_strategy() -> impl Strategy<Value = TxEvent> {
        prop_oneof![
            3 => Just(TxEvent::Send),
            2 => (0u8..8).prop_map(TxEvent::Ack),
            2 => (0u8..8).prop_map(TxEvent::PushRR),
            1 => (0u8..8).prop_map(TxEvent::PushREJ),
            1 => (0u8..8).prop_map(TxEvent::PushRNR),
            2 => Just(TxEvent::Drain),
        ]
    }

    fn apply_tx_event(tw: &mut TransmitWindow, event: &TxEvent) {
        match event {
            TxEvent::Send => {
                let _ = tw.send(
                    local(),
                    remote(),
                    seq(0),
                    Pid::NoLayer3,
                    Bytes::from_static(b"x"),
                );
            }
            TxEvent::Ack(nr) => {
                if let Some(nr_seq) = Seq::new(*nr, Modulus::Mod8)
                    && nr_seq.in_window(tw.va(), tw.vs())
                    && nr_seq != tw.va()
                {
                    tw.acknowledge_up_to(nr_seq);
                }
            }
            TxEvent::PushRR(nr) => tw.push(make_rr(*nr)),
            TxEvent::PushREJ(nr) => tw.push(make_rej(*nr)),
            TxEvent::PushRNR(nr) => tw.push(make_rnr(*nr)),
            TxEvent::Drain => {
                tw.take_frames();
            }
        }
    }

    fn check_tx_invariants(tw: &TransmitWindow) {
        // SendWindowBounded.
        assert!(
            tw.outstanding() as usize <= tw.capacity(),
            "SendWindowBounded: outstanding={} capacity={}",
            tw.outstanding(),
            tw.capacity()
        );
        // AtMostOneRR.
        assert!(tw.rr_count() <= 1, "AtMostOneRR: {}", tw.rr_count());
    }

    proptest! {
        #[test]
        fn tx_window_random_events(
            events in prop::collection::vec(tx_event_strategy(), 1..30)
        ) {
            let mut tw = TransmitWindow::new(4, Modulus::Mod8);
            check_tx_invariants(&tw);
            for event in &events {
                apply_tx_event(&mut tw, event);
                check_tx_invariants(&tw);
            }
        }

        #[test]
        fn send_ack_cycle(
            send_count in 1u8..5,
            ack_count in 0u8..5,
        ) {
            let mut tw = TransmitWindow::new(4, Modulus::Mod8);
            for _ in 0..send_count {
                let _ = tw.send(local(), remote(), seq(0), Pid::NoLayer3, Bytes::from_static(b"x"));
            }
            let nr = ack_count.min(tw.vs().value());
            if let Some(nr_seq) = Seq::new(nr, Modulus::Mod8)
                && nr_seq.in_window(tw.va(), tw.vs())
                && nr_seq != tw.va()
            {
                tw.acknowledge_up_to(nr_seq);
            }
            check_tx_invariants(&tw);
            assert_eq!(
                tw.outstanding() as usize,
                tw.vs().distance_from(tw.va()) as usize,
                "PendingMatchesOutstanding"
            );
        }
    }
}
