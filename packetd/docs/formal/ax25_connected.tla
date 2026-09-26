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
\* I-frames hold a piggybacked N(R) that acknowledges peer frames.
\* PushRR stands for every RR the code sends on its own account,
\* the T2 acknowledgment of what SessionConsumes delivered included;
\* T2 itself is not modeled, since an RR may be pushed at any time.
\*
\* Version negotiation is outside this model: Modulus is a constant.
\* A SABME the link will not take is a transition to Disconnected
\* (PeerSabmeRefused), never a change of modulus.
\*
\* A frame is acknowledged when it arrives, not when the session
\* reads it (4.2.2.4: V(R) is updated on the reception of an
\* error-free I frame; 6.4.2.1: a TNC that is not busy accepts the
\* frame and increments its receive state variable).  peer_va is that
\* number tracked, Vr is it derived from the buffer, and
\* AcknowledgedOnArrival says they are the same.  When the code moved
\* to it, peer_va was left in the UNCHANGED of the one action that
\* sets it, which made every arrival that advanced V(R) unreachable:
\* nothing was ever delivered, the window never filled, RNR could not
\* be reached, and TLC reported three and a half million states of
\* nothing.  TLC says so out loud -- "the variable peer_va was changed
\* while it is specified as UNCHANGED" -- and that warning is worth
\* more than the state count under it (ukza-7fy.20).
\*
\* To check: tlc -deadlock -config ax25_connected.cfg ax25_connected

EXTENDS Integers, FiniteSets

CONSTANTS
    Modulus,            \* Sequence number modulus (8 or 128)
    MaxWindowSize,      \* Upper bound for model checking (1..Modulus-1)
    MaxRetries,         \* N2: max retransmission attempts
    MaxFrames,          \* Bound on total events (for finite model)
    MaxDecompressBuf    \* Max compressed fragments before overflow reset

ASSUME MaxWindowSize \in 1..(Modulus - 1)
ASSUME Modulus \in {8, 128}
ASSUME MaxRetries >= 1
ASSUME MaxDecompressBuf >= 1

\* Link states (matches Rust Link enum).
LinkStates == {"Disconnected", "AwaitingConnection", "Connected",
               "TimerRecovery", "AwaitingRelease"}

\* PID types for I-frames (compression).
PidTypes == {"Normal", "CompressedMore", "CompressedFinal"}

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
    tx_pid,         \* [0..WindowSize-1 -> PidTypes]: PID per pending slot
    tx_head,        \* Physical index of tx_low in ring
    tx_low,         \* V(A): oldest unacknowledged
    tx_high,        \* V(S): next to assign
    outbox_i,       \* Count of I-frames in outbox
    outbox_rr,      \* 0 or 1 RR in outbox (at most one)
    outbox_other,   \* Count of non-I, non-RR frames (REJ, RNR, SREJ)
    \* Receive window
    recv_read, recv_buf, recv_head, recv_high,
    recv_pid,               \* [0..ws-1 -> PidTypes]: PID per recv slot
    window_size,            \* Negotiated window size (variable)
    flow_state,             \* FlowState enum
    reject_exception,
    rejected_at,            \* V(R) when the exception was set: what our REJ asked for
    link_state,             \* "Connected", "TimerRecovery", or "Disconnected"
    retry_count,            \* Retransmission attempts (reset on recovery)
    rejects,                \* REJ-driven retransmits in a row with nothing acknowledged since
    peer_vs, peer_va,       \* Peer environment
    \* Compression state
    decompress_buf,         \* Count of accumulated CompressedMore fragments
    compression_resets,     \* Count of resets caused by compression errors
    peer_in_batch,          \* Peer is mid-compressed-batch (well-behaved tracking)
    delivered, total_events

tx_vars == <<tx_pending, tx_pid, tx_head, tx_low, tx_high>>
outbox_vars == <<outbox_i, outbox_rr, outbox_other>>
reject_vars == <<reject_exception, rejected_at>>

vars == <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
          outbox_i, outbox_rr, outbox_other,
          recv_read, recv_buf, recv_head, recv_high, recv_pid,
          window_size,
          flow_state, reject_exception, rejected_at,
          link_state, retry_count, rejects,
          peer_vs, peer_va,
          decompress_buf, compression_resets, peer_in_batch,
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
    /\ tx_pid' = [i \in 0..(window_size - 1) |->
            IF \E k \in 0..(count - 1) :
                i = (tx_head + k) % window_size
            THEN "Normal"  \* cleared slot, PID irrelevant
            ELSE tx_pid[i]]
    /\ tx_head' = (tx_head + count) % window_size
    /\ tx_low' = nr

