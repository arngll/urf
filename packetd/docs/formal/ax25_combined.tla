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
\* Includes adversarial peer actions (frame loss, full window,
\* above-window frames) to match ax25_connected coverage.
\*
\* To check: tlc -deadlock -config ax25_combined.cfg ax25_combined

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Modulus,        \* Sequence number modulus (8)
    MaxWindowSize,  \* Upper bound for window size
    MaxFrames,      \* Bound on total events
    PathLen,        \* Digipeater path length
    NumIds          \* Total station IDs across all ports

ASSUME Modulus \in {8, 128}
ASSUME MaxWindowSize \in 1..(Modulus - 1)
ASSUME NumIds >= 1

Ids == 1..NumIds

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
    \* Connected-mode link state
    vs, va, pending_count,
    vr, recv_buf, recv_head, recv_high,
    window_size,
    flow_state, reject_exception,
    \* Peer environment
    peer_vs,
    \* Routing configuration (frozen at init)
    our_ids,        \* Set of IDs we own (dst must be in here for delivery)
    \* Routing in-progress state for current frame
    rt_active,      \* TRUE when a frame is being routed
    rt_path,        \* Current frame's digipeater path
    rt_dst,         \* Current frame's destination ID
    rt_ns,          \* Current frame's I-frame sequence number
    rt_digipeated,  \* At least one hop consumed
    \* Counters
    delivered_count, retransmit_count, total_events

vars == <<vs, va, pending_count,
          vr, recv_buf, recv_head, recv_high,
          window_size,
          flow_state, reject_exception,
          peer_vs, our_ids,
          rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
          delivered_count, retransmit_count, total_events>>

\* ================================================================
\* Receive window helpers
\* ================================================================

SlotIndex(ns) ==
    (recv_head + ModSub(ns, vr)) % window_size

RecvWindowExtent == ModSub(recv_high, vr)
RecvWindowFull == RecvWindowExtent = window_size
RecvWindowEmpty == recv_high = vr

\* ================================================================
\* Routing helpers
\* ================================================================

\* Index of first unrepeated hop in routing path, or 0 if none.
FirstUnrepeated(p) ==
    LET unrep == {i \in 1..Len(p) : ~p[i].h}
    IN IF unrep = {} THEN 0
       ELSE CHOOSE i \in unrep : \A j \in unrep : i <= j

\* All hops repeated.
RtPathComplete(p) == \A i \in 1..Len(p) : p[i].h

\* Next hop is ours.
NextHopIsOurs(p, ids) ==
    LET i == FirstUnrepeated(p)
    IN i > 0 /\ p[i].id \in ids

\* Cannot consume more: no unrepeated hops, or next isn't ours.
CannotConsumeMore(p, ids) ==
    LET i == FirstUnrepeated(p)
    IN i = 0 \/ (i > 0 /\ p[i].id \notin ids)

\* ================================================================
\* Init
\* ================================================================

