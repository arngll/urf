---- MODULE ax25_connected ----
\* AX.25 connected-mode state machine with send/receive sides.
\*
\* Models the Connected and TimerRecovery states for a single link
\* with both the send side (TransmitWindow ring buffer + outbox) and
\* the receive side (ReceiveWindow, V(R), flow control).
\*
\* The send side uses a TransmitWindow with a ring buffer (pending
\* slots, head, low=V(A), high=V(S)) plus an outbox with S-frame
\* suppression (modeled as counts: outbox_i, outbox_rr, outbox_other).
\*
\* Flow control uses a four-state enum matching the Rust FlowState:
\* Ready, RxBusy, TxBusy, BothBusy.
\*
\* WindowSize is a variable, not a constant — XID negotiation can
\* change it at connection start.  MaxWindowSize bounds the state
\* space for model checking.
\*
\* link_state tracks Connected vs TimerRecovery.  TimerRecovery
\* models T1 retries, final response recovery, and give-up.
\*
\* I-frames carry piggybacked N(R) that acknowledges peer frames.
\*
\* To check: tlc -deadlock -config ax25_connected.cfg ax25_connected

EXTENDS Integers, FiniteSets

CONSTANTS
    Modulus,        \* Sequence number modulus (8 or 128)
    MaxWindowSize,  \* Upper bound for model checking (1..Modulus-1)
    MaxRetries,     \* N2: max retransmission attempts
    MaxFrames       \* Bound on total events (for finite model)

ASSUME MaxWindowSize \in 1..(Modulus - 1)
ASSUME Modulus \in {8, 128}
ASSUME MaxRetries >= 1

\* Link states (matches Rust Link enum).
LinkStates == {"Disconnected", "AwaitingConnection", "Connected",
               "TimerRecovery", "AwaitingRelease"}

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
    \* Send side: TransmitWindow ring buffer + outbox
    tx_pending,     \* [0..WindowSize-1 -> BOOLEAN]
    tx_head,        \* Physical index of tx_low in ring
    tx_low,         \* V(A): oldest unacknowledged
    tx_high,        \* V(S): next to assign
    outbox_i,       \* Count of I-frames in outbox
    outbox_rr,      \* 0 or 1 RR in outbox (at most one)
    outbox_other,   \* Count of non-I, non-RR frames (REJ, RNR, SREJ)
    \* Receive window
    vr, recv_buf, recv_head, recv_high,
    window_size,            \* Negotiated window size (variable)
    flow_state,             \* FlowState enum
    reject_exception,
    link_state,             \* "Connected", "TimerRecovery", or "Disconnected"
    retry_count,            \* Retransmission attempts (reset on recovery)
    peer_vs, peer_va,       \* Peer environment
    delivered, total_events

tx_vars == <<tx_pending, tx_head, tx_low, tx_high>>
outbox_vars == <<outbox_i, outbox_rr, outbox_other>>

vars == <<tx_pending, tx_head, tx_low, tx_high,
          outbox_i, outbox_rr, outbox_other,
          vr, recv_buf, recv_head, recv_high,
          window_size,
          flow_state, reject_exception,
          link_state, retry_count,
          peer_vs, peer_va,
          delivered, total_events>>

\* ================================================================
\* Transmit-side helpers
\* ================================================================

TxSlotIndex(ns) ==
    (tx_head + ModSub(ns, tx_low)) % window_size

TxOutstanding == ModSub(tx_high, tx_low)
TxWindowFull == TxOutstanding = window_size
TxSlotCount == Cardinality({i \in 0..(window_size - 1) : tx_pending[i]})

\* Acknowledge up to nr: clear tx_pending slots, advance tx_head and tx_low.
TxAckUpTo(nr) ==
    LET count == ModSub(nr, tx_low) IN
    /\ tx_pending' = [i \in 0..(window_size - 1) |->
            IF \E k \in 0..(count - 1) :
                i = (tx_head + k) % window_size
            THEN FALSE
            ELSE tx_pending[i]]
    /\ tx_head' = (tx_head + count) % window_size
    /\ tx_low' = nr

\* ================================================================
\* Receive-side helpers
\* ================================================================

RxSlotIndex(ns) ==
    (recv_head + ModSub(ns, vr)) % window_size