\* ================================================================
\* Receive-side helpers
\* ================================================================

RxSlotIndex(ns) ==
    (recv_head + ModSub(ns, recv_read)) % window_size

RecvWindowExtent == ModSub(recv_high, recv_read)
RecvWindowEmpty == recv_high = recv_read

\* What the buffer holds: a full one is what RNR tells the peer
\* about, and a window with a hole in it has room for the frame that
\* fills the hole however far its extent reaches.
RecvWindowFull == \A i \in 0..(window_size - 1) : recv_buf[i] = TRUE

\* V(R): the read cursor plus the run of frames with no hole in it.
\* A frame is acknowledged when it arrives, not when the session
\* reads it, so this is what N(R) reports.
RunOf(buf, head) ==
    CHOOSE k \in 0..window_size :
        /\ \A j \in 0..(k - 1) : buf[(head + j) % window_size] = TRUE
        /\ (k = window_size \/ buf[(head + k) % window_size] = FALSE)

VrOf(buf, head, read) == (read + RunOf(buf, head)) % Modulus

Vr == VrOf(recv_buf, recv_head, recv_read)

\* Insert I-frame into receive window (shared by Connected and TimerRecovery).
\* pid \in PidTypes: the PID of this I-frame.
InsertIFrame(ns, pid) ==
    LET distance == ModSub(ns, recv_read)
        buf == [recv_buf EXCEPT ![RxSlotIndex(ns)] = TRUE]
        high == IF ModSub(ModNext(ns), recv_read) > ModSub(recv_high, recv_read)
                THEN ModNext(ns)
                ELSE recv_high
        vr == VrOf(buf, recv_head, recv_read)
    IN
    \* In-window, not full, slot empty.
    IF ~IsRxBusy(flow_state) /\ ~RecvWindowFull
       /\ distance < window_size
       /\ recv_buf[RxSlotIndex(ns)] = FALSE
    THEN
        /\ recv_buf' = buf
        /\ recv_pid' = [recv_pid EXCEPT ![RxSlotIndex(ns)] = pid]
        /\ recv_high' = high
        \* Received is acknowledged, and the peer's V(A) follows the
        \* word we owe it, which some frame of ours takes out.
        /\ peer_va' = vr
        \* The frame V(R) waited for ends the exception (4.3.2.3, SDL
        \* C4.4c); a gap left after the frame is rejected at the new
        \* V(R), unless a REJ stands.
        /\ IF reject_exception /\ ns # Vr
           THEN UNCHANGED reject_vars
           ELSE IF vr # high
           THEN reject_exception' = TRUE /\ rejected_at' = vr
           ELSE reject_exception' = FALSE /\ rejected_at' = 0
        /\ UNCHANGED flow_state
    \* Full window: enter RxBusy.
    ELSE IF ~IsRxBusy(flow_state) /\ RecvWindowFull
    THEN
        /\ flow_state' = SetRxBusy(flow_state)
        /\ UNCHANGED <<recv_buf, recv_pid, recv_high, reject_vars, peer_va>>
    \* Above window: reject (not RxBusy).
    ELSE IF ~IsRxBusy(flow_state) /\ ~RecvWindowFull
            /\ distance >= window_size /\ distance < Modulus \div 2
    THEN
        /\ IF reject_exception
           THEN UNCHANGED reject_vars
           ELSE reject_exception' = TRUE /\ rejected_at' = Vr
        /\ UNCHANGED <<recv_buf, recv_pid, recv_high, flow_state, peer_va>>
    \* Already RxBusy or below-window retransmit: no-op.
    ELSE
        /\ UNCHANGED <<recv_buf, recv_pid, recv_high, flow_state, reject_vars,
                       peer_va>>

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ recv_read = 0
    /\ window_size \in 1..MaxWindowSize
    /\ tx_pending = [i \in 0..(window_size - 1) |-> FALSE]
    /\ tx_pid = [i \in 0..(window_size - 1) |-> "Normal"]
    /\ tx_head = 0  /\ tx_low = 0  /\ tx_high = 0
    /\ outbox_i = 0  /\ outbox_rr = 0  /\ outbox_other = 0
    /\ recv_buf = [i \in 0..(window_size - 1) |-> FALSE]
    /\ recv_pid = [i \in 0..(window_size - 1) |-> "Normal"]
    /\ recv_head = 0  /\ recv_high = 0
    /\ flow_state = "Ready"
    /\ reject_exception = FALSE
    /\ rejected_at = 0
    /\ link_state = "Disconnected"
    /\ retry_count = 0
    /\ rejects = 0
    /\ peer_vs = 0  /\ peer_va = 0
    /\ decompress_buf = 0
    /\ compression_resets = 0
    /\ peer_in_batch = FALSE
    /\ delivered = 0  /\ total_events = 0