Init ==
    \* Connected-mode: fresh link
    /\ vs = 0  /\ va = 0  /\ pending_count = 0
    /\ vr = 0
    /\ window_size \in 1..MaxWindowSize
    /\ recv_buf = [i \in 0..(window_size - 1) |-> FALSE]
    /\ recv_head = 0  /\ recv_high = 0
    /\ flow_state = "Ready"
    /\ reject_exception = FALSE
    /\ peer_vs = 0
    \* Routing config: non-deterministic ownership
    /\ our_ids \in {s \in SUBSET Ids : s # {}}
    \* No frame being routed initially
    /\ rt_active = FALSE
    /\ rt_path = <<>>
    /\ rt_dst = 1
    /\ rt_ns = 0
    /\ rt_digipeated = FALSE
    \* Counters
    /\ delivered_count = 0
    /\ retransmit_count = 0
    /\ total_events = 0

\* ================================================================
\* Connected-mode actions (no routing interaction)
\* ================================================================

\* Local send: on_data_request.
SendData ==
    /\ ~rt_active
    /\ total_events < MaxFrames
    /\ ~IsTxBusy(flow_state)
    /\ ModSub(vs, va) < window_size
    /\ pending_count' = pending_count + 1
    /\ vs' = ModNext(vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<va, vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

\* Peer acknowledges: RR(nr).
PeerAcks ==
    /\ ~rt_active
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
                        window_size, reject_exception,
                        peer_vs, our_ids,
                        rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                        delivered_count, retransmit_count>>

\* Peer sends RNR.
PeerSendsRnr ==
    /\ ~rt_active
    /\ total_events < MaxFrames
    /\ flow_state' = SetTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, reject_exception,
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

\* Session consumes from receive window.
SessionConsumes ==
    /\ ~rt_active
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
                    window_size,
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    retransmit_count>>

\* ================================================================
\* Adversarial peer actions
\* ================================================================

\* Peer sends I-frame when window is full: rejected, enter RxBusy.
PeerSendsFrameWhileFull ==
    /\ ~rt_active
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ RecvWindowFull
    /\ flow_state' = SetRxBusy(flow_state)
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, reject_exception,
                    our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

\* Peer sends I-frame above window: REJ, not RxBusy.
PeerSendsFrameAboveWindow ==
    /\ ~rt_active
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
                    our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

\* Packet loss: peer skips one sequence number.
PeerLosesFrame ==
    /\ ~rt_active
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ ModSub(ModNext(peer_vs), vr) < Modulus \div 2
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

\* ================================================================
\* XID parameter negotiation
\* ================================================================

\* XID changes window size at connection start.
XidNegotiate ==
    /\ ~rt_active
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
                    peer_vs, our_ids,
                    rt_active, rt_path, rt_dst, rt_ns, rt_digipeated,
                    delivered_count, retransmit_count>>

\* ================================================================
\* Digipeat routing actions (multi-step for one frame)
\* ================================================================

\* A frame arrives from the peer.  Begin routing.
\* Non-deterministic path: any combination of IDs and H-bits.
FrameArrives ==
    /\ ~rt_active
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
                    our_ids,
                    delivered_count, retransmit_count>>

\* Consume one hop: next unrepeated hop is ours, set H-bit.
ConsumeHop ==
    /\ rt_active
    /\ NextHopIsOurs(rt_path, our_ids)
    /\ LET i == FirstUnrepeated(rt_path)
       IN rt_path' = [rt_path EXCEPT ![i].h = TRUE]
    /\ rt_digipeated' = TRUE
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_vs, our_ids,
                    rt_active, rt_dst, rt_ns,
                    delivered_count, retransmit_count, total_events>>

\* Finalize routing: cannot consume more hops.
\* If dst is ours and path complete: deliver to link (insert into recv window).
\* If digipeated and not delivering: retransmit (counter only).
\* Otherwise: frame ignored (not for us, not digipeatable).
FinalizeRouting ==
    /\ rt_active
    /\ CannotConsumeMore(rt_path, our_ids)
    /\ rt_active' = FALSE
    /\ LET for_us == rt_dst \in our_ids /\ RtPathComplete(rt_path)
           do_retransmit == rt_digipeated /\ ~for_us
       IN
       \* Deliver: insert into receive window if for us.
       \* Three cases:
       \*   1. Window full → enter RxBusy (reactive, per AX.25 §6.4.8)
       \*   2. Frame in-window and slot empty → insert
       \*   3. Otherwise → no-op (duplicate, out-of-window, or RxBusy)
       /\ IF for_us /\ ~IsRxBusy(flow_state) /\ RecvWindowFull
          THEN
             \* Window full — cannot accept.  Enter RxBusy.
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
    \/ XidNegotiate
    \/ FrameArrives
    \/ ConsumeHop
    \/ FinalizeRouting

\* ================================================================
\* Safety invariants
\* ================================================================

\* --- Connected-mode invariants ---

PendingCountMatchesWindow ==
    ModSub(vs, va) = pending_count

SendWindowBounded ==
    ModSub(vs, va) <= window_size

RecvWindowBounded ==
    RecvWindowExtent <= window_size

EmptyImpliesClear ==
    RecvWindowEmpty =>
        \A i \in 0..(window_size - 1) : recv_buf[i] = FALSE

RxBusyOnlyWhenFull ==
    IsRxBusy(flow_state) => RecvWindowFull

NoAliasing ==
    \A ns1, ns2 \in 0..(Modulus - 1) :
        /\ ModInRange(ns1, vr, recv_high)
        /\ ModInRange(ns2, vr, recv_high)
        /\ ns1 # ns2
        /\ recv_buf[SlotIndex(ns1)]
        /\ recv_buf[SlotIndex(ns2)]
        => SlotIndex(ns1) # SlotIndex(ns2)

\* --- Routing invariants ---

\* Retransmit only after digipeating at least one hop.
RetransmitImpliesDigipeat ==
    retransmit_count > 0 =>
        \E i \in 1..Len(rt_path) : rt_path[i].h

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