RecvWindowExtent == ModSub(recv_high, vr)
RecvWindowFull == RecvWindowExtent = window_size
RecvWindowEmpty == recv_high = vr

\* Insert I-frame into receive window (shared by Connected and TimerRecovery).
InsertIFrame(ns) ==
    LET distance == ModSub(ns, vr) IN
    \* In-window, not full, slot empty.
    IF ~IsRxBusy(flow_state) /\ ~RecvWindowFull
       /\ distance < window_size
       /\ recv_buf[RxSlotIndex(ns)] = FALSE
    THEN
        /\ recv_buf' = [recv_buf EXCEPT ![RxSlotIndex(ns)] = TRUE]
        /\ recv_high' =
            IF ModSub(ModNext(ns), vr) > ModSub(recv_high, vr)
            THEN ModNext(ns)
            ELSE recv_high
        /\ reject_exception' =
            IF distance > 0 /\ ~reject_exception
            THEN TRUE
            ELSE reject_exception
        /\ UNCHANGED flow_state
    \* Full window: enter RxBusy.
    ELSE IF ~IsRxBusy(flow_state) /\ RecvWindowFull
    THEN
        /\ flow_state' = SetRxBusy(flow_state)
        /\ UNCHANGED <<recv_buf, recv_high, reject_exception>>
    \* Above window: reject (not RxBusy).
    ELSE IF ~IsRxBusy(flow_state) /\ ~RecvWindowFull
            /\ distance >= window_size /\ distance < Modulus \div 2
    THEN
        /\ reject_exception' =
            IF ~reject_exception THEN TRUE ELSE reject_exception
        /\ UNCHANGED <<recv_buf, recv_high, flow_state>>
    \* Already RxBusy or below-window retransmit: no-op.
    ELSE
        /\ UNCHANGED <<recv_buf, recv_high, flow_state, reject_exception>>

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ vr = 0
    /\ window_size \in 1..MaxWindowSize
    /\ tx_pending = [i \in 0..(window_size - 1) |-> FALSE]
    /\ tx_head = 0  /\ tx_low = 0  /\ tx_high = 0
    /\ outbox_i = 0  /\ outbox_rr = 0  /\ outbox_other = 0
    /\ recv_buf = [i \in 0..(window_size - 1) |-> FALSE]
    /\ recv_head = 0  /\ recv_high = 0
    /\ flow_state = "Ready"
    /\ reject_exception = FALSE
    /\ link_state = "Disconnected"
    /\ retry_count = 0
    /\ peer_vs = 0  /\ peer_va = 0
    /\ delivered = 0  /\ total_events = 0

\* ================================================================
\* Connected state actions
\* ================================================================

\* on_data_request: rejected when TxBusy or in TimerRecovery.
SendData ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ ~IsTxBusy(flow_state)
    /\ ~TxWindowFull
    /\ tx_pending' = [tx_pending EXCEPT ![TxSlotIndex(tx_high)] = TRUE]
    /\ tx_high' = ModNext(tx_high)
    /\ outbox_i' = outbox_i + 1
    /\ outbox_rr' = 0   \* I-frame suppresses queued RR
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_head, tx_low, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    link_state, retry_count,
                    peer_vs, peer_va, delivered>>

\* Peer sends RR(nr): exit_tx_busy + acknowledge_up_to.
PeerAcks ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ TxOutstanding > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ nr # tx_low
        /\ TxAckUpTo(nr)
        /\ flow_state' = ClearTxBusy(flow_state)
        /\ total_events' = total_events + 1
        /\ UNCHANGED <<tx_high, outbox_i, outbox_rr, outbox_other,
                        vr, recv_buf, recv_head, recv_high,
                        window_size, reject_exception,
                        link_state, retry_count,
                        peer_vs, peer_va, delivered>>

\* Peer sends RNR: enter_tx_busy.
PeerSendsRnr ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ flow_state' = SetTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, reject_exception,
                    link_state, retry_count,
                    peer_vs, peer_va, delivered>>

