---- MODULE ax25_combined ----
\* Combined model: digipeat routing + connected-mode link.
\*
\* A frame arrives with a digipeater path.  The switch consumes
\* consecutive hops that belong to us, then either retransmits or
\* delivers to the connected-mode link.  Delivered I-frames enter
\* the receive window and drive the full send/receive state machine.
\*
\* This model composes digipeat.tla's routing decision with
\* ax25_connected.tla's link state machine to verify cross-layer
\* properties: a routed frame correctly enters the link, and the
\* link invariants hold across the combined state space.
\*
\* WindowSize is a variable — XID negotiation can change it.
\* link_state tracks Connected/TimerRecovery/Disconnected.
\* I-frames carry piggybacked N(R).
\* Includes adversarial peer actions.
\*
\* To check: tlc -deadlock -config ax25_combined.cfg ax25_combined

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Modulus,        \* Sequence number modulus (8)
    MaxWindowSize,  \* Upper bound for window size
    MaxRetries,     \* N2: max retransmission attempts
    MaxFrames,      \* Bound on total events
    PathLen,        \* Digipeater path length
    NumIds          \* Total station IDs across all ports

ASSUME Modulus \in {8, 128}
ASSUME MaxWindowSize \in 1..(Modulus - 1)
ASSUME MaxRetries >= 1
ASSUME NumIds >= 1

Ids == 1..NumIds

\* Link and flow states.
LinkStates == {"Connected", "TimerRecovery", "Disconnected"}
FlowStates == {"Ready", "RxBusy", "TxBusy", "BothBusy"}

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

ModInRange(x, lo, hi) ==
    LET d_x  == ModSub(x, lo)
        d_hi == ModSub(hi, lo)
    IN  d_hi > 0 /\ d_x < d_hi

\* Flow control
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
    \* Connected-mode link state
    vs, va, pending_count,
    vr, recv_buf, recv_head, recv_high,
    window_size,
    flow_state, reject_exception,
    link_state, retry_count,
    \* Peer environment
    peer_vs,
    \* Routing configuration (frozen at init)
    our_ids,
    \* Routing in-progress state
    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
    \* Counters
    delivered_count, retransmit_count, total_events

vars == <<vs, va, pending_count,
          vr, recv_buf, recv_head, recv_high,
          window_size,
          flow_state, reject_exception,
          link_state, retry_count,
          peer_vs, our_ids,
          rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
          delivered_count, retransmit_count, total_events>>

\* ================================================================
\* Helpers
\* ================================================================

SlotIndex(ns) ==
    (recv_head + ModSub(ns, vr)) % window_size

RecvWindowExtent == ModSub(recv_high, vr)
RecvWindowFull == RecvWindowExtent = window_size
RecvWindowEmpty == recv_high = vr

AckUpTo(nr) ==
    LET count == ModSub(nr, va)
        drain == IF count < pending_count THEN count
                 ELSE pending_count
    IN
    /\ pending_count' = pending_count - drain
    /\ va' = nr

\* Routing helpers.
FirstUnrepeated(p) ==
    LET unrep == {i \in 1..Len(p) : ~p[i].h}
    IN IF unrep = {} THEN 0
       ELSE CHOOSE i \in unrep : \A j \in unrep : i <= j

RtPathComplete(p) == \A i \in 1..Len(p) : p[i].h

NextHopIsOurs(p, ids) ==
    LET i == FirstUnrepeated(p)
    IN i > 0 /\ p[i].id \in ids

CannotConsumeMore(p, ids) ==
    LET i == FirstUnrepeated(p)
    IN i = 0 \/ (i > 0 /\ p[i].id \notin ids)

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ vs = 0  /\ va = 0  /\ pending_count = 0
    /\ vr = 0
    /\ window_size \in 1..MaxWindowSize
    /\ recv_buf = [i \in 0..(window_size - 1) |-> FALSE]
    /\ recv_head = 0  /\ recv_high = 0
    /\ flow_state = "Ready"
    /\ reject_exception = FALSE
    /\ link_state = "Connected"
    /\ retry_count = 0
    /\ peer_vs = 0
    /\ our_ids \in {s \in SUBSET Ids : s # {}}
    /\ rt_active = FALSE
    /\ rt_path = <<>>
    /\ rt_dst = 1
    /\ rt_ns = 0
    /\ rt_digipeated = FALSE
    /\ delivered_count = 0
    /\ retransmit_count = 0
    /\ total_events = 0

\* ================================================================
\* Connected-mode actions
\* ================================================================

SendData ==
    /\ ~rt_active
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ ~IsTxBusy(flow_state)
    /\ ModSub(vs, va) < window_size
    /\ pending_count' = pending_count + 1
    /\ vs' = ModNext(vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<va, vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    link_state, retry_count,
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

PeerAcks ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ pending_count > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, va, vs)
        /\ nr # va
        /\ AckUpTo(nr)
        /\ flow_state' = ClearTxBusy(flow_state)
        /\ total_events' = total_events + 1
        /\ UNCHANGED <<vs, vr, recv_buf, recv_head, recv_high,
                        window_size, reject_exception,
                        link_state, retry_count,
                        peer_vs, our_ids,
                        rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                        delivered_count, retransmit_count>>

