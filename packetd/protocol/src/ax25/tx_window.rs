//! Transmit window — the output-side analogue of [`recv_window`].
//!
//! Combines the pieces sent and not yet acknowledged, held by
//! [`Unacknowledged`] between V(A) and V(S) as NET/ROM's and ROSE's
//! are, with an output queue that applies S-frame suppression rules.
//!
//! Suppression rules on the output queue:
//! - I-frame supersedes any queued RR, whose N(R) is never ahead of its own
//! - REJ supersedes any queued RR
//! - Later RR supersedes earlier RR
//! - SREJ does not suppress RR
//! - RNR is never suppressed
//! - An RR with F set answers a poll and is never suppressed
//!
//! Design: [`docs/packetd/design/transmit-window.md`], TLA+ model: `ax25_tx_window.tla`

use std::num::NonZeroU8;
use std::time::Duration;

use bytes::Bytes;

use crate::paclen::Tally;
use crate::seq::Unacknowledged;
use urf::ax25::codec::Frame;
use urf::station;
use urf_protocol::ax25::{Final, Modulus, Pid, Poll, Seq, SupervisoryKind, UnnumberedKind};

/// What the frame lifetime guard counts: frames acknowledged in this
/// epoch and the one before, each a lifetime long, and whether the
/// lifetime timer that turns them is running.
///
/// An acknowledgment counted is forgotten no sooner than a lifetime
/// after it was taken, since it moves to the older epoch when its own
/// ends and goes when that one does.
#[derive(Debug, Clone, Copy)]
struct Recent {
    lifetime: Duration,
    epochs: [u16; 2],
    /// The SABM(E) this link answered, or the peer's that crossed its
    /// own, while the medium may still hold it or a copy of it, and
    /// the epochs turned since.
    answered: Option<(UnnumberedKind, u8)>,
    running: bool,
}

impl Recent {
    /// A lifetime has gone by: the epochs turn, an answered SABM(E)
    /// is a turn older, and the lifetime the timer runs on for, if it
    /// does, which it does while anything is outstanding, still
    /// counted, or still answered.
    fn turn(&mut self, outstanding: u8) -> Option<Duration> {
        self.epochs = [0, self.epochs[0]];
        self.answered = match self.answered {
            Some((kind, 0)) => Some((kind, 1)),
            _ => None,
        };
        self.running = self.epochs[1] > 0 || outstanding > 0 || self.answered.is_some();
        self.running.then_some(self.lifetime)
    }

    fn start(&mut self) -> Option<Duration> {
        (!std::mem::replace(&mut self.running, true)).then_some(self.lifetime)
    }

    fn acknowledged(self) -> usize {
        usize::from(self.epochs[0]) + usize::from(self.epochs[1])
    }
}

/// Unified transmit window: the unacknowledged pieces + output queue.
#[derive(Debug, Clone)]
pub(crate) struct TransmitWindow {
    /// What is out: V(A) to V(S) and each piece's PID and data, for
    /// sending again.
    unacked: Unacknowledged<Modulus, (Pid, Bytes)>,
    /// On a port whose medium may hold a copy of a frame for a while,
    /// what the lifetime guard counts; `None` elsewhere.
    recent: Option<Recent>,
    /// Output queue with S-frame suppression.
    outbox: Vec<Frame>,
    first_unsent: Seq,
    sent_again: u64,
    tally: Tally,
    before_enquiry: u8,
    polled: bool,
    selected: Vec<Seq>,
}

impl TransmitWindow {
    /// An empty window holding at most `at_once` pieces, which a
    /// [`WindowSize`](super::state::WindowSize) keeps below the
    /// modulus.
    pub(crate) fn new(at_once: NonZeroU8, modulus: Modulus) -> Self {
        Self {
            unacked: Unacknowledged::new(modulus, at_once)
                .expect("a window size is smaller than its modulus"),
            recent: None,
            outbox: Vec::new(),
            first_unsent: Seq::zero(modulus),
            sent_again: 0,
            tally: Tally::default(),
            before_enquiry: 0,
            polled: false,
            selected: Vec::new(),
        }
    }