\* ================================================================
\* Connected state actions
\* ================================================================

\* on_data_request(pid, data): rejected when TxBusy or in TimerRecovery.
\* PID is chosen non-deterministically — the state machine passes it through.
SendData ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ ~IsTxBusy(flow_state)
    /\ ~TxWindowFull
    /\ \E pid \in PidTypes :
       /\ tx_pending' = [tx_pending EXCEPT ![TxSlotIndex(tx_high)] = TRUE]
       /\ tx_pid' = [tx_pid EXCEPT ![TxSlotIndex(tx_high)] = pid]
    /\ tx_high' = ModNext(tx_high)
    /\ outbox_i' = outbox_i + 1
    /\ outbox_rr' = 0   \* I-frame suppresses queued RR
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_head, tx_low, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Peer sends RR(nr): exit_tx_busy + acknowledge_up_to.  An RR that
\* acknowledges nothing new still withdraws the peer's RNR.
PeerAcks ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ IF nr # tx_low
           THEN TxAckUpTo(nr) /\ rejects' = 0
           ELSE UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, rejects>>
        /\ flow_state' = ClearTxBusy(flow_state)
        /\ total_events' = total_events + 1
        /\ UNCHANGED <<tx_high, outbox_i, outbox_rr, outbox_other,
                        recv_read, recv_buf, recv_pid, recv_head, recv_high,
                        window_size, reject_vars,
                        link_state, retry_count,
                        peer_vs, peer_va,
                        decompress_buf, compression_resets, peer_in_batch,
                        delivered>>

\* on_s_kind(Rej): acknowledge up to N(R), TxBusy cleared, and what is
\* still unacknowledged goes again from N(R) at once, into the outbox
\* -- at most MaxRetries times in a row with nothing acknowledged
\* since, past which the burst waits for T1 and recovery gives up as
\* it always did (ukza-1nl.25; the class of linux-netdev/mod-orphan
\* PR 8).  The same in TimerRecovery, whose non-final S frames go to
\* the same code.
PeerRej ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ TxOutstanding > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ IF nr # tx_low
           THEN TxAckUpTo(nr)
           ELSE UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low>>
        /\ LET r == IF nr # tx_low THEN 0 ELSE rejects IN
           IF r >= MaxRetries
           THEN rejects' = r /\ UNCHANGED outbox_i
           ELSE rejects' = r + 1 /\ outbox_i' = outbox_i + ModSub(tx_high, nr)
    /\ flow_state' = ClearTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_high, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>

\* Peer sends RNR: enter_tx_busy.
PeerSendsRnr ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ flow_state' = SetTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Peer polls: an RR or I command with P=1.  Answered at once with
\* an RR (or RNR) response, F=1, at V(R): the outbox RR slot is
\* filled and any owed acknowledgment is discharged with it.  The
\* enquiry is answered in TimerRecovery too, without ending our own
\* recovery: only a *response* with F=1 does that (FinalResponse).
PeerPolls ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ outbox_rr' = 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Peer sends I-frame with piggybacked N(R).
\* Non-deterministic PID: the peer may send any PID type.
\* peer_in_batch tracks well-behaved batch state for invariant checking.
PeerSendsIFrame ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ \E pid \in PidTypes :
       LET ns == peer_vs IN
       /\ InsertIFrame(ns, pid)
       \* Piggybacked N(R): peer acknowledges our frames.
       /\ \E nr \in 0..(Modulus - 1) :
           IF NrInWindow(nr, tx_low, tx_high) /\ nr # tx_low
           THEN TxAckUpTo(nr) /\ rejects' = 0
           ELSE UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, rejects>>
       /\ peer_vs' = ModNext(peer_vs)
       \* Track peer batch state (for well-behaved invariant).
       /\ peer_in_batch' =
           CASE pid = "CompressedMore"  -> TRUE
             [] pid = "CompressedFinal" -> FALSE
             [] pid = "Normal"          -> peer_in_batch
       /\ total_events' = total_events + 1
       /\ UNCHANGED <<tx_high, outbox_i, outbox_rr, outbox_other,
                       recv_read, recv_head, window_size,
                       link_state, retry_count,
                       decompress_buf, compression_resets,
                       delivered>>

