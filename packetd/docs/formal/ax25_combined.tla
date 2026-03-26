---- MODULE ax25_combined ----
\* Combined model: digipeat routing feeds into connected-mode link.
\*
\* A frame arrives at the switch, goes through digipeat routing
\* (consume hops, decide retransmit/deliver), and if delivered,
\* enters the connected-mode state machine as a received I-frame.
\*
\* This model composes the routing decision with the link state
\* machine to verify cross-layer properties.
\*
\* To check: tlc -deadlock -config ax25_combined.cfg ax25_combined

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Modulus,        \* Sequence number modulus (8)
    WindowSize,     \* k: max outstanding frames
    MaxFrames,      \* Bound on total events
    NumPorts,       \* Number of ports
    PathLen,        \* Max digipeater path length
    NumIds          \* Total station IDs

ASSUME Modulus \in {8, 128}
ASSUME WindowSize \in 1..(Modulus - 1)
ASSUME NumPorts >= 1
ASSUME NumIds >= 1

Ports == 1..NumPorts
Ids == 1..NumIds

\* ================================================================
\* Modular arithmetic (from ax25_connected)
\* ================================================================

ModAdd(a, b) == (a + b) % Modulus
ModNext(a) == ModAdd(a, 1)
ModSub(a, b) == (a - b + Modulus) % Modulus
NrInWindow(nr, va_val, vs_val) ==
    LET d_nr == ModSub(nr, va_val)
        d_vs == ModSub(vs_val, va_val)
    IN  d_nr <= d_vs

\* Flow control (from ax25_connected)
FlowStates == {"Ready", "RxBusy", "TxBusy", "BothBusy"}
IsRxBusy(f) == f \in {"RxBusy", "BothBusy"}
IsTxBusy(f) == f \in {"TxBusy", "BothBusy"}
SetRxBusy(f) == CASE f = "Ready"  -> "RxBusy"
                  [] f = "TxBusy" -> "BothBusy"
                  [] OTHER        -> f
ClearRxBusy(f) == CASE f = "RxBusy"   -> "Ready"
                    [] f = "BothBusy" -> "TxBusy"
                    [] OTHER          -> f
SetTxBusy(f) == CASE f = "Ready"  -> "TxBusy"
                  [] f = "RxBusy" -> "BothBusy"
                  [] OTHER        -> f
ClearTxBusy(f) == CASE f = "TxBusy"   -> "Ready"
                    [] f = "BothBusy" -> "RxBusy"
                    [] OTHER          -> f

\* ================================================================
\* Variables
\* ================================================================

VARIABLES
    \* Connected-mode link state (from ax25_connected)
    vs, va, pending_count,
    vr, recv_buf, recv_head, recv_high,
    flow_state, reject_exception,
    \* Peer environment
    peer_vs,
    \* Routing state
    our_ids,        \* Set of IDs we own
    \* Counters
    delivered_count, total_events

vars == <<vs, va, pending_count,
          vr, recv_buf, recv_head, recv_high,
          flow_state, reject_exception,
          peer_vs, our_ids,
          delivered_count, total_events>>

\* ================================================================
\* Receive window helpers (from ax25_connected)
\* ================================================================

SlotIndex(ns) ==
    (recv_head + ModSub(ns, vr)) % WindowSize