    // ---------------------------------------------------------------
    // The unacknowledged: send / ack / retransmit
    // ---------------------------------------------------------------

    /// The I-frame that sends piece `ns` again, or first.
    fn iframe(
        local: station::Id,
        remote: station::Id,
        vr: Seq,
        ns: Seq,
        piece: &(Pid, Bytes),
    ) -> Frame {
        let (pid, data) = piece;
        Frame::command_i(remote, local, ns, vr, Poll::NoPoll, *pid, data.clone())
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
        let ns = self.unacked.send((pid, data.clone())).map_err(|(_, data)| data)?;
        self.push(Frame::command_i(remote, local, ns, vr, Poll::NoPoll, pid, data));
        Ok(())
    }

    /// Count acknowledgments for the frame lifetime guard: a port
    /// whose medium may hold a copy of a frame for a lifetime.
    pub(crate) fn guard_lifetime(&mut self, lifetime: Duration) {
        self.recent = Some(Recent { lifetime, epochs: [0; 2], answered: None, running: false });
    }

    /// A new frame went out: the lifetime to start the timer with, if
    /// it must be started for it, which it must when guarding and not
    /// running.
    pub(crate) fn start_lifetime(&mut self) -> Option<Duration> {
        self.recent.as_mut().and_then(Recent::start)
    }

    /// The lifetime timer expired: the epochs turn, and the lifetime
    /// the timer runs on for, if it does, which it does while anything
    /// is outstanding, still counted, or still answered.
    pub(crate) fn turn_lifetime_epoch(&mut self) -> Option<Duration> {
        let outstanding = self.outstanding();
        let Some(recent) = &mut self.recent else {
            return None;
        };
        recent.turn(outstanding)
    }

    /// A SABM(E) of `kind` was answered: a copy of it is not a reset
    /// until two epochs have turned, which is a lifetime at least.
    /// The lifetime to start the timer with, if it must be started for
    /// it.
    pub(crate) fn answered(&mut self, kind: UnnumberedKind) -> Option<Duration> {
        let Some(recent) = &mut self.recent else {
            return None;
        };
        recent.answered = Some((kind, 0));
        recent.start()
    }

    /// Whether a SABM(E) of `kind` may be a copy of the one answered.
    pub(crate) fn repeats(&self, kind: UnnumberedKind) -> bool {
        self.recent.and_then(|recent| recent.answered).is_some_and(|(answered, _)| answered == kind)
    }

    /// Acknowledge frames up to `nr`, which the caller has checked
    /// lies between V(A) and V(S): those pieces are dropped and V(A)
    /// is `nr`.
    pub(crate) fn acknowledge_up_to(&mut self, nr: Seq) {
        let va = self.unacked.va();
        let count = self.unacked.acknowledge(nr).unwrap_or(0);
        self.forget_acknowledged(va, count);
        self.before_enquiry = self.before_enquiry.saturating_sub(count);
        if let Some(recent) = &mut self.recent {
            recent.epochs[0] += u16::from(count);
        }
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
        let again: Vec<Frame> = self
            .unacked
            .held()
            .skip_while(|(ns, _)| *ns != nr)
            .map(|(ns, piece)| Self::iframe(local, remote, vr, ns, piece))
            .collect();
        for iframe in again {
            self.push(iframe);
        }
        self.before_enquiry = 0;
    }

    /// Retransmit one specific pending frame (SREJ recovery).
    pub(crate) fn retransmit_one(
        &mut self,
        local: station::Id,
        remote: station::Id,
        vr: Seq,
        ns: Seq,
    ) {
        let again = self
            .unacked
            .held()
            .find(|(held, _)| *held == ns)
            .map(|(ns, piece)| Self::iframe(local, remote, vr, ns, piece));
        if let Some(iframe) = again {
            self.push(iframe);
            self.remember(ns);
            self.tally.lost += 1;
        }
    }

    fn remember(&mut self, ns: Seq) {
        if !self.selected.contains(&ns) {
            self.selected.push(ns);
        }
    }