\* Peer loses a frame (skips a sequence number).
\* The lost frame's PID is unknown; non-deterministically update peer_in_batch
\* since the lost frame could have been any PID type.
PeerLosesFrame ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ ModSub(ModNext(peer_vs), recv_read) < Modulus \div 2
    /\ peer_vs' = ModNext(peer_vs)
    /\ \E lost_was_final \in BOOLEAN :
        peer_in_batch' =
            IF peer_in_batch /\ lost_was_final THEN FALSE
            ELSE peer_in_batch
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_va, decompress_buf, compression_resets,
                    delivered>>
    /\ UNCHANGED rejects

\* take_data: consume from the read cursor.  V(R) does not move
\* with it: the frame was acknowledged when it arrived, and what
\* taking it changes is that there is room for another.
\* Compression-aware: PID determines whether data is delivered,
\* accumulated (CompressedMore), or triggers batch completion
\* (CompressedFinal).  A batch cut off by a Normal frame, piled up
\* past MaxDecompressBuf, or that fails to inflate at its
\* CompressedFinal is discarded and counted in compression_resets;
\* the link stays up (AX.25 2.2 C6.3.2), and a Normal frame that cut
\* one off is delivered.
SessionConsumes ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ recv_buf[recv_head] = TRUE
    /\ LET pid == recv_pid[recv_head]
           next_head == (recv_head + 1) % window_size
           next_read == ModNext(recv_read)
           \* Common: clear slot, advance head and the read cursor.
           AdvanceRecv ==
               /\ recv_buf' = [recv_buf EXCEPT ![recv_head] = FALSE]
               /\ recv_head' = next_head
               /\ recv_read' = next_read
               /\ UNCHANGED peer_va
               /\ flow_state' =
                   IF IsRxBusy(flow_state)
                   THEN ClearRxBusy(flow_state)
                   ELSE flow_state
               /\ UNCHANGED reject_vars
       IN
       CASE
           \* Normal frame, no pending batch: deliver.
           pid = "Normal" /\ decompress_buf = 0 ->
               /\ AdvanceRecv
               /\ delivered' = delivered + 1
               /\ UNCHANGED <<link_state, decompress_buf,
                               compression_resets, recv_pid>>

           \* Normal frame while accumulating: the batch is cut off
           \* and lost, and the frame is delivered.  The link stays.
        [] pid = "Normal" /\ decompress_buf > 0 ->
               /\ AdvanceRecv
               /\ delivered' = delivered + 1
               /\ compression_resets' = compression_resets + 1
               /\ decompress_buf' = 0
               /\ UNCHANGED <<link_state, recv_pid>>

           \* CompressedMore: accumulate, don't deliver.
        [] pid = "CompressedMore" /\ decompress_buf < MaxDecompressBuf ->
               /\ AdvanceRecv
               /\ decompress_buf' = decompress_buf + 1
               /\ UNCHANGED <<link_state, delivered,
                               compression_resets, recv_pid>>

           \* CompressedMore but overflow: the batch is lost.  The
           \* link stays.
        [] pid = "CompressedMore" /\ decompress_buf >= MaxDecompressBuf ->
               /\ AdvanceRecv
               /\ compression_resets' = compression_resets + 1
               /\ decompress_buf' = 0
               /\ UNCHANGED <<link_state, delivered, recv_pid>>

           \* CompressedFinal: the batch is complete and delivered, or
           \* it does not inflate, or inflates past the bound, and is
           \* lost.  The link stays either way.
        [] pid = "CompressedFinal" ->
               /\ AdvanceRecv
               /\ decompress_buf' = 0
               /\ \/ /\ delivered' = delivered + 1
                     /\ UNCHANGED compression_resets
                  \/ /\ compression_resets' = compression_resets + 1
                     /\ UNCHANGED delivered
               /\ UNCHANGED <<link_state, recv_pid>>

    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_high, window_size, retry_count,
                    peer_vs, peer_in_batch>>
    /\ UNCHANGED rejects

