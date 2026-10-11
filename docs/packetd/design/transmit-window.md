# Unified Transmit Window

## Problem

The transmit side has two separate structures where the receive side
has one:

| Receive | Transmit (current) |
|---------|--------------------|
| `ReceiveWindow` — ring buffer, holds data, tracks low/high | `pending_iframes` — VecDeque, holds data for retransmit |
| (same) — resequencing, gap detection, take_rx_data | `TransmitWindow` — Vec, output queue with S-frame suppression |

This asymmetry means:
- Connected has three buffer fields instead of two
- Send window logic (vs, va, pending count, retransmission) is spread
  across Connected methods instead of encapsulated
- `apply_negotiated_params` must remember to reset both structures
- VecDeque doesn't give O(1) random access for SREJ retransmission

## Decision

Unify `pending_iframes` and `TransmitWindow` into a single
`TransmitWindow` that mirrors `ReceiveWindow`:

| ReceiveWindow | TransmitWindow |
|---------------|----------------|
| `pending: Box<[Option<Bytes>]>` ring buffer | `unacked: Unacknowledged<Modulus, (Pid, Bytes)>` |
| `low: Seq` (V(R) — next expected) | `unacked.va()` (V(A) — oldest unacked) |
| `high: Seq` (highest received + 1) | `unacked.vs()` (V(S) — next to assign) |
| `capacity: u8` (window size) | `unacked.at_once()` (window size) |
| `insert(ns, data)` — store at slot | `send(ctx, data)` — store at high, advance, queue I-frame |
| `take_rx_data()` — drain from low | `take_frames()` — drain output queue |
| — | `acknowledge_up_to(nr)` — clear low..nr |
| — | `retransmit_from(ctx, nr)` — re-queue pending[nr..high] (REJ) |
| — | `retransmit_one(ctx, nr)` — re-queue pending[nr] (SREJ) |
| — | `push(frame)` — S/U frames with suppression |
| — | `outbox: Vec<Frame>` — output queue (no receive analogue) |

The `outbox` sub-field has no receive analogue because the receive
side delivers data to the session one frame at a time (take_rx_data),
while the transmit side batches frames with suppression before
draining to the wire.

## The Unacknowledged Pieces

The pieces between V(A) and V(S) are a `seq::Unacknowledged<Modulus,
(Pid, Bytes)>`, the store NET/ROM's circuit and ROSE's call already
keep theirs in (ukza-ctw.4.1).  It holds the pieces oldest first in a
deque and the two numbers beside them; a piece's N(S) is V(A) plus
its place, so there is no ring, no head and no slot arithmetic to
keep right.  The ring this replaced could only ever have been full
from `low` to `high` with no holes, since acknowledgment advances
`low` alone, which is exactly the deque.

- `send` — `Unacknowledged::send`: the piece goes on the back with
  V(S), which advances; a full window hands the data back
- `acknowledge_up_to` — `Unacknowledged::acknowledge`: the pieces
  before N(R) go, V(A) is N(R)
- `retransmit_one` — the piece whose number is N(S), by `held()`
- `retransmit_from` — the pieces from N(R) on, by `held()` (REJ)
- `turn` — a DAMA master's turn: the outbox's answers, then every
  piece from V(A) in N(S) order in place of any copy queued

## Fields That Move from Connected to TransmitWindow

| Field | Currently | After |
|-------|-----------|-------|
| `vs` | `Connected.vs` | `TransmitWindow.unacked.vs()` |
| `va` | `Connected.va` | `TransmitWindow.unacked.va()` |
| `pending_iframes` | `Connected.pending_iframes` | `TransmitWindow.unacked`, an `Unacknowledged` |
| `tx_window` | `Connected.tx_window` | Subsumed — `TransmitWindow` IS this |

Connected retains: `vr`, `flow`, `ack_pending`, `reject_exception`,
`retry_count`, `xid_pending`, `reject_mode`, `rx` (the receive window).

Connected accessor methods:
- `vs()` → `self.tx_window.high()`
- `va()` → `self.tx_window.low()`
- `modulus()` → derive from `self.vr.modulus()` (vr stays on Connected)

## Suppression Rules (unchanged)

Applied by the `outbox` portion of TransmitWindow when `push()` is
called:

1. I-frame supersedes any queued RR.  Each RR was V(R) when it was
   pushed, V(R) only advances while the outbox holds anything, and an
   I-frame is built at the current V(R), so no queued RR acknowledges
   more.  The two N(R)s are not compared: under a DAMA hold an RR can
   lag by more than half the modulus, which the half-modulus rule
   reads as ahead (ukza-831.96)
2. REJ supersedes any queued RR
3. Later RR supersedes earlier RR
4. SREJ does not suppress RR (selective retransmit coexists with acks)
5. RNR is never suppressed.  The link sends one per busy episode,
   through T2 or as the answer to a poll, not one per frame refused
   (ukza-831.96.82)
6. An RR with F set answers a poll and is never suppressed: a later
   RR, a REJ or an I-frame acknowledges as much but answers nothing,
   and under a DAMA master the outbox is held across events
   (ukza-831.96.40).  Nor is an RR command with P set, our own
   enquiry: suppressed, it would leave the link waiting another T1 in
   recovery and cost one of its N2 tries (ukza-831.96.80)

## API

```rust
impl TransmitWindow {
    fn new(capacity: u8, modulus: Modulus) -> Self;

    // Send side (mirrors ReceiveWindow insert/take)
    fn send(&mut self, ctx: &LinkContext, data: Bytes) -> Result<(), Bytes>;
    fn acknowledge_up_to(&mut self, nr: Seq);
    fn retransmit_from(&mut self, ctx: &LinkContext, nr: Seq);
    fn retransmit_one(&mut self, ctx: &LinkContext, ns: Seq);

    // Output queue (S/U frames + drained I-frames)
    fn push(&mut self, frame: Frame);  // sole public entry, internal dispatch
    fn take_frames(&mut self) -> Vec<Frame>;  // Link::handle drains into Effects

    // A DAMA master's turn (ukza-aqi.23)
    fn turn(&mut self, local, remote, vr) -> (Vec<Frame>, usize);

    // Accessors
    fn vs(&self) -> Seq;       // high watermark
    fn va(&self) -> Seq;       // low watermark
    fn is_full(&self) -> bool;  // k outstanding, or the lifetime guard's bound
    fn outstanding(&self) -> u8;  // distance(high, low)
    fn untouched(&self) -> bool;  // nothing sent, nothing queued
    fn capacity(&self) -> usize;
    fn pending_ns(&self, index: usize) -> Seq;
    fn pending_data(&self, index: usize) -> Option<&Bytes>;

    // Frame lifetime guard (ukza-ekp): on a port whose medium may hold
    // copies, acknowledgments counted in two epochs of a lifetime
    fn guard_lifetime(&mut self, lifetime: Duration);
    fn start_lifetime(&mut self) -> Option<Duration>;       // a new frame: start the timer?
    fn turn_lifetime_epoch(&mut self) -> Option<Duration>;  // the timer: run on?
    fn answered(&mut self, kind: UnnumberedKind) -> Option<Duration>;  // a SABM(E) answered: start the timer?
}
```

## Correctness Criteria

`ax25_tx_window.tla` checks, over V(A), V(S) and the queue as counts:
- `SendWindowBounded`: `outstanding() <= capacity`
- `AcknowledgmentQueued`: an acknowledgment owed stays queued, as an
  RR, an I frame or a REJ, until the queue is sent; an SREJ with F
  clear acknowledges nothing (4.3.2.4) and removes no RR, and the
  configuration in which it does (`ax25_tx_window_srej.cfg`) fails.
- `PollAnswered`: an RR with F set, once queued, goes out.  The rule
  before ukza-831.96.40, a later RR or REJ removing any RR, fails it
  (`ax25_tx_window_answer_suppressed.cfg`).

That distinct sequence numbers name distinct held pieces is the
deque's by construction: `Unacknowledged` numbers what it holds from
V(A).  The model's ring, and the two invariants it had about the ring
(`PendingMatchesOutstanding`, `NoSlotAliasing`), checked a structure
the code no longer has and are gone (ukza-831.96.52).

