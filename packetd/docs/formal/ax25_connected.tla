---- MODULE ax25_connected ----
\* AX.25 connected-mode state machine with send/receive sides.
\*
\* Models the Connected state for a single link with both the send
\* side (pending count, V(S), V(A), acknowledge_up_to) and the
\* receive side (ReceiveWindow, V(R), flow control).
\*
\* The pending queue is modeled as a count, not a sequence of N(S)
\* values.  N(S) for entry i is va + i (mod Modulus).  This matches
\* the Rust code where PendingIframe has no ns field — contiguity
\* is structural.
\*
\* Flow control uses a four-state enum matching the Rust FlowState:
\* Ready, RxBusy, TxBusy, BothBusy.
\*
\* WindowSize is a variable, not a constant — XID negotiation can
\* change it at connection start.  MaxWindowSize bounds the state
\* space for model checking.
\*
\* To check: tlc -deadlock -config ax25_connected.cfg ax25_connected

EXTENDS Integers, FiniteSets

CONSTANTS
    Modulus,        \* Sequence number modulus (8 or 128)
    MaxWindowSize,  \* Upper bound for model checking (1..Modulus-1)
    MaxFrames       \* Bound on total events (for finite model)

ASSUME MaxWindowSize \in 1..(Modulus - 1)
ASSUME Modulus \in {8, 128}

\* Flow control states (matches Rust FlowState enum).
FlowStates == {"Ready", "RxBusy", "TxBusy", "BothBusy"}

\* Predicates on flow state.
IsRxBusy(f) == f \in {"RxBusy", "BothBusy"}
IsTxBusy(f) == f \in {"TxBusy", "BothBusy"}

\* Transitions.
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
\* Modular arithmetic helpers
\* ================================================================

ModAdd(a, b) == (a + b) % Modulus
ModNext(a) == ModAdd(a, 1)
ModSub(a, b) == (a - b + Modulus) % Modulus

ModInRange(x, lo, hi) ==
    LET d_x  == ModSub(x, lo)
        d_hi == ModSub(hi, lo)
    IN  d_hi > 0 /\ d_x < d_hi

NrInWindow(nr, va_val, vs_val) ==
    LET d_nr == ModSub(nr, va_val)
        d_vs == ModSub(vs_val, va_val)
    IN  d_nr <= d_vs

\* ================================================================
\* Variables
\* ================================================================

VARIABLES
    vs, va, pending_count,  \* Send side
    vr, recv_buf, recv_head, recv_high, \* Receive window
    window_size,            \* Negotiated window size (variable)
    flow_state,             \* FlowState enum
    reject_exception,
    peer_vs, peer_va,       \* Peer environment
    delivered, total_events

vars == <<vs, va, pending_count,
          vr, recv_buf, recv_head, recv_high,
          window_size,
          flow_state, reject_exception,
          peer_vs, peer_va,
          delivered, total_events>>

\* ================================================================
\* Helpers
\* ================================================================

SlotIndex(ns) ==
    (recv_head + ModSub(ns, vr)) % window_size

RecvWindowExtent == ModSub(recv_high, vr)
RecvWindowFull == RecvWindowExtent = window_size
RecvWindowEmpty == recv_high = vr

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
    /\ peer_vs = 0  /\ peer_va = 0
    /\ delivered = 0  /\ total_events = 0

\* ================================================================
\* Send side actions
\* ================================================================

\* on_data_request: rejected when TxBusy.
SendData ==
    /\ total_events < MaxFrames
    /\ ~IsTxBusy(flow_state)
    /\ ModSub(vs, va) < window_size
    /\ pending_count' = pending_count + 1
    /\ vs' = ModNext(vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<va, vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_vs, peer_va, delivered>>

\* Peer sends RR(nr): exit_tx_busy + acknowledge_up_to.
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
                        window_size, reject_exception,
                        peer_vs, peer_va, delivered>>

\* Peer sends RNR: enter_tx_busy.
PeerSendsRnr ==
    /\ total_events < MaxFrames
    /\ flow_state' = SetTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, reject_exception,
                    peer_vs, peer_va, delivered>>

\* ================================================================
\* Receive side actions
\* ================================================================

\* Peer sends I-frame: insert into window.
\* RxBusy is NOT set here — it is set reactively when the next frame
\* arrives and the window is already full (see PeerSendsFrameWhileFull).
PeerSendsFrame ==
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ ~RecvWindowFull
    /\ LET ns == peer_vs
           distance == ModSub(ns, vr)
       IN
       /\ distance < window_size
       /\ recv_buf[SlotIndex(ns)] = FALSE
       /\ recv_buf' = [recv_buf EXCEPT ![SlotIndex(ns)] = TRUE]
       /\ recv_high' =
            IF ModSub(ModNext(ns), vr) > ModSub(recv_high, vr)
            THEN ModNext(ns)
            ELSE recv_high
       /\ peer_vs' = ModNext(peer_vs)
       /\ reject_exception' =
            IF distance > 0 /\ ~reject_exception
            THEN TRUE
            ELSE reject_exception
       /\ total_events' = total_events + 1
       /\ UNCHANGED <<vs, va, pending_count,
                       vr, recv_head, window_size,
                       peer_va, delivered, flow_state>>

