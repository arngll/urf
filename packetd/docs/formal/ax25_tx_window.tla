---- MODULE ax25_tx_window ----
\* Unified TransmitWindow model — symmetric dual of ReceiveWindow.
\*
\* Models the transmit window as a ring buffer of pending I-frame data
\* (awaiting acknowledgment) plus an output queue (outbox) with S-frame
\* suppression.  V(S) and V(A) are the high and low watermarks.
\*
\* Actions:
\*   Send       — insert at high, advance V(S), push I-frame to outbox
\*   PeerAcks   — advance V(A), clear acknowledged slots
\*   Retransmit — re-queue pending[nr..high] to outbox (REJ)
\*   RetransmitOne — re-queue pending[nr] to outbox (SREJ)
\*   PushRR/REJ/RNR — supervisory frames into outbox with suppression
\*   DrainOutbox — link thread takes output frames
\*
\* Invariants mirror ReceiveWindow:
\*   SendWindowBounded, PendingCountMatchesSlots, NoSlotAliasing
\*   + outbox suppression: AtMostOneRR, NoSupersededRR
\*
\* To check: tlc -deadlock -config ax25_tx_window.cfg ax25_tx_window

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Modulus,        \* 8 or 128
    WindowSize,     \* k: max outstanding frames (fixed for this model)
    MaxOutbox,      \* Bound on outbox length
    MaxFrames       \* Bound on total events

ASSUME Modulus \in {8, 128}
ASSUME WindowSize \in 1..(Modulus - 1)
ASSUME MaxOutbox >= 1

\* Outbox frame types.
FrameTypes == {"I", "RR", "REJ", "RNR", "SREJ"}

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
    \* Ring buffer: pending[i] = TRUE means slot i holds data.
    pending,        \* [0..WindowSize-1 -> BOOLEAN]
    head,           \* Physical index of low (V(A)) in the ring
    low,            \* V(A): oldest unacknowledged sequence number
    high,           \* V(S): next sequence number to assign
    \* Output queue with suppression.
    outbox,         \* Sequence of [type, nr] entries
    \* Counters.
    transmitted,    \* Frames drained to wire
    total_events

vars == <<pending, head, low, high, outbox, transmitted, total_events>>

\* ================================================================
\* Helpers
\* ================================================================

\* Ring buffer slot for a given sequence number.
SlotIndex(ns) ==
    (head + ModSub(ns, low)) % WindowSize

\* Number of outstanding (unacknowledged) frames.
Outstanding == ModSub(high, low)

\* Window is full.
WindowFull == Outstanding = WindowSize

\* Count of occupied slots in ring buffer.
SlotCount == Cardinality({i \in 0..(WindowSize - 1) : pending[i]})

\* Outbox entry.
Entry(t, nr) == [type |-> t, nr |-> nr]

\* Predicate: entry is an RR.
IsRR(e) == e.type = "RR"

\* Predicate: RR is subsumed by nr (same or behind).
IsRRSubsumedBy(e, nr) ==
    e.type = "RR" /\
    LET d == ModSub(e.nr, nr) IN
    d = 0 \/ d >= Modulus \div 2

\* ================================================================
\* Outbox push helpers (suppression rules)
\* ================================================================

\* Filter: keep entries NOT matching predicate.
FilterOut(seq, pred(_)) ==
    LET keep == {i \in 1..Len(seq) : ~pred(seq[i])}
    IN  [j \in 1..Cardinality(keep) |->
            LET sorted == CHOOSE s \in [1..Cardinality(keep) -> keep] :
                \A a, b \in 1..Cardinality(keep) : a < b => s[a] < s[b]
            IN seq[sorted[j]]]

PushI(ob, nr) ==
    LET filtered == FilterOut(ob, LAMBDA e : IsRRSubsumedBy(e, nr))
    IN Append(filtered, Entry("I", nr))

PushRR(ob, nr) ==
    LET filtered == FilterOut(ob, LAMBDA e : IsRR(e))
    IN Append(filtered, Entry("RR", nr))

PushREJ(ob, nr) ==
    LET filtered == FilterOut(ob, LAMBDA e : IsRR(e))
    IN Append(filtered, Entry("REJ", nr))

PushRNR(ob, nr) == Append(ob, Entry("RNR", nr))

PushSREJ(ob, nr) == Append(ob, Entry("SREJ", nr))

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ pending = [i \in 0..(WindowSize - 1) |-> FALSE]
    /\ head = 0
    /\ low = 0
    /\ high = 0
    /\ outbox = <<>>
    /\ transmitted = 0
    /\ total_events = 0

\* ================================================================
\* Actions
\* ================================================================

\* Send data: insert at high, advance V(S), push I-frame to outbox.
\* The I-frame carries a non-deterministic piggybacked N(R).
Send ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ ~WindowFull
    /\ pending' = [pending EXCEPT ![SlotIndex(high)] = TRUE]
    /\ high' = ModNext(high)
    /\ \E piggyback_nr \in 0..(Modulus - 1) :
        outbox' = PushI(outbox, piggyback_nr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<head, low, transmitted>>

