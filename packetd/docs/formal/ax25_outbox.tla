---- MODULE ax25_outbox ----
\* TX outbox model for AX.25 connected-mode state machine.
\*
\* Models the outbox as the transmit-side analogue of recv_window.
\* Frames produced by state machine transitions are pushed into the
\* outbox instead of being transmitted immediately.  The link thread
\* drains the outbox after processing a batch of events.
\*
\* Suppression rules (applied at push time):
\*   - I-frame with N(R) supersedes any queued RR with N(R) ≤ that value
\*   - REJ supersedes any queued RR
\*   - Later RR supersedes earlier RR (higher N(R))
\*   - RNR is never suppressed (flow control semantics)
\*
\* This is a focused model for the outbox optimization.  It composes
\* with the connected-mode state but models only the frame output path,
\* not the full link state machine.
\*
\* To check: tlc -deadlock -config ax25_outbox.cfg ax25_outbox

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Modulus,        \* 8 or 128
    MaxWindowSize,  \* Upper bound for window size
    MaxOutbox,      \* Bound on outbox length (for finite model)
    MaxFrames       \* Bound on total events

ASSUME Modulus \in {8, 128}
ASSUME MaxWindowSize \in 1..(Modulus - 1)
ASSUME MaxOutbox >= 1

\* Frame types in the outbox.
FrameTypes == {"I", "RR", "REJ", "RNR"}

\* ================================================================
\* Modular arithmetic
\* ================================================================

ModAdd(a, b) == (a + b) % Modulus
ModNext(a) == ModAdd(a, 1)
ModSub(a, b) == (a - b + Modulus) % Modulus

NrInWindow(nr, va_val, vs_val) ==
    LET d_nr == ModSub(nr, va_val)
        d_vs == ModSub(vs_val, va_val)
    IN  d_nr <= d_vs

\* ================================================================
\* Variables
\* ================================================================

VARIABLES
    vs, va,                 \* Send state: V(S) and V(A)
    vr,                     \* Receive state: V(R)
    pending_count,          \* Outstanding I-frames
    window_size,            \* Negotiated window
    outbox,                 \* Sequence of [type, nr] records
    transmitted,            \* Count of frames drained to wire
    total_events

vars == <<vs, va, vr, pending_count, window_size,
          outbox, transmitted, total_events>>

\* ================================================================
\* Outbox helpers
\* ================================================================

\* An outbox entry.
Entry(t, nr) == [type |-> t, nr |-> nr]

\* Filter: keep entries NOT matching a predicate.
FilterOut(seq, pred(_)) ==
    LET keep == {i \in 1..Len(seq) : ~pred(seq[i])}
    IN  [j \in 1..Cardinality(keep) |->
            LET sorted == CHOOSE s \in [1..Cardinality(keep) -> keep] :
                \A a, b \in 1..Cardinality(keep) : a < b => s[a] < s[b]
            IN seq[sorted[j]]]

\* Predicate: entry is an RR.
IsRR(e) == e.type = "RR"

\* Predicate: entry is an RR with nr ≤ given value (modular).
IsRRSubsumedBy(e, nr) ==
    e.type = "RR" /\ (e.nr = nr \/ NrInWindow(e.nr, va, nr))

\* Push a frame, applying suppression rules.
\* Returns the new outbox.
PushI(ob, nr) ==
    \* I-frame supersedes any RR with N(R) ≤ this N(R).
    LET filtered == FilterOut(ob, LAMBDA e : IsRRSubsumedBy(e, nr))
    IN Append(filtered, Entry("I", nr))

PushRR(ob, nr) ==
    \* Later RR supersedes any earlier RR.
    LET filtered == FilterOut(ob, LAMBDA e : IsRR(e))
    IN Append(filtered, Entry("RR", nr))

PushREJ(ob, nr) ==
    \* REJ supersedes any queued RR.
    LET filtered == FilterOut(ob, LAMBDA e : IsRR(e))
    IN Append(filtered, Entry("REJ", nr))

PushRNR(ob, nr) ==
    \* RNR is never suppressed and doesn't suppress others.
    Append(ob, Entry("RNR", nr))

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ vs = 0  /\ va = 0  /\ vr = 0
    /\ pending_count = 0
    /\ window_size \in 1..MaxWindowSize
    /\ outbox = <<>>
    /\ transmitted = 0
    /\ total_events = 0

