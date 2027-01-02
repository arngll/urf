# Transmit Window

## Problem

On the receive side of an AX.25 link, one type, `ReceiveWindow`, owns
the ring buffer, the sequence numbers that bound it, resequencing and
gap detection.

The transmit side has more to keep.  The payload of every unacknowledged
I-frame has to be held for retransmission, together with V(A), V(S) and
the window size.  Frames that are ready to send also wait in an output
queue, where a newer S-frame can make an older one unnecessary.  If
these were separate fields of the connected state, the send-window logic
would be spread across that state's methods, and anything that changes
the negotiated parameters would have to remember to reset each of them.

## Decision

`TransmitWindow` owns all of it and mirrors `ReceiveWindow`:

| ReceiveWindow | TransmitWindow |
|---------------|----------------|
| `buf: Box<[Option<T>]>`, a ring buffer | `unacked: Unacknowledged<Modulus, (Pid, Bytes)>` |
| `vr: Seq` (V(R), next expected) | `unacked.va()` (V(A), oldest unacknowledged) |
| `high: Seq` (highest received + 1) | `unacked.vs()` (V(S), next to assign) |
| `capacity()` (window size) | `unacked.at_once()` (window size) |
| `insert(ns, item)`: store at its slot | `send(..., data)`: store at V(S), advance, queue the I-frame |
| `take_next()`: take the next frame in sequence | `take_frames()`: drain the output queue |
| — | `acknowledge_up_to(nr)`: drop the pieces before `nr` |
| — | `retransmit_from(..., nr)`: queue the pieces from `nr` up to V(S) again (REJ) |
| — | `retransmit_one(..., ns)`: queue piece `ns` again (SREJ) |
| — | `push(frame)`: queue an S- or U-frame, with suppression |
| — | `outbox: Vec<Frame>`: the output queue |

The outbox has no counterpart on the receive side.  The receive side
delivers data to the session one frame at a time, while the transmit
side collects frames and applies suppression to them before they are
drained to the air.

## The Unacknowledged Pieces

The pieces between V(A) and V(S) are kept in a
`seq::Unacknowledged<Modulus, (Pid, Bytes)>`, the type that NET/ROM's
circuits and ROSE's calls also use
([sequence-windows](sequence-windows.md)).  It is a deque with the
oldest piece first, and V(A) and V(S) beside it.  The N(S) of a piece is
V(A) plus the piece's position in the deque.  A deque is enough because
an acknowledgment only ever removes pieces from the V(A) end, so there
are never holes between V(A) and V(S), and there is no slot arithmetic
to get wrong.

- `send` calls `Unacknowledged::send`: the piece is added at the back
  with number V(S), which then advances.  If the window is full the data
  is returned to the caller.
- `acknowledge_up_to` calls `Unacknowledged::acknowledge`: the pieces
  before N(R) are dropped and V(A) becomes N(R).
- `retransmit_one` finds the piece whose number is N(S), using `held()`.
- `retransmit_from` takes the pieces from N(R) on, also from `held()`
  (REJ).
- `turn` is what a link sends when a DAMA master polls it: the answers
  that are in the outbox, then every piece from V(A) in N(S) order, in
  place of any copies that were already queued.  When the peer has sent
  RNR the link calls `answers` instead, which sends the answers alone.
  Both also return how many of the unacknowledged pieces have been sent
  before.

`TransmitWindow` also remembers which pieces it has sent again for an
SREJ since the link last enquired.  A link in timer recovery sends an
enquiry, which is an RR command with P set.  The peer may answer it with
an SREJ that names pieces which another SREJ, heard since the enquiry,
has already had sent again.  Those pieces are on their way, so the link
asks `sent_since_enquiry` and leaves them out.  `enquire` queues an
enquiry and clears the list, and an acknowledgment removes the pieces it
covers.

For the figures that a link reports, the window counts the I-frames that
leave the outbox for a second or later time.  `take_sent_again` returns
the count and sets it back to zero.  The window also remembers that the
link has polled the peer, which `enquire` does.  Under a DAMA master a
turn stands for a poll when the peer is busy or a piece in it has been
sent before.  `take_polled` says whether there has been one since it was
last asked; the link thread uses it to count the polls for a circuit
that is leaving a link others still use.

## Suppression Rules

`push()` applies these rules to the outbox:

1. An I-frame supersedes any queued RR.  Each RR carried V(R) as it was
   when the RR was pushed, V(R) only advances while the outbox holds
   anything, and an I-frame is built with the current V(R), so no queued
   RR can acknowledge more than the I-frame does.  The two N(R)s are not
   compared, because while a DAMA master holds the link an RR can lag by
   more than half the modulus, and a comparison based on half the
   modulus would then take it to be ahead.
2. A REJ supersedes any queued RR.
3. A later RR supersedes an earlier RR.
4. An SREJ does not suppress an RR (selective retransmission coexists
   with acknowledgments).
5. An RNR is never suppressed.  The link sends one RNR per busy episode,
   through T2 or as the answer to a poll, rather than one for each frame
   it refuses.
6. An RR with F set answers a poll and is never suppressed.  A later RR,
   a REJ or an I-frame acknowledges just as much but does not answer the
   poll, and under a DAMA master the outbox is held across events, so
   there is time for one to be queued.  An RR command with P set, which
   is our own enquiry, is not suppressed either: without it the link
   would wait another T1 in recovery and use up one of its N2 tries.
7. A UA takes the place of one that is still queued, so a SABM that the
   peer repeats before the link has had a turn is answered once.  The UA
   has the F bit of the later SABM and keeps its place ahead of whatever
   was queued after it.

These rules apply when a frame is pushed.  The link also withdraws a
queued REJ or SREJ when it answers a poll with a frame that makes the
same request: `withdraw_rej` removes a REJ with the given N(R), and
`withdraw_srejs` the SREJs whose N(R) the caller selects.

## API

```rust
impl TransmitWindow {
    fn new(at_once: NonZeroU8, modulus: Modulus) -> Self;

    // Send side (mirrors ReceiveWindow insert/take)
    fn send(&mut self, local, remote, vr, pid, data: Bytes) -> Result<(), Bytes>;
    fn acknowledge_up_to(&mut self, nr: Seq);
    fn retransmit_from(&mut self, local, remote, vr, nr: Seq);
    fn retransmit_one(&mut self, local, remote, vr, ns: Seq);
    fn sent_since_enquiry(&self, ns: Seq) -> bool;  // for an SREJ
    fn take_sent_again(&mut self) -> u64;           // the count, which starts over
    fn take_polled(&mut self) -> bool;              // whether the peer has been polled since

    // Output queue (S/U frames + drained I-frames)
    fn push(&mut self, frame: Frame);  // sole public entry
    fn enquire(&mut self, enquiry: Frame);  // push it, and clear what SREJs had sent again
    fn withdraw_rej(&mut self, nr: Seq) -> bool;
    fn withdraw_srejs(&mut self, withdrawn: impl Fn(Seq) -> bool);
    fn take_frames(&mut self) -> Vec<Frame>;  // drained into Effects

    // A DAMA master's turn, and one while the peer is busy
    fn turn(&mut self, local, remote, vr) -> (Vec<Frame>, usize);
    fn answers(&mut self) -> (Vec<Frame>, usize);

    // Accessors
    fn vs(&self) -> Seq;       // high watermark
    fn va(&self) -> Seq;       // low watermark
    fn is_full(&self) -> bool;  // k outstanding, or the lifetime guard's bound
    fn outstanding(&self) -> u8;  // distance(high, low)
    fn hold_at_most(&mut self, at_once: NonZeroU8);  // k changes in place
    fn at_once(&self) -> NonZeroU8;

    // Frame lifetime guard: on a port whose medium may hold copies,
    // acknowledgments counted in two epochs of a lifetime
    fn guard_lifetime(&mut self, lifetime: Duration);
    fn start_lifetime(&mut self) -> Option<Duration>;       // a new frame: start the timer?
    fn turn_lifetime_epoch(&mut self) -> Option<Duration>;  // the timer: run on?
    fn answered(&mut self, kind: UnnumberedKind) -> Option<Duration>;  // a SABM(E) answered: start the timer?
    fn repeats(&self, kind: UnnumberedKind) -> bool;  // may be a copy of the SABM(E) answered
}
```

## Correctness Criteria

`ax25_tx_window.tla` models V(A), V(S) and the number of frames of each
type in the queue, and checks:

- `SendWindowBounded`: no more than k pieces are outstanding.
- `AcknowledgmentQueued`: an acknowledgment that is owed stays queued,
  as an RR, an I frame or a REJ, until the queue is sent.  An SREJ with
  F clear acknowledges nothing (4.3.2.4), so it removes no RR.
  `ax25_tx_window_srej.cfg`, a configuration in which it does, fails.