\* Peer sends I-frame with piggybacked N(R).
\* Inserts into receive window AND acknowledges send-side frames.
PeerSendsIFrame ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ LET ns == peer_vs IN
       /\ InsertIFrame(ns)
       \* Piggybacked N(R): peer acknowledges our frames.
       /\ \E nr \in 0..(Modulus - 1) :
           IF NrInWindow(nr, tx_low, tx_high) /\ nr # tx_low
           THEN TxAckUpTo(nr)
           ELSE UNCHANGED <<tx_pending, tx_head, tx_low>>
       /\ peer_vs' = ModNext(peer_vs)
       /\ total_events' = total_events + 1
       /\ UNCHANGED <<tx_high, outbox_i, outbox_rr, outbox_other,
                       vr, recv_head, window_size,
                       link_state, retry_count,
                       peer_va, delivered>>

\* Peer loses a frame (skips a sequence number).
PeerLosesFrame ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ ModSub(ModNext(peer_vs), vr) < Modulus \div 2
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    link_state, retry_count,
                    peer_va, delivered>>

\* take_data: consume from head, sync vr, clear RxBusy if space.
SessionConsumes ==
    /\ link_state \in {"Connected", "TimerRecovery"}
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
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_high, window_size, link_state, retry_count,
                    peer_vs>>

\* ================================================================
\* Outbox actions
\* ================================================================

\* Push RR: replaces any existing RR.
PushRR ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ outbox_rr' = 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    link_state, retry_count,
                    peer_vs, peer_va, delivered>>

\* Push REJ: clears RR.
PushREJ ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ outbox_rr' = 0
    /\ outbox_other' = outbox_other + 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    link_state, retry_count,
                    peer_vs, peer_va, delivered>>

\* Drain outbox: link thread takes output frames.
DrainOutbox ==
    /\ outbox_i + outbox_rr + outbox_other > 0
    /\ outbox_i' = 0
    /\ outbox_rr' = 0
    /\ outbox_other' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    link_state, retry_count,
                    peer_vs, peer_va, delivered>>

\* ================================================================
\* Timer recovery actions
\* ================================================================

\* T3 expires in Connected: enter TimerRecovery.
T3Expired ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ link_state' = "TimerRecovery"
    /\ retry_count' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_vs, peer_va, delivered>>

\* T1 expires in TimerRecovery: retry (send enquiry) or give up.
T1Expired ==
    /\ link_state = "TimerRecovery"
    /\ total_events < MaxFrames
    /\ IF retry_count >= MaxRetries
       THEN
           \* Give up — disconnect (Error I).
           /\ link_state' = "Disconnected"
           /\ UNCHANGED retry_count
       ELSE
           \* Retry — send RR P=1 enquiry, increment retry_count.
           /\ retry_count' = retry_count + 1
           /\ UNCHANGED link_state
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_vs, peer_va, delivered>>

\* Final response (RR/RNR with F=1): recover to Connected.
\* Processes N(R) for partial or full ack, and RNR sets TxBusy.
FinalResponse ==
    /\ link_state = "TimerRecovery"
    /\ total_events < MaxFrames
    /\ \E nr \in 0..(Modulus - 1) :
        /\ IF NrInWindow(nr, tx_low, tx_high) /\ nr # tx_low
           THEN TxAckUpTo(nr)
           ELSE UNCHANGED <<tx_pending, tx_head, tx_low>>
        \* Non-deterministic: RR (clear TxBusy) or RNR (set TxBusy).
        /\ \E is_rnr \in BOOLEAN :
            flow_state' = IF is_rnr THEN SetTxBusy(flow_state)
                          ELSE ClearTxBusy(flow_state)
    /\ link_state' = "Connected"
    /\ retry_count' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_high, outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, reject_exception,
                    peer_vs, peer_va, delivered>>

\* ================================================================
\* XID parameter negotiation
\* ================================================================

\* XID changes window size (and potentially other params).
\* Precondition: connection just established (tx_low=vr=tx_high=0, window empty).
\* This models apply_negotiated_params in the Rust code.
XidNegotiate ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ tx_high = 0  /\ vr = 0  /\ tx_low = 0
    /\ RecvWindowEmpty
    /\ TxOutstanding = 0
    /\ \E new_ws \in 1..MaxWindowSize :
        /\ new_ws # window_size
        /\ window_size' = new_ws
        /\ recv_buf' = [i \in 0..(new_ws - 1) |-> FALSE]
        /\ recv_head' = 0
        /\ recv_high' = 0
        /\ tx_pending' = [i \in 0..(new_ws - 1) |-> FALSE]
        /\ tx_head' = 0
    /\ tx_low' = 0
    /\ tx_high' = 0
    /\ outbox_i' = 0
    /\ outbox_rr' = 0
    /\ outbox_other' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vr, flow_state, reject_exception,
                    link_state, retry_count,
                    peer_vs, peer_va, delivered>>