And over a channel that duplicates, reorders and holds copies up to a
lifetime, `ax25_frame_lifetime.tla` checks `DeliveredInOrder` with the
guard: the frames outstanding, the window and those acknowledged
within a lifetime stay below the modulus, over a receiver that keeps
frames ahead of V(R)
([architecture](ax25-netrom-architecture.md), "Stale copies and the
frame lifetime").

Plus the outbox invariants, in `ax25_outbox.tla`, which models the
outbox as a sequence and so states what order and membership make
possible: a DAMA turn, which sends a poll's answer before the data
and every unacknowledged frame in N(S) order in place of any copy
already queued, and the F bit that exempts that answer from
suppression.
- `AtMostOneRR`: at most one RR that answers no poll in the outbox
- `NoStaleRR`: no RR in the outbox acknowledges less than a queued
  I-frame does.  It replaced `NoSupersededRR`, which said the same
  thing by position — and position stopped meaning push order when
  a DAMA turn reordered the outbox in place (ukza-48x).
- `TurnAnswersFirst`: no answer follows an I-frame in a turn
- `TurnInOrder`: a turn's I-frames go in N(S) order from V(A)
  (ukza-831.96.45)
- `NothingToBusyPeer`: a turn sends no I-frame to a peer that said
  RNR (ukza-831.96.46)
- `AnswerSurvives`: a queued poll answer is sent, never suppressed
  (ukza-831.96.40)
- `HeldUntilPolled`: under a DAMA master nothing is sent outside a
  turn (ukza-831.96.47)

## Implementation Status: COMPLETE

All steps implemented and verified:

1. TLA+ models updated (ax25_tx_window, ax25_connected, ax25_combined)
2. Property tests derived from models (17 unit + 2 proptest suites)
3. TransmitWindow implemented as `Unacknowledged` + outbox (a ring buffer until ukza-ctw.4.1)
4. Connected migrated: vs, va, pending_iframes removed
5. Windows gathered into one `Windows`, which `Connected` holds
   boxed (see below; they were briefly caller-owned instead)
6. Connected is now pure protocol flags (~6 fields) and that box
7. All 653 tests pass, 0 clippy

### Where the Windows Live

```rust
pub struct Windows {
    pub(crate) rx: ReceiveWindow,
    pub(crate) tx: TransmitWindow,
}
```

`Connected` holds `windows: Box<Windows>`, and `TimerRecovery` through
its `inner: Connected`.  Those are the only two states either window
can be non-empty in, which is what `is_up()` tests.  `handle` is
`(state, event) -> (state, effects)`: nothing is borrowed from the
caller, which is the sans-IO shape.

They were briefly extracted into a caller-owned struct, threaded into
every method as `w: &mut Windows`, for four stated reasons: that they
survive typestate transitions, that `Windows::reset` is then
compiler-checked, that `Connected` stays small enough for
consume-and-produce, and that no mutation is hidden.  None of them
held.  Typestate consumes and produces, so a window moves from the old
state into the new one, and the transitions into `Connected` already
handed it back by value.  Boxing settles the size argument outright:
the state moves one word, and one allocation per link buys it.

What the extraction cost was paid at the seams.  The link thread kept
its own `Windows` beside the state, so every place that reached them
already matched on the variant and passed the buffers redundantly
alongside; `answer_disconnected` fabricated a throwaway `Windows` to
satisfy a signature for a stateless answer; and `Disconnected::handle`
could be called with a previous link's unacknowledged frames, which
the types now forbid.

One consequence outlived the extraction and has now gone with it.
`Transmit::Ready` existed because the caller had to be told to drain
something it owned; once `Connected` held the windows, it was the
state telling the caller to drain the state.  `Effects.transmit` is
`Vec<Frame>`: the frames to put on the air, in order, and
`Link::handle` is where the window is drained into it.  A DAMA slave
still holds across events — the outbox is the holding area and it is
inside the state — so it returns an empty `transmit` while holding
and the whole batch when a poll grants a turn.  `Link::holding` is
what tells that apart from having nothing to send, which is the
distinction `Transmit::Held` was added for (ukza-6tc.3, ukza-6tc).
The session taking a frame is the one drain outside `Link::handle`:
the RR that withdraws an RNR goes into the window, and
`Link::take_rx_data` drains it by the same rule, holding it under a
master for the turn (ukza-831.93).

A frame composed in hand rather than through the window is the
reverse case.  While the windows were caller-owned, the comments on
`on_disc` and `on_disconnect_request` justifying it — that the state
and its tx_window are dropped by the transition — were false.  Now
that `Connected` holds the box, and `Disconnected` and
`AwaitingRelease` have nowhere to take it, they are true again
(ukza-5d1).
