//! Transmit window — the output-side analogue of [`recv_window`].
//!
//! Combines the pieces sent and not yet acknowledged, held by
//! [`Unacknowledged`] between V(A) and V(S) as NET/ROM's and ROSE's
//! are, with an output queue that applies S-frame suppression rules.
//!
//! Suppression rules on the output queue:
//! - I-frame with N(R) supersedes any queued RR with N(R) ≤ that value
//! - REJ supersedes any queued RR
//! - Later RR supersedes earlier RR
//! - SREJ does not suppress RR
//! - RNR is never suppressed
//! - An RR with F set answers a poll and is never suppressed
//!
//! Design: [`docs/design/transmit-window.md`], TLA+ model: `ax25_tx_window.tla`

use std::num::NonZeroU8;

use bytes::Bytes;

use super::frame::{Final, Frame, Modulus, Pid, Poll, Seq, SupervisoryKind, UnnumberedKind};
use crate::seq::Unacknowledged;
use crate::station;

/// What the frame lifetime guard counts: frames acknowledged in this
/// epoch and the one before, each a lifetime long, and whether the
/// lifetime timer that turns them is running (ukza-ekp).
///
/// An acknowledgment counted is forgotten no sooner than a lifetime
/// after it was taken, since it moves to the older epoch when its own
/// ends and goes when that one does.
#[derive(Debug, Clone, Copy, Default)]
struct Recent {
    epochs: [u16; 2],
    /// The SABM(E) this link answered, while the medium may still hold
    /// a copy of it, and the epochs turned since (ukza-831.49).
    answered: Option<(UnnumberedKind, u8)>,
    running: bool,
}