\* ================================================================
\* Connection lifecycle
\* ================================================================

\* Helper: reset connected-mode variables to initial state.
ResetConnectedState(ws) ==
    /\ tx_pending' = [i \in 0..(ws - 1) |-> FALSE]
    /\ tx_head' = 0  /\ tx_low' = 0  /\ tx_high' = 0
    /\ outbox_i' = 0  /\ outbox_rr' = 0  /\ outbox_other' = 0
    /\ vr' = 0
    /\ window_size' = ws
    /\ recv_buf' = [i \in 0..(ws - 1) |-> FALSE]
    /\ recv_head' = 0  /\ recv_high' = 0
    /\ flow_state' = "Ready"
    /\ reject_exception' = FALSE
    /\ retry_count' = 0

\* Disconnected: user requests connection -> AwaitingConnection.
ConnectRequest ==
    /\ link_state = "Disconnected"
    /\ total_events < MaxFrames
    /\ link_state' = "AwaitingConnection"
    /\ retry_count' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_vs, peer_va, delivered>>

\* Disconnected: peer sends SABM -> accept, enter Connected.
PeerSabmWhileDisconnected ==
    /\ link_state = "Disconnected"
    /\ total_events < MaxFrames
    /\ \E ws \in 1..MaxWindowSize :
        ResetConnectedState(ws)
    /\ link_state' = "Connected"
    /\ peer_vs' = 0  /\ peer_va' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED delivered

\* AwaitingConnection: peer responds UA -> enter Connected.
PeerUaWhileAwaiting ==
    /\ link_state = "AwaitingConnection"
    /\ total_events < MaxFrames
    /\ \E ws \in 1..MaxWindowSize :
        ResetConnectedState(ws)
    /\ link_state' = "Connected"
    /\ peer_vs' = 0  /\ peer_va' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED delivered

\* AwaitingConnection: peer responds DM -> back to Disconnected.
PeerDmWhileAwaiting ==
    /\ link_state = "AwaitingConnection"
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    retry_count,
                    peer_vs, peer_va, delivered>>

\* AwaitingConnection: T1 expires -> retry or give up.
AwaitingT1Expired ==
    /\ link_state = "AwaitingConnection"
    /\ total_events < MaxFrames
    /\ IF retry_count >= MaxRetries
       THEN /\ link_state' = "Disconnected"
            /\ UNCHANGED retry_count
       ELSE /\ retry_count' = retry_count + 1
            /\ UNCHANGED link_state
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_vs, peer_va, delivered>>

\* Connected: user requests disconnect -> AwaitingRelease.
DisconnectRequest ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ link_state' = "AwaitingRelease"
    /\ retry_count' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    peer_vs, peer_va, delivered>>

\* Connected: peer sends DISC -> disconnect.
PeerDiscWhileConnected ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    retry_count,
                    peer_vs, peer_va, delivered>>

\* Connected: peer sends SABM — link reset (Error F).
\* Creates a new Connected with fresh state (potentially different modulus/window).
PeerSabmWhileConnected ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ \E ws \in 1..MaxWindowSize :
        ResetConnectedState(ws)
    /\ link_state' = "Connected"
    /\ peer_vs' = 0  /\ peer_va' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED delivered

\* AwaitingRelease: peer responds UA or DM -> Disconnected.
PeerResponseWhileRelease ==
    /\ link_state = "AwaitingRelease"
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    vr, recv_buf, recv_head, recv_high,
                    window_size, flow_state, reject_exception,
                    retry_count,
                    peer_vs, peer_va, delivered>>

\* ================================================================
\* Next
\* ================================================================