    fn forget_acknowledged(&mut self, va: Seq, count: u8) {
        self.selected.retain(|ns| ns.distance_from(va) >= count);
    }

    pub(crate) fn sent_since_enquiry(&self, ns: Seq) -> bool {
        self.selected.contains(&ns)
    }

    pub(crate) fn rejected(&mut self) {
        self.tally.lost += 1;
    }

    pub(crate) fn missing_at_enquiry(&mut self) {
        if self.before_enquiry > 0 && !self.sent_since_enquiry(self.va()) {
            self.tally.lost += 1;
        }
    }

    pub(crate) fn enquire(&mut self, enquiry: Frame) {
        self.selected.clear();
        self.before_enquiry = self.outstanding();
        self.polled = true;
        self.push(enquiry);
    }

    // ---------------------------------------------------------------
    // Accessors (mirror ReceiveWindow)
    // ---------------------------------------------------------------

    /// V(S): next sequence number to assign.
    pub(crate) fn vs(&self) -> Seq {
        self.unacked.vs()
    }

    /// V(A): oldest unacknowledged sequence number.
    pub(crate) fn va(&self) -> Seq {
        self.unacked.va()
    }

    pub(crate) fn at_once(&self) -> NonZeroU8 {
        self.unacked.at_once()
    }

    pub(crate) fn hold_at_most(&mut self, at_once: NonZeroU8) {
        self.unacked.hold_at_most(at_once);
    }

    /// Number of outstanding (unacknowledged) frames.
    pub(crate) fn outstanding(&self) -> u8 {
        self.unacked.outstanding()
    }

    /// True if the send window will take no new frame: k frames are
    /// outstanding, or, guarding a frame lifetime, the frames
    /// outstanding, the window and those acknowledged within a lifetime
    /// would reach the modulus.  Past that, a copy of an acknowledgment
    /// from the last cycle could fall inside [V(A), V(S)], and the peer,
    /// which keeps a frame up to k - 1 ahead of V(R), could keep a copy
    /// of an earlier use of a number for the frame now sent with it.
    pub(crate) fn is_full(&self) -> bool {
        let outstanding = usize::from(self.outstanding());
        self.unacked.is_full()
            || self.recent.is_some_and(|recent| {
                outstanding + usize::from(self.unacked.at_once().get()) + recent.acknowledged()
                    >= usize::from(self.unacked.va().modulus().value())
            })
    }

    // ---------------------------------------------------------------
    // Output queue (outbox) with S-frame suppression
    // ---------------------------------------------------------------

    /// Push a frame to the output queue, applying suppression rules.
    ///
    /// Sole public entry point.
    pub(crate) fn push(&mut self, frame: Frame) {
        use urf_protocol::ax25::ControlField;
        match frame.control() {
            // Every queued plain RR acknowledges no more than the I-frame:
            // each was V(R) when it was pushed, V(R) only advances while the
            // outbox holds anything, and an I-frame is built at the current
            // V(R).  Comparing the two N(R)s cannot tell an RR lagging by more
            // than half the modulus, which a DAMA hold allows, from one ahead,
            // and there is no RR ahead to keep.
            ControlField::I { .. }
            | ControlField::S { kind: SupervisoryKind::Rr | SupervisoryKind::Rej, .. } => {
                self.outbox.retain(|f| !is_plain_rr(f));
            }
            ControlField::U { kind: UnnumberedKind::Ua, .. } => {
                if let Some(waiting) = self.outbox.iter_mut().find(|f| is_ua(f)) {
                    *waiting = frame;
                    return;
                }
            }
            ControlField::S { kind: SupervisoryKind::Rnr | SupervisoryKind::Srej, .. }
            | ControlField::U { .. } => {}
        }
        self.outbox.push(frame);
    }