RecvWindowExtent == ModSub(recv_high, vr)
RecvWindowFull == RecvWindowExtent = WindowSize

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ vs = 0  /\ va = 0  /\ pending_count = 0
    /\ vr = 0
    /\ recv_buf = [i \in 0..(WindowSize - 1) |-> FALSE]
    /\ recv_head = 0  /\ recv_high = 0
    /\ flow_state = "Ready"
    /\ reject_exception = FALSE
    /\ peer_vs = 0
    /\ our_ids \in {s \in SUBSET Ids : s # {}}
    /\ delivered_count = 0  /\ total_events = 0

\* ================================================================
\* Connected-mode actions (from ax25_connected)
\* ================================================================

SendData ==
    /\ total_events < MaxFrames
    /\ ~IsTxBusy(flow_state)
    /\ ModSub(vs, va) < WindowSize
    /\ pending_count' = pending_count + 1
    /\ vs' = ModNext(vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<va, vr, recv_buf, recv_head, recv_high,
                    flow_state, reject_exception,
                    peer_vs, our_ids, delivered_count>>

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
        /\ flow_state' = ClearTxBusy(flow_state)
        /\ total_events' = total_events + 1
        /\ UNCHANGED <<vs, vr, recv_buf, recv_head, recv_high,
                        reject_exception, peer_vs, our_ids,
                        delivered_count>>

PeerSendsRnr ==
    /\ total_events < MaxFrames
    /\ flow_state' = SetTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    reject_exception, peer_vs, our_ids,
                    delivered_count>>

SessionConsumes ==
    /\ recv_buf[recv_head] = TRUE
    /\ recv_buf' = [recv_buf EXCEPT ![recv_head] = FALSE]
    /\ recv_head' = (recv_head + 1) % WindowSize
    /\ vr' = ModNext(vr)
    /\ delivered_count' = delivered_count + 1
    /\ flow_state' =
        IF IsRxBusy(flow_state) /\
           ModSub(recv_high, ModNext(vr)) < WindowSize
        THEN ClearRxBusy(flow_state)
        ELSE flow_state
    /\ reject_exception' =
        IF recv_buf[(recv_head + 1) % WindowSize] = TRUE
        THEN FALSE
        ELSE reject_exception
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count, recv_high,
                    peer_vs, our_ids>>

\* ================================================================
\* Digipeat + delivery action
\* ================================================================

\* Frame arrives via digipeat path and is delivered to the link.
\* This collapses the digipeat routing decision into a single action:
\* a frame from the peer is delivered iff it passes routing.
\* The routing properties (loop freedom, mutual exclusion) are
\* verified in the standalone digipeat.tla model.
\*
\* Here we model the effect: a peer I-frame enters the receive window.
PeerSendsFrame ==
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ LET ns == peer_vs
           distance == ModSub(ns, vr)
       IN
       /\ distance < WindowSize
       /\ recv_buf[SlotIndex(ns)] = FALSE
       /\ recv_buf' = [recv_buf EXCEPT ![SlotIndex(ns)] = TRUE]
       /\ recv_high' =
            IF ModSub(ModNext(ns), vr) > ModSub(recv_high, vr)
            THEN ModNext(ns)
            ELSE recv_high
       /\ peer_vs' = ModNext(peer_vs)
       /\ flow_state' =
            IF ModSub(
                (IF ModSub(ModNext(ns), vr) > ModSub(recv_high, vr)
                 THEN ModNext(ns) ELSE recv_high),
                vr) = WindowSize
            THEN SetRxBusy(flow_state)
            ELSE flow_state
       /\ reject_exception' =
            IF distance > 0 /\ ~reject_exception
            THEN TRUE
            ELSE reject_exception
       /\ total_events' = total_events + 1
       /\ UNCHANGED <<vs, va, pending_count,
                       vr, recv_head, our_ids, delivered_count>>

\* ================================================================
\* Next
\* ================================================================

Next ==
    \/ SendData
    \/ PeerAcks
    \/ PeerSendsRnr
    \/ PeerSendsFrame
    \/ SessionConsumes

\* ================================================================
\* Safety invariants
\* ================================================================

PendingCountMatchesWindow ==
    ModSub(vs, va) = pending_count

SendWindowBounded ==
    ModSub(vs, va) <= WindowSize

RecvWindowBounded ==
    RecvWindowExtent <= WindowSize

EmptyImpliesClear ==
    recv_high = vr =>
        \A i \in 0..(WindowSize - 1) : recv_buf[i] = FALSE

RxBusyOnlyWhenFull ==
    IsRxBusy(flow_state) => RecvWindowFull

NoAliasing ==
    LET ModInRange(x, lo, hi) ==
        LET d_x  == ModSub(x, lo)
            d_hi == ModSub(hi, lo)
        IN  d_hi > 0 /\ d_x < d_hi
    IN
    \A ns1, ns2 \in 0..(Modulus - 1) :
        /\ ModInRange(ns1, vr, recv_high)
        /\ ModInRange(ns2, vr, recv_high)
        /\ ns1 # ns2
        /\ recv_buf[SlotIndex(ns1)]
        /\ recv_buf[SlotIndex(ns2)]
        => SlotIndex(ns1) # SlotIndex(ns2)

SafetyInvariant ==
    /\ PendingCountMatchesWindow
    /\ SendWindowBounded
    /\ RecvWindowBounded
    /\ EmptyImpliesClear
    /\ RxBusyOnlyWhenFull
    /\ NoAliasing

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