impl Recent {
    /// A lifetime has gone by: the epochs turn, an answered SABM(E)
    /// is a turn older, and whether the timer runs on, which it does
    /// while anything is outstanding, still counted, or still answered.
    fn turn(&mut self, outstanding: u8) -> bool {
        self.epochs = [0, self.epochs[0]];
        self.answered = match self.answered {
            Some((kind, 0)) => Some((kind, 1)),
            _ => None,
        };
        self.running = self.epochs[1] > 0 || outstanding > 0 || self.answered.is_some();
        self.running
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
        }
    }

    /// An empty window holding at most `at_once` pieces, as
    /// [`TransmitWindow::new`] makes it, that keeps what this one's
    /// lifetime guard knows.  The medium still holds whatever copies it
    /// held: the acknowledgments counted and the SABM(E) answered are
    /// no less recent for the window having been renegotiated.
    pub(crate) fn renewed(&self, at_once: NonZeroU8, modulus: Modulus) -> Self {
        Self {
            recent: self.recent,
            ..Self::new(at_once, modulus)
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
        let ns = self
            .unacked
            .send((pid, data.clone()))
            .map_err(|(_, data)| data)?;
        self.push(Frame::command_i(
            remote,
            local,
            ns,
            vr,
            Poll::NoPoll,
            pid,
            data,
        ));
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
    /// timer runs on, which it does while anything is outstanding,
    /// still counted, or still answered.
    pub(crate) fn turn_lifetime_epoch(&mut self) -> bool {
        let outstanding = self.outstanding();
        let Some(recent) = &mut self.recent else {
            return false;
        };
        recent.turn(outstanding)
    }

    /// A SABM(E) of `kind` was answered: a copy of it is not a reset
    /// until two epochs have turned, which is a lifetime at least.
    /// Whether the lifetime timer must be started for it.
    pub(crate) fn answered(&mut self, kind: UnnumberedKind) -> bool {
        let Some(recent) = &mut self.recent else {
            return false;
        };
        recent.answered = Some((kind, 0));
        !std::mem::replace(&mut recent.running, true)
    }

    /// Whether a SABM(E) of `kind` may be a copy of the one answered.
    pub(crate) fn repeats(&self, kind: UnnumberedKind) -> bool {
        self.recent
            .and_then(|recent| recent.answered)
            .is_some_and(|(answered, _)| answered == kind)
    }

    /// Acknowledge frames up to `nr`, which the caller has checked
    /// lies between V(A) and V(S): those pieces are dropped and V(A)
    /// is `nr`.
    pub(crate) fn acknowledge_up_to(&mut self, nr: Seq) {
        let count = self.unacked.acknowledge(nr).unwrap_or(0);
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
        }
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

    /// Number of outstanding (unacknowledged) frames.
    pub(crate) fn outstanding(&self) -> u8 {
        self.unacked.outstanding()
    }

    /// True while nothing has been sent and nothing waits to go out:
    /// the window is as [`TransmitWindow::new`] made it, so a new one
    /// loses nothing.
    pub(crate) fn untouched(&self) -> bool {
        let va = self.unacked.va();
        va == Seq::zero(va.modulus()) && self.unacked.is_empty() && self.outbox.is_empty()
    }

    /// True if the send window will take no new frame: k frames are
    /// outstanding, or, guarding a frame lifetime, the frames
    /// outstanding, the window and those acknowledged within a lifetime
    /// would reach the modulus.  Past that, a copy of an acknowledgment
    /// from the last cycle could fall inside [V(A), V(S)], and the peer,
    /// which keeps a frame up to k - 1 ahead of V(R), could keep a copy
    /// of an earlier use of a number for the frame now sent with it
    /// (ukza-831.50).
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

    /// A DAMA master's turn (ukza-aqi.23): what answers its poll, then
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
        let pieces: Vec<Frame> = self
            .unacked
            .held()
            .map(|(ns, piece)| Self::iframe(local, remote, vr, ns, piece))
            .collect();
        for iframe in pieces {
            self.push_iframe(iframe);
        }
        (self.take_frames(), again)
    }

    /// A DAMA master's turn while the peer is busy: what answers its
    /// poll and no piece, as Linux's `ax25_ds_enquiry_response`
    /// requeues nothing while the peer's receiver is busy; and how
    /// many pieces have gone before, which stay held for a later turn.
    pub(crate) fn answers(&mut self) -> (Vec<Frame>, usize) {
        let unacknowledged = self.withdraw_pieces();
        (self.take_frames(), unacknowledged)
    }

    /// Take the I-frames out of the outbox, leaving what answers, and
    /// count the pieces that have gone before: those with no copy
    /// waiting to go.  The pieces stay held from V(A).
    fn withdraw_pieces(&mut self) -> usize {
        let queued: Vec<Seq> = self.outbox.iter().filter_map(iframe_ns).collect();
        self.outbox.retain(|f| iframe_ns(f).is_none());
        self.unacked
            .held()
            .filter(|(ns, _)| !queued.contains(ns))
            .count()
    }

    /// Drain the output queue — returns all frames for transmission.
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
        self.outbox.retain(|f| !is_plain_rr(f));
        self.outbox.push(frame);
    }

    fn push_rej(&mut self, frame: Frame) {
        self.outbox.retain(|f| !is_plain_rr(f));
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

    /// Frames waiting to go out.
    pub(crate) fn holding(&self) -> bool {
        !self.outbox.is_empty()
    }
}

// ---------------------------------------------------------------
// Frame classification helpers
// ---------------------------------------------------------------

/// An RR that answers no poll.  An RR response with F set answers
/// one: a later RR, a REJ or an I-frame acknowledges as much, but says
/// nothing of the poll, so the answer stands (ukza-aqi.23,
/// ukza-831.96.40).
fn is_plain_rr(frame: &Frame) -> bool {
    use super::frame::{ControlField, PollFinal};
    matches!(
        frame.control,
        ControlField::S {
            kind: SupervisoryKind::Rr,
            poll_final,
            ..
        } if poll_final != PollFinal::Final(Final::Final)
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
        // An RR response with F set answers a poll, which the I-frame
        // does not (see `is_plain_rr`).
        super::frame::ControlField::S {
            poll_final: super::frame::PollFinal::Final(Final::Final),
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
mod tests;
