---- MODULE ax25_tx_window ----
\* Unified TransmitWindow model — symmetric dual of ReceiveWindow.
\*
\* Models the transmit window as a ring buffer of pending I-frame data
\* plus an abstracted outbox.  The outbox is modeled as counts + latest
\* RR N(R), not a full sequence — this avoids the combinatorial
\* explosion from sequence manipulation operators.
\*
\* The code keeps the pending pieces as seq::Unacknowledged, a deque
\* from low with V(S) beside it (ukza-ctw.4.1): the ring's pending
\* and head below are the same set in the form the model was written
\* in, and pending[i] is TRUE exactly for i in [low, high).
\*
\* Actions:
\*   Send       — insert at high, advance V(S), I-frame to outbox
\*   PeerAcks   — advance V(A), clear acknowledged slots
\*   Retransmit — re-queue pending (REJ), clears queued RR
\*   RetransmitOne — re-queue one pending (SREJ)
\*   PushRR/REJ/SREJ/RNR — supervisory frames to outbox
\*   DrainOutbox — link thread takes output frames
\*
\* Not modeled here, and why (ukza-48x):
\*   resend_unacknowledged's skip -- Retransmit re-queues every
\*     unacknowledged frame, where the code skips one already in the
\*     outbox.  Telling those apart needs the outbox as a sequence,
\*     which is ax25_outbox.  Counts over-approximate it, which is
\*     safe for the invariants stated here.
\*   answer_first -- a reordering of the outbox, which counts cannot
\*     express at all.  Modeled in ax25_outbox.
\*   the frame lifetime guard -- is_full has a second bound under it
\*     (guard_lifetime, tx_window.rs).  It only ever makes the window
\*     smaller, so SendWindowBounded holds either way; the guard is
\*     modeled on its own in ax25_frame_lifetime.
\*
\* To check: tlc -deadlock -config ax25_tx_window.cfg ax25_tx_window

EXTENDS Integers, FiniteSets

CONSTANTS
    Modulus,        \* 8 or 128
    WindowSize,     \* k: max outstanding frames
    MaxFrames       \* Bound on total events

ASSUME Modulus \in {8, 128}
ASSUME WindowSize \in 1..(Modulus - 1)

\* ================================================================
\* Modular arithmetic
\* ================================================================

ModAdd(a, b) == (a + b) % Modulus
ModNext(a) == ModAdd(a, 1)
ModSub(a, b) == (a - b + Modulus) % Modulus

NrInWindow(nr, lo, hi) ==
    LET d_nr == ModSub(nr, lo)
        d_hi == ModSub(hi, lo)
    IN  d_nr <= d_hi

\* ================================================================
\* Variables
\* ================================================================

VARIABLES
    \* Ring buffer.
    pending,        \* [0..WindowSize-1 -> BOOLEAN]
    head,           \* Physical index of low in ring
    low,            \* V(A): oldest unacknowledged
    high,           \* V(S): next to assign
    \* Abstracted outbox: counts + latest RR.
    outbox_i,       \* Count of I-frames in outbox
    outbox_rr,      \* 0 or 1 RR in outbox (AtMostOneRR by construction)
    outbox_other,   \* Count of non-I, non-RR frames (REJ, RNR, SREJ, U)
    \* Counters.
    transmitted,
    total_events

vars == <<pending, head, low, high,
          outbox_i, outbox_rr, outbox_other,
          transmitted, total_events>>

\* ================================================================
\* Helpers
\* ================================================================

SlotIndex(ns) ==
    (head + ModSub(ns, low)) % WindowSize

Outstanding == ModSub(high, low)
WindowFull == Outstanding = WindowSize
SlotCount == Cardinality({i \in 0..(WindowSize - 1) : pending[i]})

OutboxLen == outbox_i + outbox_rr + outbox_other

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ pending = [i \in 0..(WindowSize - 1) |-> FALSE]
    /\ head = 0
    /\ low = 0
    /\ high = 0
    /\ outbox_i = 0
    /\ outbox_rr = 0
    /\ outbox_other = 0
    /\ transmitted = 0
    /\ total_events = 0

\* ================================================================
\* Actions
\* ================================================================

\* Send data: insert at high, advance V(S), push I-frame.
\* I-frame suppresses queued RR (simplified: always clears outbox_rr).
Send ==
    /\ total_events < MaxFrames
    /\ ~WindowFull
    /\ pending' = [pending EXCEPT ![SlotIndex(high)] = TRUE]
    /\ high' = ModNext(high)
    /\ outbox_i' = outbox_i + 1
    /\ outbox_rr' = 0   \* I-frame suppresses queued RR
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<head, low, outbox_other, transmitted>>