\* Peer acknowledges: advance V(A), clear slots.
PeerAcks ==
    /\ total_events < MaxFrames
    /\ Outstanding > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, low, high)
        /\ nr # low
        /\ LET count == ModSub(nr, low)
           IN
           /\ pending' = [i \in 0..(WindowSize - 1) |->
                IF \E k \in 0..(count - 1) :
                    i = (head + k) % WindowSize
                THEN FALSE
                ELSE pending[i]]
           /\ head' = (head + count) % WindowSize
           /\ low' = nr
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<high, outbox, transmitted>>

\* REJ retransmit: re-queue pending frames from nr to high.
\* First clears any RR (since I-frames subsume them), then appends
\* all retransmit I-frames.  Equivalent to folding PushI over each.
Retransmit ==
    /\ total_events < MaxFrames
    /\ Outstanding > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, low, high)
        /\ nr # high
        /\ LET count == ModSub(high, nr)
               \* Remove subsumed RRs (any I-frame's N(R) would do it).
               cleaned == FilterOut(outbox, LAMBDA e : IsRR(e))
               new_entries == [k \in 1..count |-> Entry("I", 0)]
           IN
           /\ outbox' = cleaned \o new_entries
           /\ Len(outbox') <= MaxOutbox
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, transmitted>>

\* SREJ retransmit: re-queue one specific pending frame.
RetransmitOne ==
    /\ total_events < MaxFrames
    /\ Outstanding > 0
    /\ Len(outbox) < MaxOutbox
    /\ \E ns \in 0..(Modulus - 1) :
        /\ NrInWindow(ns, low, high)
        /\ ns # high
        /\ pending[SlotIndex(ns)]
        /\ outbox' = PushI(outbox, 0)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, transmitted>>

\* Push standalone RR.
ProduceRR ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ \E nr \in 0..(Modulus - 1) :
        outbox' = PushRR(outbox, nr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, transmitted>>

\* Push REJ.
ProduceREJ ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ \E nr \in 0..(Modulus - 1) :
        outbox' = PushREJ(outbox, nr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, transmitted>>

\* Push SREJ (does not suppress RR).
ProduceSREJ ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ \E nr \in 0..(Modulus - 1) :
        outbox' = PushSREJ(outbox, nr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, transmitted>>

\* Push RNR.
ProduceRNR ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ \E nr \in 0..(Modulus - 1) :
        outbox' = PushRNR(outbox, nr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<pending, head, low, high, transmitted>>

\* Link thread drains the outbox.
DrainOutbox ==
    /\ outbox # <<>>
    /\ transmitted' = transmitted + Len(outbox)
    /\ outbox' = <<>>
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
    \/ ProduceRR
    \/ ProduceREJ
    \/ ProduceSREJ
    \/ ProduceRNR
    \/ DrainOutbox

\* ================================================================
\* Safety invariants
\* ================================================================

TypeOK ==
    /\ low \in 0..(Modulus - 1)
    /\ high \in 0..(Modulus - 1)
    /\ head \in 0..(WindowSize - 1)
    /\ Outstanding \in 0..WindowSize
    /\ Len(outbox) <= MaxOutbox
    /\ \A i \in 1..Len(outbox) :
        /\ outbox[i].type \in FrameTypes
        /\ outbox[i].nr \in 0..(Modulus - 1)

\* Send window bounded: V(S) - V(A) <= WindowSize.
SendWindowBounded ==
    Outstanding <= WindowSize

\* Slot count matches outstanding: ring buffer occupancy = outstanding.
PendingMatchesOutstanding ==
    SlotCount = Outstanding

\* No slot aliasing: distinct sequence numbers map to distinct slots.
\* (Guaranteed by WindowSize < Modulus and the modular indexing.)
NoSlotAliasing ==
    \A ns1, ns2 \in 0..(Modulus - 1) :
        /\ NrInWindow(ns1, low, high) /\ ns1 # high
        /\ NrInWindow(ns2, low, high) /\ ns2 # high
        /\ ns1 # ns2
        /\ pending[SlotIndex(ns1)]
        /\ pending[SlotIndex(ns2)]
        => SlotIndex(ns1) # SlotIndex(ns2)

\* At most one RR in outbox.
AtMostOneRR ==
    Cardinality({i \in 1..Len(outbox) : outbox[i].type = "RR"}) <= 1

\* No RR superseded by a later I-frame.
NoSupersededRR ==
    \A i, j \in 1..Len(outbox) :
        /\ i < j
        /\ outbox[i].type = "RR"
        /\ outbox[j].type = "I"
        => ~IsRRSubsumedBy(outbox[i], outbox[j].nr)

SafetyInvariant ==
    /\ TypeOK
    /\ SendWindowBounded
    /\ PendingMatchesOutstanding
    /\ NoSlotAliasing
    /\ AtMostOneRR
    /\ NoSupersededRR

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