\* Peer sends I-frame when window is full: frame rejected, enter RxBusy.
\* RNR(vr) tells the peer "I received up to vr-1 but cannot accept more."
PeerSendsFrameWhileFull ==
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ RecvWindowFull
    /\ flow_state' = SetRxBusy(flow_state)
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, reject_exception,
                    peer_va, delivered>>

\* Peer sends I-frame above the window (distance >= window_size,
\* distance < Modulus/2).  Frame is discarded (cannot insert).
\* Triggers reject recovery (REJ), NOT RxBusy — this is a sequencing
\* error, not a flow control condition.  Per AX.25 §4.3.2.4.
PeerSendsFrameAboveWindow ==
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
                    window_size, flow_state, peer_va, delivered>>

\* Packet loss: peer skips one sequence number.
\* Guard relaxed: peer can skip even when above-window, modeling
\* adversarial or buggy peers.
PeerLosesFrame ==
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ ModSub(ModNext(peer_vs), vr) < Modulus \div 2
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_va, delivered>>

\* take_data: consume from head, sync vr, clear RxBusy if space.
SessionConsumes ==
    /\ recv_buf[recv_head] = TRUE
    /\ recv_buf' = [recv_buf EXCEPT ![recv_head] = FALSE]
    /\ recv_head' = (recv_head + 1) % window_size
    /\ vr' = ModNext(vr)
    /\ delivered' = delivered + 1
    /\ peer_va' = ModNext(vr)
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
                    window_size, peer_vs>>

\* ================================================================
\* XID parameter negotiation
\* ================================================================

\* XID changes window size (and potentially other params).
\* Precondition: connection just established (vs=vr=va=0, window empty).
\* This models apply_negotiated_params in the Rust code.
XidNegotiate ==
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
                    peer_vs, peer_va, delivered>>

\* ================================================================
\* Next
\* ================================================================

Next ==
    \/ SendData
    \/ PeerAcks
    \/ PeerSendsRnr
    \/ PeerSendsFrame
    \/ PeerSendsFrameWhileFull
    \/ PeerSendsFrameAboveWindow
    \/ PeerLosesFrame
    \/ SessionConsumes
    \/ XidNegotiate

\* ================================================================
\* Safety invariants
\* ================================================================

TypeOK ==
    /\ vs \in 0..(Modulus - 1)
    /\ va \in 0..(Modulus - 1)
    /\ pending_count \in 0..MaxWindowSize
    /\ vr \in 0..(Modulus - 1)
    /\ recv_high \in 0..(Modulus - 1)
    /\ recv_head \in 0..(window_size - 1)
    /\ window_size \in 1..MaxWindowSize
    /\ flow_state \in FlowStates
    /\ reject_exception \in BOOLEAN
    /\ peer_vs \in 0..(Modulus - 1)
    /\ peer_va \in 0..(Modulus - 1)

PendingCountMatchesWindow ==
    ModSub(vs, va) = pending_count

SendWindowBounded ==
    ModSub(vs, va) <= window_size

RecvWindowBounded ==
    RecvWindowExtent <= window_size

EmptyImpliesClear ==
    RecvWindowEmpty =>
        \A i \in 0..(window_size - 1) : recv_buf[i] = FALSE

\* RxBusy only when window extent == capacity.
RxBusyOnlyWhenFull ==
    IsRxBusy(flow_state) => RecvWindowFull

\* No slot aliasing.
NoAliasing ==
    \A ns1, ns2 \in 0..(Modulus - 1) :
        /\ ModInRange(ns1, vr, recv_high)
        /\ ModInRange(ns2, vr, recv_high)
        /\ ns1 # ns2
        /\ recv_buf[SlotIndex(ns1)]
        /\ recv_buf[SlotIndex(ns2)]
        => SlotIndex(ns1) # SlotIndex(ns2)

SafetyInvariant ==
    /\ TypeOK
    /\ PendingCountMatchesWindow
    /\ SendWindowBounded
    /\ RecvWindowBounded
    /\ EmptyImpliesClear
    /\ RxBusyOnlyWhenFull
    /\ NoAliasing

\* ================================================================
\* Liveness
\* ================================================================

EventualDelivery ==
    [](recv_buf[recv_head] => <>(delivered > 0))

Spec == Init /\ [][Next]_vars /\ WF_vars(SessionConsumes)

====