\* ================================================================
\* Outbox actions
\* ================================================================

\* Push RR: replaces any existing RR.
PushRR ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ outbox_rr' = 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Push REJ: clears RR.
PushREJ ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ outbox_rr' = 0
    /\ outbox_other' = outbox_other + 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Drain outbox: link thread takes output frames.
DrainOutbox ==
    /\ outbox_i + outbox_rr + outbox_other > 0
    /\ outbox_i' = 0
    /\ outbox_rr' = 0
    /\ outbox_other' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* ================================================================
\* Timer recovery actions
\* ================================================================

\* T1 or T3 expires in Connected: an RR P=1 enquiry goes into the
\* outbox, and the link is in TimerRecovery with one enquiry out (SDL
\* C4.4b: RC <- 1).
Enquire ==
    /\ link_state' = "TimerRecovery"
    /\ retry_count' = 1
    /\ outbox_rr' = 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* T3 expires: the link has been idle.
T3Expired ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ Enquire

\* T1 expires in Connected.  It runs while frames are outstanding, and
\* while the peer is busy with nothing outstanding (ukza-831.51); the
\* guard allows it wherever either holds, which is at least as often
\* as the code runs it.
T1ExpiredConnected ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ TxOutstanding > 0 \/ IsTxBusy(flow_state)
    /\ Enquire

\* T1 expires in TimerRecovery: retry (send enquiry) or give up.
T1Expired ==
    /\ link_state = "TimerRecovery"
    /\ total_events < MaxFrames
    /\ IF retry_count >= MaxRetries
       THEN
           \* Give up — disconnect: error I with frames unacknowledged,
           \* else U with the peer busy or T.  A DM response with F
           \* clear goes out (6.3.5, SDL C4.5c).  Clear decompress_buf.
           /\ link_state' = "Disconnected"
           /\ outbox_other' = outbox_other + 1
           /\ decompress_buf' = 0
           /\ UNCHANGED <<retry_count, outbox_rr>>
       ELSE
           \* Retry — RR P=1 enquiry into the outbox, increment retry_count.
           /\ retry_count' = retry_count + 1
           /\ outbox_rr' = 1
           /\ UNCHANGED <<link_state, outbox_other, decompress_buf>>
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va,
                    compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Final response (RR/RNR with F=1): its N(R) is taken, and RNR sets
\* TxBusy.  Nothing left unacknowledged ends recovery and the retry
\* count starts over; something left goes again from V(A), the SDL's
\* "invoke retransmission", into the outbox, and recovery goes on
\* (SDL C4.5b).  An N(R) outside the window is error J and changes
\* nothing the model holds.
FinalResponse ==
    /\ link_state = "TimerRecovery"
    /\ total_events < MaxFrames
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ IF nr # tx_low
           THEN TxAckUpTo(nr) /\ rejects' = 0
           ELSE UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, rejects>>
        \* Non-deterministic: RR (clear TxBusy) or RNR (set TxBusy).
        /\ \E is_rnr \in BOOLEAN :
            flow_state' = IF is_rnr THEN SetTxBusy(flow_state)
                          ELSE ClearTxBusy(flow_state)
        /\ IF nr = tx_high
           THEN /\ link_state' = "Connected"
                /\ retry_count' = 0
                /\ UNCHANGED outbox_i
           ELSE /\ outbox_i' = outbox_i + ModSub(tx_high, nr)
                /\ UNCHANGED <<link_state, retry_count>>
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_high, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, reject_vars,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>

\* ================================================================
\* XID parameter negotiation
\* ================================================================