- `PollAnswered`: an RR with F set, once queued, is sent.
  `ax25_tx_window_answer_suppressed.cfg`, in which a later RR or REJ
  removes any RR, fails.

The model does not check that distinct sequence numbers name distinct
pieces, because `Unacknowledged` guarantees that by construction: it
numbers what it holds from V(A).

`ax25_frame_lifetime.tla` models a channel that duplicates and reorders
frames and holds copies of them for up to a lifetime, and a receiver
that keeps frames ahead of V(R).  With the guard, the sum of the frames
outstanding, the window and the frames acknowledged within a lifetime
stays below the modulus, and the model checks that delivery is then in
order (`DeliveredInOrder`).  See "Stale copies and the frame lifetime"
in the [architecture](ax25-netrom-architecture.md).

`ax25_outbox.tla` models the outbox as a sequence, so it can check
properties that depend on order and on which frames are queued.  Two
parts of the design need that.  A DAMA turn sends the answer to a poll
before the data, and then every unacknowledged frame in N(S) order in
place of any copy already queued.  The F bit exempts the answer from
suppression.  The model's invariants are:

- `AtMostOneRR`: there is at most one RR in the outbox that answers no
  poll.
- `NoStaleRR`: no RR in the outbox acknowledges less than a queued
  I-frame does.  It compares N(R)s rather than positions, because a DAMA
  turn reorders the outbox in place, after which position no longer
  gives the order in which frames were pushed.
- `TurnAnswersFirst`: in a turn, no answer follows an I-frame.
- `TurnInOrder`: a turn's I-frames are sent in N(S) order from V(A).
- `NothingToBusyPeer`: a turn sends no I-frame to a peer that has sent
  RNR.
- `AnswerSurvives`: a queued answer to a poll is sent, never suppressed.
- `HeldUntilPolled`: under a DAMA master nothing is sent outside a turn.

## Where the Windows Live

```rust
pub(crate) struct Windows {
    pub(crate) rx: ReceiveWindow<Modulus, (Pid, Bytes)>,
    pub(crate) tx: TransmitWindow,
}
```

`Connected` holds `windows: Box<Windows>`.  `TimerRecovery` and
`Negotiating` reach it through their `inner: Connected`.  Those three
are the states in which a link is up, and the only ones in which either
window can hold anything.  `Connected`'s own `vs()` and `va()` delegate
to the transmit window, and its `modulus()` comes from V(R) in the
receive window.  `handle` takes a state and an event and returns a state
and its effects.  It borrows no window from the caller, which keeps it
sans-IO.

The alternative is for the caller to own the windows and pass `&mut
Windows` to every method, so that `Connected` stays small and the
windows survive a change of state.  Neither is a reason to do it.  A
transition consumes the old state and produces the new one, so the
windows simply move from one to the other, and boxing them means that a
transition moves one word, at the cost of one allocation per link.  The
alternative has real costs.  The caller has to keep windows for states
that have none, and has to invent a throwaway pair even for a stateless
answer such as `answer_disconnected`.  It could also call
`Disconnected::handle` with a previous link's unacknowledged frames.
With the windows inside `Connected`, the types rule that out.

`Effects.transmit` is a `Vec<Frame>`: the frames to put on the air, in
order.  A link under no DAMA master sends whatever it has as soon as it
has it, so `Link::handle` drains the window after every event.  A link
under a master sends when it is polled, and taking the turn is a step of
its own, `Link::take_turn`, whose effects contain the whole turn.  An event
on such a link changes the window and leaves the frames in it.

The frames stay in the window until the turn, and are not handed over to
wait somewhere else, because what the link should say changes while it
waits.  A turn sends from V(A), and V(A) moves with each acknowledgment
the master sends.  Its answer carries V(R) as it is when the turn begins,
and a REJ that was waiting becomes the answer to the poll.  The
suppression rules also work only on frames that are still in the outbox.

The link thread gives a polled link its turn after it has handled the
frame that polled it and offered the window what the sessions have
written.  An acknowledgment in the poll therefore makes room for data that
goes in the same turn.

The session taking a frame can put something in the window too.  If that
makes room in a full receive window, an RR that withdraws the RNR is
queued.  `Link::take_rx_data` drains the window at once under no master,
and leaves the RR for the turn under one.

`on_disc` and `on_disconnect_request` put their UA or DISC directly into
the effects instead of going through the window.  Both leave `Connected`
for a state that has no windows, `Disconnected` or `AwaitingRelease`, so
the transmit window is dropped by the transition and anything queued in
it would be lost.