PeerSendsRnr ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ flow_state' = SetTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, reject_exception,
                    link_state, retry_count,
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

SessionConsumes ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ recv_buf[recv_head] = TRUE
    /\ recv_buf' = [recv_buf EXCEPT ![recv_head] = FALSE]
    /\ recv_head' = (recv_head + 1) % window_size
    /\ vr' = ModNext(vr)
    /\ delivered_count' = delivered_count + 1
    /\ flow_state' =
        IF IsRxBusy(flow_state) /\
           ModSub(recv_high, ModNext(vr)) < window_size
        THEN ClearRxBusy(flow_state)
        ELSE flow_state
    /\ reject_exception' =
        IF recv_buf[(recv_head + 1) % window_size] = TRUE
        THEN FALSE
        ELSE reject_exception
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count, recv_high,
                    window_size, link_state, retry_count,
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    retransmit_count>>

\* ================================================================
\* Adversarial peer actions
\* ================================================================

PeerSendsFrameWhileFull ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ RecvWindowFull
    /\ flow_state' = SetRxBusy(flow_state)
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, reject_exception,
                    link_state, retry_count,
                    our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

PeerSendsFrameAboveWindow ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ ~RecvWindowFull
    /\ LET ns == peer_vs
           distance == ModSub(ns, vr)
       IN
       /\ distance >= window_size
       /\ distance < Modulus \div 2
    /\ reject_exception' =
        IF ~reject_exception THEN TRUE ELSE reject_exception
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state,
                    link_state, retry_count,
                    our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

PeerLosesFrame ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ ModSub(ModNext(peer_vs), vr) < Modulus \div 2
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    link_state, retry_count,
                    our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

\* ================================================================
\* Timer recovery
\* ================================================================

T3Expired ==
    /\ ~rt_active
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ link_state' = "TimerRecovery"
    /\ retry_count' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

T1Expired ==
    /\ ~rt_active
    /\ link_state = "TimerRecovery"
    /\ total_events < MaxFrames
    /\ IF retry_count >= MaxRetries
       THEN /\ link_state' = "Disconnected"
            /\ UNCHANGED retry_count
       ELSE /\ retry_count' = retry_count + 1
            /\ UNCHANGED link_state
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

FinalResponse ==
    /\ ~rt_active
    /\ link_state = "TimerRecovery"
    /\ total_events < MaxFrames
    /\ \E nr \in 0..(Modulus - 1) :
        /\ IF NrInWindow(nr, va, vs) /\ nr # va
           THEN AckUpTo(nr)
           ELSE UNCHANGED <<va, pending_count>>
        /\ \E is_rnr \in BOOLEAN :
            flow_state' = IF is_rnr THEN SetTxBusy(flow_state)
                          ELSE ClearTxBusy(flow_state)
    /\ link_state' = "Connected"
    /\ retry_count' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, vr, recv_buf, recv_head, recv_high,
                    window_size, reject_exception,
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

\* ================================================================
\* XID parameter negotiation
\* ================================================================

XidNegotiate ==
    /\ ~rt_active
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ vs = 0  /\ vr = 0  /\ va = 0
    /\ RecvWindowEmpty
    /\ pending_count = 0
    /\ \E new_ws \in 1..MaxWindowSize :
        /\ new_ws # window_size
        /\ window_size' = new_ws
        /\ recv_buf' = [i \in 0..(new_ws - 1) |-> FALSE]
        /\ recv_head' = 0
        /\ recv_high' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count,
                    flow_state, reject_exception,
                    link_state, retry_count,
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

\* ================================================================
\* Digipeat routing actions
\* ================================================================

FrameArrives ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ rt_active' = TRUE
    /\ rt_path' \in [1..PathLen -> [id: Ids, h: BOOLEAN]]
    /\ rt_dst' \in Ids
    /\ rt_ns' = peer_vs
    /\ peer_vs' = ModNext(peer_vs)
    /\ rt_digipeated' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    link_state, retry_count,
                    our_ids,
                    delivered_count, retransmit_count>>