\* XID changes window size (and potentially other params).
\* Precondition: nothing to lose -- both numberings at zero, the
\* receive window empty and nothing outstanding or waiting to go out
\* (Windows::untouched).  A link in timer recovery answers an XID as
\* one that is up does (link.rs, unnumbered_on).  This models
\* apply_negotiated_params in the Rust code; with anything to lose the
\* windows stay as they are, which changes nothing here
\* (ukza-831.96.25).
XidNegotiate ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ tx_high = 0  /\ recv_read = 0  /\ tx_low = 0
    /\ RecvWindowEmpty
    /\ TxOutstanding = 0
    /\ outbox_i = 0 /\ outbox_rr = 0 /\ outbox_other = 0
    /\ \E new_ws \in 1..MaxWindowSize :
        /\ new_ws # window_size
        /\ window_size' = new_ws
        /\ recv_buf' = [i \in 0..(new_ws - 1) |-> FALSE]
        /\ recv_pid' = [i \in 0..(new_ws - 1) |-> "Normal"]
        /\ recv_head' = 0
        /\ recv_high' = 0
        /\ tx_pending' = [i \in 0..(new_ws - 1) |-> FALSE]
        /\ tx_pid' = [i \in 0..(new_ws - 1) |-> "Normal"]
        /\ tx_head' = 0
    /\ tx_low' = 0
    /\ tx_high' = 0
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<recv_read, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va,
                    compression_resets, peer_in_batch,
                    delivered, outbox_i, outbox_rr, outbox_other>>
    /\ UNCHANGED rejects

\* ================================================================
\* Connection lifecycle
\* ================================================================

\* Helper: reset connected-mode variables to initial state.
ResetConnectedState(ws) ==
    /\ tx_pending' = [i \in 0..(ws - 1) |-> FALSE]
    /\ tx_pid' = [i \in 0..(ws - 1) |-> "Normal"]
    /\ tx_head' = 0  /\ tx_low' = 0  /\ tx_high' = 0
    /\ outbox_i' = 0  /\ outbox_rr' = 0  /\ outbox_other' = 0
    /\ recv_read' = 0
    /\ window_size' = ws
    /\ recv_buf' = [i \in 0..(ws - 1) |-> FALSE]
    /\ recv_pid' = [i \in 0..(ws - 1) |-> "Normal"]
    /\ recv_head' = 0  /\ recv_high' = 0
    /\ flow_state' = "Ready"
    /\ reject_exception' = FALSE
    /\ rejected_at' = 0
    /\ retry_count' = 0
    /\ decompress_buf' = 0

\* Disconnected: user requests connection -> AwaitingConnection.
ConnectRequest ==
    /\ link_state = "Disconnected"
    /\ total_events < MaxFrames
    /\ link_state' = "AwaitingConnection"
    /\ retry_count' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Disconnected: peer sends SABM -> accept, enter Connected.
PeerSabmWhileDisconnected ==
    /\ link_state = "Disconnected"
    /\ total_events < MaxFrames
    /\ \E ws \in 1..MaxWindowSize :
        ResetConnectedState(ws)
    /\ link_state' = "Connected"
    /\ peer_vs' = 0  /\ peer_va' = 0
    /\ peer_in_batch' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<compression_resets, delivered>>
    /\ UNCHANGED rejects

\* AwaitingConnection: peer responds UA -> enter Connected.
PeerUaWhileAwaiting ==
    /\ link_state = "AwaitingConnection"
    /\ total_events < MaxFrames
    /\ \E ws \in 1..MaxWindowSize :
        ResetConnectedState(ws)
    /\ link_state' = "Connected"
    /\ peer_vs' = 0  /\ peer_va' = 0
    /\ peer_in_batch' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<compression_resets, delivered>>
    /\ UNCHANGED rejects

\* AwaitingConnection: peer responds DM -> back to Disconnected.
PeerDmWhileAwaiting ==
    /\ link_state = "AwaitingConnection"
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    retry_count,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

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
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Connected: user requests disconnect -> AwaitingRelease.
\* Clears decompress_buf — any partial batch is lost.
DisconnectRequest ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ link_state' = "AwaitingRelease"
    /\ retry_count' = 0
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va,
                    compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Connected or TimerRecovery: peer sends DISC -> disconnect (SDL C4.5b
\* answers it in recovery as in Connected).
\* Clears decompress_buf — any partial batch is lost.
PeerDiscWhileConnected ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    retry_count,
                    peer_vs, peer_va,
                    compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Connected or TimerRecovery: the peer's DM says it has no link with
\* us, so ours is down (error E), with nothing sent back.
PeerDmWhileConnected ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    retry_count,
                    peer_vs, peer_va,
                    compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Connected or TimerRecovery: peer sends a SABME this link does not