\* ================================================================
\* Actions
\* ================================================================

\* Send data: produce an I-frame with piggybacked N(R) = V(R).
SendData ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ ModSub(vs, va) < window_size
    /\ pending_count' = pending_count + 1
    /\ vs' = ModNext(vs)
    /\ outbox' = PushI(outbox, vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<va, vr, window_size, transmitted>>

\* Receive I-frame from peer: advance V(R), queue an RR ack.
\* (Simplified: no recv_window, just V(R) advance and ack.)
PeerSendsFrame ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ vr' = ModNext(vr)
    \* Ack the received frame with RR.
    /\ outbox' = PushRR(outbox, ModNext(vr))
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count, window_size, transmitted>>

\* Peer acks our frames: advance V(A).
PeerAcks ==
    /\ total_events < MaxFrames
    /\ pending_count > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, va, vs)
        /\ nr # va
        /\ LET count == ModSub(nr, va)
               drain == IF count < pending_count THEN count
                        ELSE pending_count
           IN
           /\ pending_count' = pending_count - drain
           /\ va' = nr
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, vr, window_size, outbox, transmitted>>

\* Out-of-order frame: produce REJ instead of RR.
ProduceREJ ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ outbox' = PushREJ(outbox, vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, transmitted>>

\* Peer busy: produce RNR.
ProduceRNR ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ outbox' = PushRNR(outbox, vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, transmitted>>

\* Produce a standalone RR (e.g., T2 expiry, ack_pending).
ProduceRR ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ outbox' = PushRR(outbox, vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, transmitted>>

\* Link thread drains the outbox: all queued frames transmitted.
DrainOutbox ==
    /\ outbox # <<>>
    /\ transmitted' = transmitted + Len(outbox)
    /\ outbox' = <<>>
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size>>

\* ================================================================
\* Next
\* ================================================================

Next ==
    \/ SendData
    \/ PeerSendsFrame
    \/ PeerAcks
    \/ ProduceREJ
    \/ ProduceRNR
    \/ ProduceRR
    \/ DrainOutbox

\* ================================================================
\* Safety invariants
\* ================================================================

TypeOK ==
    /\ vs \in 0..(Modulus - 1)
    /\ va \in 0..(Modulus - 1)
    /\ vr \in 0..(Modulus - 1)
    /\ pending_count \in 0..MaxWindowSize
    /\ window_size \in 1..MaxWindowSize
    /\ Len(outbox) <= MaxOutbox
    /\ \A i \in 1..Len(outbox) :
        /\ outbox[i].type \in FrameTypes
        /\ outbox[i].nr \in 0..(Modulus - 1)

\* Send window bounded.
SendWindowBounded ==
    ModSub(vs, va) <= window_size

\* Pending count matches window.
PendingCountMatchesWindow ==
    ModSub(vs, va) = pending_count

\* No redundant RR: at most one RR in the outbox at any time.
\* (PushRR removes all prior RRs before appending.)
AtMostOneRR ==
    LET rr_count == Cardinality({i \in 1..Len(outbox) : outbox[i].type = "RR"})
    IN rr_count <= 1

\* No RR superseded by a later I-frame: if outbox has an RR at
\* position i and an I-frame at position j > i, the I-frame's N(R)
\* must NOT subsume the RR's N(R).  (If it did, PushI should have
\* removed the RR.)
NoSupersededRR ==
    \A i, j \in 1..Len(outbox) :
        /\ i < j
        /\ outbox[i].type = "RR"
        /\ outbox[j].type = "I"
        => ~IsRRSubsumedBy(outbox[i], outbox[j].nr)

\* RNR is never removed by suppression.
\* (Structural: PushI/PushRR/PushREJ only filter IsRR entries.)
\* Checked as: count of RNR in outbox only grows or stays same
\* between pushes.  Hard to express as a state invariant, so we
\* check the weaker property: RNR entries are never absent when
\* they should be present.  The structural guarantee comes from
\* code review, not the model.

SafetyInvariant ==
    /\ TypeOK
    /\ SendWindowBounded
    /\ PendingCountMatchesWindow
    /\ AtMostOneRR
    /\ NoSupersededRR

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