    /// A DAMA master's turn: what answers its poll, then
    /// every piece from V(A) in N(S) order, as Linux's
    /// `ax25_ds_enquiry_response` requeues them ahead of what is still
    /// to go; and how many of those pieces have gone before.
    pub(crate) fn turn(
        &mut self,
        local: station::Id,
        remote: station::Id,
        vr: Seq,
    ) -> (Vec<Frame>, usize) {
        let again = self.withdraw_pieces();
        self.polled |= again > 0;
        let pieces: Vec<Frame> = self
            .unacked
            .held()
            .map(|(ns, piece)| Self::iframe(local, remote, vr, ns, piece))
            .collect();
        for iframe in pieces {
            self.push(iframe);
        }
        (self.take_frames(), again)
    }

    /// A DAMA master's turn while the peer is busy: what answers its
    /// poll and no piece, as Linux's `ax25_ds_enquiry_response`
    /// requeues nothing while the peer's receiver is busy.  The
    /// pieces stay held for a later turn.
    pub(crate) fn answers(&mut self) -> Vec<Frame> {
        self.withdraw_pieces();
        self.polled = true;
        self.take_frames()
    }

    /// Take the I-frames out of the outbox, leaving what answers, and
    /// count the pieces that have gone before: those with no copy
    /// waiting to go.  The pieces stay held from V(A).
    fn withdraw_pieces(&mut self) -> usize {
        let queued: Vec<Seq> = self.outbox.iter().filter_map(iframe_ns).collect();
        self.outbox.retain(|f| iframe_ns(f).is_none());
        self.unacked.held().filter(|(ns, _)| !queued.contains(ns)).count()
    }

    pub(crate) fn withdraw_srejs(&mut self, withdrawn: impl Fn(Seq) -> bool) {
        self.outbox.retain(|f| !nr_of(SupervisoryKind::Srej, f).is_some_and(&withdrawn));
    }

    pub(crate) fn withdraw_rej(&mut self, nr: Seq) -> bool {
        let waiting = self.outbox.len();
        self.outbox.retain(|f| nr_of(SupervisoryKind::Rej, f) != Some(nr));
        self.outbox.len() < waiting
    }

    /// Drain the output queue — returns all frames for transmission.
    pub(crate) fn take_frames(&mut self) -> Vec<Frame> {
        for frame in &self.outbox {
            let Some(ns) = iframe_ns(frame) else {
                continue;
            };
            self.tally.frames += 1;
            self.tally.data += frame.info().len();
            if ns == self.first_unsent {
                self.first_unsent = ns.next();
            } else {
                self.sent_again += 1;
            }
        }
        std::mem::take(&mut self.outbox)
    }

    pub(crate) fn take_sent_again(&mut self) -> u64 {
        std::mem::take(&mut self.sent_again)
    }

    pub(crate) fn take_tally(&mut self) -> Tally {
        std::mem::take(&mut self.tally)
    }

    pub(crate) fn take_polled(&mut self) -> bool {
        std::mem::take(&mut self.polled)
    }
}

// ---------------------------------------------------------------
// Frame classification helpers
// ---------------------------------------------------------------

/// An RR that neither asks nor answers a poll.  An RR response with F
/// set answers one: a later RR, a REJ or an I-frame acknowledges as
/// much, but says nothing of the poll, so the answer stands.
fn is_plain_rr(frame: &Frame) -> bool {
    use urf_protocol::ax25::{ControlField, PollFinal};
    matches!(
        frame.control(),
        ControlField::S {
            kind: SupervisoryKind::Rr,
            poll_final: PollFinal::Final(Final::NotFinal),
            ..
        }
    )
}

fn is_ua(frame: &Frame) -> bool {
    use urf_protocol::ax25::ControlField;
    matches!(frame.control(), ControlField::U { kind: UnnumberedKind::Ua, .. })
}

fn nr_of(asked: SupervisoryKind, frame: &Frame) -> Option<Seq> {
    match frame.control() {
        urf_protocol::ax25::ControlField::S { kind, nr, .. } if kind == asked => Some(nr),
        _ => None,
    }
}

fn iframe_ns(frame: &Frame) -> Option<Seq> {
    match frame.control() {
        urf_protocol::ax25::ControlField::I { ns, .. } => Some(ns),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