\* speak -> DM, link down (Indication::ConnectRefused).  What the link
\* held goes with it, as for DISC.
PeerSabmeRefused ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    retry_count,
                    peer_vs, peer_va,
                    compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* Connected or TimerRecovery: peer sends SABM — link reset (Error F),
\* which SDL C4.5b has in recovery as in Connected.  A copy within the
\* frame lifetime, or a repeat before the peer's first I frame, is
\* answered again and changes nothing checked here (ukza-831.49,
\* ukza-831.57), so the model has no action for it.
\* Creates a new Connected with fresh state (potentially different modulus/window).
PeerSabmWhileConnected ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ \E ws \in 1..MaxWindowSize :
        ResetConnectedState(ws)
    /\ link_state' = "Connected"
    /\ peer_vs' = 0  /\ peer_va' = 0
    /\ peer_in_batch' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<compression_resets, delivered>>
    /\ UNCHANGED rejects

\* AwaitingRelease: peer responds UA or DM -> Disconnected.
PeerResponseWhileRelease ==
    /\ link_state = "AwaitingRelease"
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    retry_count,
                    peer_vs, peer_va,
                    decompress_buf, compression_resets, peer_in_batch,
                    delivered>>
    /\ UNCHANGED rejects

\* ================================================================
\* Next
\* ================================================================

Next ==
    \* Connected-mode data transfer
    \/ SendData
    \/ PeerAcks
    \/ PeerRej
    \/ PeerSendsRnr
    \/ PeerPolls
    \/ PeerSendsIFrame
    \/ PeerLosesFrame
    \/ SessionConsumes
    \* Outbox
    \/ PushRR
    \/ PushREJ
    \/ DrainOutbox
    \* Timer recovery
    \/ T3Expired
    \/ T1ExpiredConnected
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
    \/ PeerDmWhileConnected
    \/ PeerSabmWhileConnected
    \/ PeerSabmeRefused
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
    /\ recv_read \in 0..(Modulus - 1)
    /\ recv_high \in 0..(Modulus - 1)
    /\ recv_head \in 0..(window_size - 1)
    /\ window_size \in 1..MaxWindowSize
    /\ flow_state \in FlowStates
    /\ reject_exception \in BOOLEAN
    /\ rejected_at \in 0..(Modulus - 1)
    /\ link_state \in LinkStates
    /\ retry_count \in 0..MaxRetries
    /\ rejects \in 0..MaxRetries
    /\ peer_vs \in 0..(Modulus - 1)
    /\ peer_va \in 0..(Modulus - 1)
    /\ decompress_buf \in 0..MaxDecompressBuf
    /\ compression_resets >= 0
    /\ peer_in_batch \in BOOLEAN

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

\* What we owe the peer is what has arrived, not what the session has
\* read: the tracked V(A) and the one derived from the buffer are the
\* same number, which is what acknowledging on arrival means.
AcknowledgedOnArrival ==
    ActiveLink => peer_va = Vr

\* RxBusy only when window extent == capacity.
RxBusyOnlyWhenFull ==
    ActiveLink => (IsRxBusy(flow_state) => RecvWindowFull)

\* No slot aliasing on receive side.
RxNoAliasing ==
    ActiveLink =>
        \A ns1, ns2 \in 0..(Modulus - 1) :
            /\ ModInRange(ns1, recv_read, recv_high)
            /\ ModInRange(ns2, recv_read, recv_high)
            /\ ns1 # ns2
            /\ recv_buf[RxSlotIndex(ns1)]
            /\ recv_buf[RxSlotIndex(ns2)]
            => RxSlotIndex(ns1) # RxSlotIndex(ns2)

\* A REJ that stands still asks for V(R): V(R) moves only when the
\* frame it waits for arrives, and that frame ends the exception, so
\* the next loss is rejected in its turn (ukza-831.96.17).
RejectAsksForVr ==
    ActiveLink /\ reject_exception => rejected_at = Vr

\* TimerRecovery retry count never exceeds MaxRetries.
RetryBounded ==
    link_state = "TimerRecovery" => retry_count <= MaxRetries

\* A REJ is answered at once only MaxRetries times in a row.
RejectsBounded == rejects <= MaxRetries

\* ================================================================
\* Compression safety invariants
\* ================================================================

\* decompress_buf is bounded by MaxDecompressBuf.
DecompressBufBounded ==
    decompress_buf <= MaxDecompressBuf