\* Peer acknowledges: advance V(A), clear slots.
PeerAcks ==
    /\ total_events < MaxFrames
    /\ Outstanding > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, low, high)
        /\ nr # low
        /\ LET count == ModSub(nr, low) IN
           /\ pending' = [i \in 0..(WindowSize - 1) |->
                IF \E k \in 0..(count - 1) :
                    i = (head + k) % WindowSize
                THEN FALSE
                ELSE pending[i]]
           /\ head' = (head + count) % WindowSize
           /\ low' = nr
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<high, outbox_i, outbox_rr, outbox_other, transmitted>>

\* REJ retransmit: re-queue pending, clears RR.
Retransmit ==
    /\ total_events < MaxFrames
    /\ Outstanding > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, low, high)
        /\ nr # high
        /\ LET count == ModSub(high, nr) IN
           /\ outbox_i' = outbox_i + count
    /\ outbox_rr' = 0   \* Retransmitted I-frames suppress RR
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, outbox_other, transmitted>>

\* SREJ retransmit: re-queue one.
RetransmitOne ==
    /\ total_events < MaxFrames
    /\ Outstanding > 0
    /\ \E ns \in 0..(Modulus - 1) :
        /\ NrInWindow(ns, low, high)
        /\ ns # high
        /\ pending[SlotIndex(ns)]
    \* SREJ retransmit produces an I-frame that suppresses RR.
    /\ outbox_i' = outbox_i + 1
    /\ outbox_rr' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, outbox_other, transmitted>>

\* Push RR: replaces any existing RR.
PushRR ==
    /\ total_events < MaxFrames
    /\ outbox_rr' = 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, outbox_i, outbox_other, transmitted>>

\* Push REJ: clears RR.
PushREJ ==
    /\ total_events < MaxFrames
    /\ outbox_rr' = 0
    /\ outbox_other' = outbox_other + 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, outbox_i, transmitted>>

\* Push SREJ: does not suppress RR.
PushSREJ ==
    /\ total_events < MaxFrames
    /\ outbox_other' = outbox_other + 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, outbox_i, outbox_rr, transmitted>>

\* Push RNR: does not suppress RR.
PushRNR ==
    /\ total_events < MaxFrames
    /\ outbox_other' = outbox_other + 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, outbox_i, outbox_rr, transmitted>>

\* Drain outbox.
DrainOutbox ==
    /\ OutboxLen > 0
    /\ transmitted' = transmitted + OutboxLen
    /\ outbox_i' = 0
    /\ outbox_rr' = 0
    /\ outbox_other' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high>>

\* ================================================================
\* Next
\* ================================================================

Next ==
    \/ Send
    \/ PeerAcks
    \/ Retransmit
    \/ RetransmitOne
    \/ PushRR
    \/ PushREJ
    \/ PushSREJ
    \/ PushRNR
    \/ DrainOutbox

\* ================================================================
\* Safety invariants
\* ================================================================

TypeOK ==
    /\ low \in 0..(Modulus - 1)
    /\ high \in 0..(Modulus - 1)
    /\ head \in 0..(WindowSize - 1)
    /\ Outstanding \in 0..WindowSize
    /\ outbox_i >= 0
    /\ outbox_rr \in {0, 1}
    /\ outbox_other >= 0

\* Send window bounded.
SendWindowBounded ==
    Outstanding <= WindowSize

\* Ring buffer slot count matches outstanding.
PendingMatchesOutstanding ==
    SlotCount = Outstanding

\* At most one RR (by construction: outbox_rr \in {0, 1}).
AtMostOneRR ==
    outbox_rr <= 1

\* No slot aliasing.
NoSlotAliasing ==
    \A ns1, ns2 \in 0..(Modulus - 1) :
        /\ NrInWindow(ns1, low, high) /\ ns1 # high
        /\ NrInWindow(ns2, low, high) /\ ns2 # high
        /\ ns1 # ns2
        /\ pending[SlotIndex(ns1)]
        /\ pending[SlotIndex(ns2)]
        => SlotIndex(ns1) # SlotIndex(ns2)

SafetyInvariant ==
    /\ TypeOK
    /\ SendWindowBounded
    /\ PendingMatchesOutstanding
    /\ AtMostOneRR
    /\ NoSlotAliasing

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