Next ==
    \* Connected-mode data transfer
    \/ SendData
    \/ PeerAcks
    \/ PeerSendsRnr
    \/ PeerSendsIFrame
    \/ PeerLosesFrame
    \/ SessionConsumes
    \* Outbox
    \/ PushRR
    \/ PushREJ
    \/ DrainOutbox
    \* Timer recovery
    \/ T3Expired
    \/ T1Expired
    \/ FinalResponse
    \* XID
    \/ XidNegotiate
    \* Connection lifecycle
    \/ ConnectRequest
    \/ PeerSabmWhileDisconnected
    \/ PeerUaWhileAwaiting
    \/ PeerDmWhileAwaiting
    \/ AwaitingT1Expired
    \/ DisconnectRequest
    \/ PeerDiscWhileConnected
    \/ PeerSabmWhileConnected
    \/ PeerResponseWhileRelease

\* ================================================================
\* Safety invariants
\* ================================================================

TypeOK ==
    /\ tx_low \in 0..(Modulus - 1)
    /\ tx_high \in 0..(Modulus - 1)
    /\ tx_head \in 0..(window_size - 1)
    /\ outbox_i >= 0
    /\ outbox_rr \in {0, 1}
    /\ outbox_other >= 0
    /\ vr \in 0..(Modulus - 1)
    /\ recv_high \in 0..(Modulus - 1)
    /\ recv_head \in 0..(window_size - 1)
    /\ window_size \in 1..MaxWindowSize
    /\ flow_state \in FlowStates
    /\ reject_exception \in BOOLEAN
    /\ link_state \in LinkStates
    /\ retry_count \in 0..MaxRetries
    /\ peer_vs \in 0..(Modulus - 1)
    /\ peer_va \in 0..(Modulus - 1)

\* Connected-mode invariants apply in Connected and TimerRecovery.
ActiveLink == link_state \in {"Connected", "TimerRecovery"}

\* Send window bounded.
TxSendWindowBounded ==
    ActiveLink => TxOutstanding <= window_size

\* Ring buffer slot count matches outstanding.
TxPendingMatchesOutstanding ==
    ActiveLink => TxSlotCount = TxOutstanding

\* At most one RR (by construction: outbox_rr in {0, 1}).
AtMostOneRR ==
    outbox_rr <= 1

\* No slot aliasing on transmit side.
TxNoSlotAliasing ==
    ActiveLink =>
        \A ns1, ns2 \in 0..(Modulus - 1) :
            /\ NrInWindow(ns1, tx_low, tx_high) /\ ns1 # tx_high
            /\ NrInWindow(ns2, tx_low, tx_high) /\ ns2 # tx_high
            /\ ns1 # ns2
            /\ tx_pending[TxSlotIndex(ns1)]
            /\ tx_pending[TxSlotIndex(ns2)]
            => TxSlotIndex(ns1) # TxSlotIndex(ns2)

RecvWindowBounded ==
    ActiveLink => RecvWindowExtent <= window_size

EmptyImpliesClear ==
    ActiveLink =>
        (RecvWindowEmpty =>
            \A i \in 0..(window_size - 1) : recv_buf[i] = FALSE)

\* RxBusy only when window extent == capacity.
RxBusyOnlyWhenFull ==
    ActiveLink => (IsRxBusy(flow_state) => RecvWindowFull)

\* No slot aliasing on receive side.
RxNoAliasing ==
    ActiveLink =>
        \A ns1, ns2 \in 0..(Modulus - 1) :
            /\ ModInRange(ns1, vr, recv_high)
            /\ ModInRange(ns2, vr, recv_high)
            /\ ns1 # ns2
            /\ recv_buf[RxSlotIndex(ns1)]
            /\ recv_buf[RxSlotIndex(ns2)]
            => RxSlotIndex(ns1) # RxSlotIndex(ns2)

\* TimerRecovery retry count never exceeds MaxRetries.
RetryBounded ==
    link_state = "TimerRecovery" => retry_count <= MaxRetries

SafetyInvariant ==
    /\ TypeOK
    /\ TxSendWindowBounded
    /\ TxPendingMatchesOutstanding
    /\ AtMostOneRR
    /\ TxNoSlotAliasing
    /\ RecvWindowBounded
    /\ EmptyImpliesClear
    /\ RxBusyOnlyWhenFull
    /\ RxNoAliasing
    /\ RetryBounded

\* ================================================================
\* Liveness
\* ================================================================

\* TODO: liveness property needs fairness refinement for full lifecycle.
\* With connection/disconnection cycles, weak fairness on SessionConsumes
\* is insufficient — data can be stranded by disconnection.
\* Separate liveness spec needed.

Spec == Init /\ [][Next]_vars

====