\* decompress_buf is empty when link is not active.
\* (Clean state on reset — invariant 7 from design doc.)
DecompressBufClearWhenInactive ==
    ~ActiveLink => decompress_buf = 0

\* No partial delivery: delivered only increments when a complete batch
\* (CompressedFinal) or a Normal frame is consumed.  This is enforced
\* structurally by SessionConsumes — CompressedMore never increments
\* delivered.  The invariant verifies the structural enforcement holds.
\* (A partial batch that triggers reset does not increment delivered.)

\* Well-behaved peer invariant: if the peer only sends valid batch
\* sequences (CompressedMore* then CompressedFinal, or Normal), then
\* no compression resets occur.  This is checked by constraining peer
\* behavior in a separate config.
\* WellBehavedNoReset == compression_resets = 0

\* PID preservation: occupied TX slots have a valid PID.
\* (The PID set at SendData time is preserved through acknowledgment —
\* TxAckUpTo only clears slots, never changes a live PID.)
TxPidValid ==
    ActiveLink =>
        \A i \in 0..(window_size - 1) :
            tx_pending[i] => tx_pid[i] \in PidTypes

SafetyInvariant ==
    /\ TypeOK
    /\ TxSendWindowBounded
    /\ TxPendingMatchesOutstanding
    /\ AtMostOneRR
    /\ TxNoSlotAliasing
    /\ RecvWindowBounded
    /\ EmptyImpliesClear
    /\ AcknowledgedOnArrival
    /\ RxBusyOnlyWhenFull
    /\ RxNoAliasing
    /\ RejectAsksForVr
    /\ RetryBounded
    /\ RejectsBounded
    \* Compression invariants
    /\ DecompressBufBounded
    /\ DecompressBufClearWhenInactive
    \* TX PID tracking
    /\ TxPidValid

\* Recovery ends only with nothing left unacknowledged (SDL C4.5b), so
\* a peer that answers every enquiry and acknowledges nothing is given
\* up on at N2 (ukza-831.96.19).
RecoveryEndsAcknowledged ==
    [][link_state = "TimerRecovery" /\ link_state' = "Connected"
       => tx_low' = tx_high']_vars

\* ================================================================
\* Trace-extraction invariants (negated properties)
\*
\* Each is deliberately violable — TLC's counterexample trace becomes
\* a concrete Rust test scenario.  Use ax25_compress_traces.cfg.
\* ================================================================

\* Trace 1: "No compressed batch was ever delivered."
\* Counterexample: a path through CompressedMore* → CompressedFinal → deliver.
Trace1_NoBatchDelivery ==
    ~(delivered > 0 /\ compression_resets = 0 /\ decompress_buf = 0
      /\ link_state \in {"Connected", "TimerRecovery"})

\* Trace 2: "No compression reset ever occurred."
\* Counterexample: interleaving (Normal while accumulating) → reset.
Trace2_NoInterleavingReset ==
    compression_resets = 0

\* Trace 3: "A batch was never lost with the link still up."
\* Counterexample: MaxDecompressBuf+1 CompressedMore frames, or a
\* CompressedFinal that fails to inflate, loses the batch; the link
\* stays Connected with nothing delivered.
Trace3_NoOverflowReset ==
    ~(compression_resets > 0 /\ link_state \in {"Connected", "TimerRecovery"}
      /\ decompress_buf = 0 /\ delivered = 0)

\* Trace 4: "Disconnect never happened while decompress_buf was populated."
\* Counterexample: accumulate, then disconnect — buf must be cleared.
Trace4_DisconnectClearsDecompressBuf ==
    ~(link_state = "Disconnected" /\ compression_resets = 0
      /\ delivered = 0 /\ decompress_buf = 0 /\ total_events > 3)

\* Trace 5: "Multi-fragment batch with gap recovery."
\* Counterexample: CompressedMore, gap (PeerLosesFrame), fill, CompressedFinal → deliver.
Trace5_GapRecovery ==
    ~(delivered > 0 /\ compression_resets = 0 /\ total_events >= 6)

\* ================================================================
\* Liveness
\* ================================================================

\* TODO: liveness property needs fairness refinement for full lifecycle.
\* With connection/disconnection cycles, weak fairness on SessionConsumes
\* is insufficient — data can be stranded by disconnection.
\* Separate liveness spec needed.

Spec == Init /\ [][Next]_vars

====