ConsumeHop ==
    /\ rt_active
    /\ NextHopIsOurs(rt_path, our_ids)
    /\ LET i == FirstUnrepeated(rt_path)
       IN rt_path' = [rt_path EXCEPT ![i].h = TRUE]
    /\ rt_digipeated' = TRUE
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    link_state, retry_count,
                    peer_vs, our_ids,
                    rt_active, rt_dst, rt_ns,
                    delivered_count, retransmit_count, total_events>>

FinalizeRouting ==
    /\ rt_active
    /\ CannotConsumeMore(rt_path, our_ids)
    /\ rt_active' = FALSE
    /\ LET for_us == rt_dst \in our_ids /\ RtPathComplete(rt_path)
           do_retransmit == rt_digipeated /\ ~for_us
       IN
       /\ IF for_us /\ ~IsRxBusy(flow_state) /\ RecvWindowFull
          THEN
             /\ flow_state' = SetRxBusy(flow_state)
             /\ UNCHANGED <<recv_buf, recv_high, reject_exception>>
          ELSE IF for_us /\ ~IsRxBusy(flow_state)
                  /\ ~RecvWindowFull
                  /\ ModSub(rt_ns, vr) < window_size
                  /\ recv_buf[SlotIndex(rt_ns)] = FALSE
          THEN
             /\ recv_buf' = [recv_buf EXCEPT ![SlotIndex(rt_ns)] = TRUE]
             /\ recv_high' =
                  IF ModSub(ModNext(rt_ns), vr) > ModSub(recv_high, vr)
                  THEN ModNext(rt_ns)
                  ELSE recv_high
             /\ flow_state' = flow_state
             /\ reject_exception' =
                  IF ModSub(rt_ns, vr) > 0 /\ ~reject_exception
                  THEN TRUE
                  ELSE reject_exception
          ELSE
             /\ UNCHANGED <<recv_buf, recv_high, flow_state,
                             reject_exception>>
       /\ retransmit_count' =
            IF do_retransmit THEN retransmit_count + 1
            ELSE retransmit_count
       /\ UNCHANGED <<vs, va, pending_count,
                       vr, recv_head, window_size,
                       link_state, retry_count,
                       peer_vs, our_ids,
                       rt_path, rt_dst, rt_ns, rt_digipeated,
                       delivered_count, total_events>>

\* ================================================================
\* Next
\* ================================================================

Next ==
    \/ SendData
    \/ PeerAcks
    \/ PeerSendsRnr
    \/ SessionConsumes
    \/ PeerSendsFrameWhileFull
    \/ PeerSendsFrameAboveWindow
    \/ PeerLosesFrame
    \/ T3Expired
    \/ T1Expired
    \/ FinalResponse
    \/ XidNegotiate
    \/ FrameArrives
    \/ ConsumeHop
    \/ FinalizeRouting

\* ================================================================
\* Safety invariants
\* ================================================================

PendingCountMatchesWindow ==
    link_state # "Disconnected" =>
        ModSub(vs, va) = pending_count

SendWindowBounded ==
    link_state # "Disconnected" =>
        ModSub(vs, va) <= window_size

RecvWindowBounded ==
    link_state # "Disconnected" =>
        RecvWindowExtent <= window_size

EmptyImpliesClear ==
    link_state # "Disconnected" =>
        (RecvWindowEmpty =>
            \A i \in 0..(window_size - 1) : recv_buf[i] = FALSE)

RxBusyOnlyWhenFull ==
    link_state # "Disconnected" =>
        (IsRxBusy(flow_state) => RecvWindowFull)

NoAliasing ==
    link_state # "Disconnected" =>
        \A ns1, ns2 \in 0..(Modulus - 1) :
            /\ ModInRange(ns1, vr, recv_high)
            /\ ModInRange(ns2, vr, recv_high)
            /\ ns1 # ns2
            /\ recv_buf[SlotIndex(ns1)]
            /\ recv_buf[SlotIndex(ns2)]
            => SlotIndex(ns1) # SlotIndex(ns2)

RetransmitImpliesDigipeat ==
    retransmit_count > 0 =>
        \E i \in 1..Len(rt_path) : rt_path[i].h

RetryBounded ==
    link_state = "TimerRecovery" => retry_count <= MaxRetries

SafetyInvariant ==
    /\ PendingCountMatchesWindow
    /\ SendWindowBounded
    /\ RecvWindowBounded
    /\ EmptyImpliesClear
    /\ RxBusyOnlyWhenFull
    /\ NoAliasing
    /\ RetryBounded

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
