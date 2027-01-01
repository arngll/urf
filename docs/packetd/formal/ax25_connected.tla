---- MODULE ax25_connected ----
\* AX.25 connected-mode state machine with send/receive sides.
\*
\* Models the Connected and TimerRecovery states for a single link
\* with both the send side (TransmitWindow ring buffer + outbox) and
\* the receive side (ReceiveWindow, V(R), flow control).
\*
\* The send side uses a TransmitWindow with a ring buffer (pending
\* slots, head, low=V(A), high=V(S)) plus an outbox with S-frame
\* suppression, modeled as counts: I frames, the one plain RR (the
\* enquiry is one), answers to polls, and REJ, RNR and DM.
\*
\* Flow control is a four-state enum, Ready, RxBusy, TxBusy and
\* BothBusy: the two independent flags of the Rust Busy, ours and the
\* peer's, taken together.
\*
\* The window size is a variable, not a constant: an XID settles it
\* again at any time the link is up, with frames outstanding and frames
\* held (XidNegotiate).  MaxWindowSize bounds the state space for model
\* checking, and is how many slots each ring has.  The code's receive
\* ring is as long as the window, or as what was held when the window
\* was made smaller, and its length decides only which slot a frame is
\* in.
\*
\* link_state is one of the five states of the Rust Link that this
\* model has: Disconnected, AwaitingConnection, Connected,
\* TimerRecovery and AwaitingRelease.  TimerRecovery models T1
\* retries, final response recovery, and give-up.
\*
\* I-frames hold a piggybacked N(R) that acknowledges peer frames.
\* PushRR stands for every plain RR the code sends on its own account
\* that the model does not tie to its cause, T2's acknowledgment of
\* what arrived above all; T2 itself is not modeled, since an RR may
\* be pushed at any time.  The REJ a frame out of sequence calls for
\* and the RR of the take
\* that empties a slot of it are pushed by what causes them.
\*
\* Version negotiation is outside this model: Modulus is a constant.
\* A SABME the link will not take is a transition to Disconnected
\* (PeerSabmeRefused), never a change of modulus.
\*
\* AwaitingRelease answers what the peer sends and waits for the
\* answer to its own DISC, which T1 asks for again up to N2
\* (PeerCommandWhileRelease, ReleaseT1Expired).
\*
\* AwaitingConnection answers the peer's DISC with DM and asks on, and
\* a session that hangs up while it asks is released once the answer
\* comes (HangUpWhileAwaiting, PeerUaWhileHungUp).
\*
\* A session that hangs up while the link is up waits for what it wrote
\* to be acknowledged before the DISC goes, and disconnect_pending says
\* that every user of the link has asked for that (DisconnectWaits).
\* While it holds, an RNR with F=1 that leaves the peer busy does not
\* end recovery, and only an acknowledgment of something new starts the
\* retry count over, so a peer that stays busy is given up on at N2
\* (BusyPeerIsNotWaitedOnToDisconnect, urf-knn.68.371).  While none is
\* pending, an RNR with F=1 has answered the poll and starts the count
\* over, whatever is unacknowledged, so a busy peer keeps the link
\* (urf-knn.68.670).
\*
\* P and F are left out: the UA and DM that PeerUaWhileAwaiting,
\* PeerDmWhileAwaiting and PeerResponseWhileRelease stand for answer a
\* command sent with P set, so F is set on them.  One with F clear is
\* error D or nothing in the code and moves no state.
\*
\* An FRMR on a link that is up is error K and asks for the link again
\* (PeerFrmrWhileConnected).
\* A link asked for again that way and FRMRed once more before the peer
\* acknowledges an I frame of ours is given up (BoundReestablish,
\* ReestablishBounded).
\* A link whose peer has acknowledged no I frame of ours since it came
\* up may not be held at the far end: LinBPQ takes a SABM for a copy of
\* the first until it has had an I frame from us, and keeps its
\* numbers.  So an FRMR on it sends DISC, and the link is asked for
\* again once the peer has let it go (RecallsUnacknowledged, recall,
\* AskedAgainOnlyWhenAcknowledged).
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
\* more than the state count under it.
\*
\* What the model leaves out:
\*
\*   - SREJ.  The receiver is in REJ mode throughout.
\*   - The ambiguous band.  Both connected configs keep MaxWindowSize
\*     at or under Modulus \div 2, where the band of N(S) state.rs
\*     treats as out of sequence is empty, so that branch is never
\*     reached.
\*   - DAMA: Link::under_dama, its held window and its polls, and
\*     gone(), the master falling silent, which ends the link without
\*     a DM.
\*   - Segmentation, and the frame lifetime, which
\*     ax25_frame_lifetime.tla models on its own.
\*   - Frame contents and what the code only reports: error C, a UA on
\*     a link that is up; error J, an N(R) outside the window, which
\*     changes nothing held here.  An I field past N1, error O, has the
\*     link established again exactly as the peer's FRMR does
\*     (Connected::establish_again; urf-knn.68.614), and its arrival is
\*     not an action of its own here: the FRMR's stands for both.
\*   - The UA or DM answering a DISC, a SABM or a refused SABME, and
\*     the XID answering an XID.  The outbox holds the I frames, the RRs,
\*     the enquiries and the answers to polls, the REJs, the RNRs and
\*     the give-up's DM.
\*   - When the peer sends a frame again, and the channel between.
\*     PeerResendsIFrame sends any of its last frames, a window of them,
\*     again at any time, which covers go-back-N after our REJ, after
\*     the answer to its enquiry and after its T1, and the copies a
\*     channel makes; ax25_rej_recovery.tla has the go-back-N itself,
\*     over a channel, and what recovery costs (urf-vrs).  Nothing
\*     bounds the peer's new frames by our window.
\*   - Of the session, all but its channel: SessionConsumes is the
\*     link thread's drain, which takes a Normal frame only into room
\*     in a channel of UpCapacity, and SessionReads the session
\*     reading it.  What arrives once the session stops reading is
\*     bounded by UpCapacity, the window and what the drain holds for
\*     a full channel (SessionBound), the frame that fills the window
\*     sends RNR, and the take that empties a slot of a full window
\*     sends RR (docs/packetd/audit-2026-09.md).  Which PID a
\*     taker serves is left out: NET/ROM and ROSE taps are text here.
\*
\* To check: tlc -deadlock -config ax25_connected.cfg ax25_connected

EXTENDS Integers, FiniteSets, Sequences

CONSTANTS
    Modulus,            \* Sequence number modulus (8 or 128)
    MaxWindowSize,      \* Upper bound for model checking (1..Modulus-1)
    MaxRetries,         \* N2: max retransmission attempts
    MaxFrames,          \* Bound on total events (for finite model)
    MaxDecompressBuf,   \* Max compressed fragments before the batch is lost
    UpCapacity,         \* What the session channel holds (session.rs UP_CAPACITY)
    AnswersCrossingDisc, \* Whether AwaitingRelease answers the peer's DISC;
                        \* FALSE leaves it unanswered
    BoundReestablish,   \* Whether a link asked for again after an FRMR is
                        \* given up on the next FRMR before an I frame of
                        \* ours is acknowledged; FALSE asks again each
                        \* time
    RecallsUnacknowledged \* Whether an FRMR on a link whose peer has
                        \* acknowledged no I frame of ours releases the
                        \* link to ask for it again; FALSE asks with
                        \* SABM(E) at once

ASSUME MaxWindowSize \in 1..(Modulus - 1)
ASSUME Modulus \in {4, 8, 128}
ASSUME AnswersCrossingDisc \in BOOLEAN
ASSUME BoundReestablish \in BOOLEAN
ASSUME RecallsUnacknowledged \in BOOLEAN
ASSUME MaxRetries >= 1
ASSUME MaxDecompressBuf >= 1
ASSUME UpCapacity >= 1

\* Link states (matches Rust Link enum).
LinkStates == {"Disconnected", "AwaitingConnection", "Connected",
               "TimerRecovery", "AwaitingRelease"}

\* PID types for I-frames (compression).
PidTypes == {"Normal", "CompressedMore", "CompressedFinal"}

\* Flow control states (the Rust Busy, two flags).
FlowStates == {"Ready", "RxBusy", "TxBusy", "BothBusy"}

\* The REJ that asks for V(R), in the outbox: none, one that answers no
\* poll, counted in outbox_other, or one that goes as the answer to a
\* poll, counted in outbox_polls.
WaitingRejs == {"None", "Reject", "Answer"}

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
    tx_pending,     \* [Slots -> BOOLEAN]
    tx_pid,         \* [Slots -> PidTypes]: PID per pending slot
    tx_head,        \* Physical index of tx_low in ring
    tx_low,         \* V(A): oldest unacknowledged
    tx_high,        \* V(S): next to assign
    outbox_i,       \* Count of I-frames in outbox
    outbox_rr,      \* 0 or 1 plain RR in outbox, the enquiry among them
    outbox_polls,   \* Count of RR, RNR or REJ answers to a poll, F set, in outbox
    outbox_other,   \* Count of REJ, RNR without F, and DM in outbox
    \* Receive window
    recv_read, recv_buf, recv_head, recv_high,
    recv_pid,               \* [Slots -> PidTypes]: PID per recv slot
    window_size,            \* Negotiated window size (variable)
    flow_state,             \* FlowStates
    reject_exception,
    rejected_at,            \* V(R) when the exception was set: what our REJ asked for
    waiting_rej,            \* WaitingRejs: the REJ that asks for V(R), while the outbox holds it
    link_state,             \* LinkStates
    retry_count,            \* Retransmission attempts (reset on recovery)
    rejects,                \* REJ-driven retransmits in a row with nothing acknowledged since
    disconnect_requested,   \* The session hung up while AwaitingConnection: its request waits for the answer
    disc_owed,              \* The peer's DISC, crossing ours, has had no answer
    reestablishes,          \* times asked for again since the peer last acknowledged ours
    acknowledged,           \* The peer has acknowledged an I frame of ours since the link came up
    recall,                 \* AwaitingRelease asks for the link again once released, after an FRMR
    requeued,
    disconnect_pending,     \* Everyone who uses the link has asked for it to come down once what they wrote is acknowledged
    peer_vs, peer_va,       \* Peer environment
    peer_sent,              \* The PIDs of the peer's last frames, oldest first, which it may send again
    \* Compression state
    decompress_buf,         \* Count of accumulated CompressedMore fragments
    compression_losses,     \* Count of compressed batches lost with the link up
    peer_in_batch,          \* Peer is mid-compressed-batch (well-behaved tracking)
    delivered, total_events,
    up,                     \* What the session channel holds that the session has not read
    last_consumed           \* The PID of the frame the session took last, or "None"

tx_vars == <<tx_pending, tx_pid, tx_head, tx_low, tx_high>>
outbox_vars == <<outbox_i, outbox_rr, outbox_polls, outbox_other>>
reject_vars == <<reject_exception, rejected_at, waiting_rej>>

vars == <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
          outbox_i, outbox_rr, outbox_polls, outbox_other,
          recv_read, recv_buf, recv_head, recv_high, recv_pid,
          window_size,
          flow_state, reject_exception, rejected_at, waiting_rej,
          link_state, retry_count, rejects, disconnect_requested, disc_owed, reestablishes,
          acknowledged, recall, requeued, disconnect_pending,
          peer_vs, peer_va, peer_sent,
          decompress_buf, compression_losses, peer_in_batch,
          delivered, total_events, up, last_consumed>>

\* ================================================================
\* Transmit-side helpers
\* ================================================================

\* The slots of a ring, and a ring with nothing in it.
Slots == 0..(MaxWindowSize - 1)
NoFrames == [i \in Slots |-> FALSE]
NoPids == [i \in Slots |-> "Normal"]

TxSlotIndex(ns) ==
    (tx_head + ModSub(ns, tx_low)) % MaxWindowSize

TxOutstanding == ModSub(tx_high, tx_low)
\* More may be outstanding than the window, when an XID made it smaller.
TxWindowFull == TxOutstanding >= window_size
TxSlotCount == Cardinality({i \in Slots : tx_pending[i]})

\* Acknowledge up to nr: clear tx_pending slots, advance tx_head and tx_low.
TxAckUpTo(nr) ==
    LET count == ModSub(nr, tx_low) IN
    /\ tx_pending' = [i \in Slots |->
            IF \E k \in 0..(count - 1) :
                i = (tx_head + k) % MaxWindowSize
            THEN FALSE
            ELSE tx_pending[i]]
    /\ tx_pid' = [i \in Slots |->
            IF \E k \in 0..(count - 1) :
                i = (tx_head + k) % MaxWindowSize
            THEN "Normal"  \* cleared slot, PID irrelevant
            ELSE tx_pid[i]]
    /\ tx_head' = (tx_head + count) % MaxWindowSize
    /\ tx_low' = nr
    /\ reestablishes' = 0
    /\ acknowledged' = TRUE

\* The retry count once the peer has acknowledged up to nr: only the
\* final response that ends recovery starts it over, but while a
\* disconnect is pending anything newly acknowledged does.
RetriesAfter(nr) ==
    IF disconnect_pending /\ nr # tx_low THEN 0 ELSE retry_count

\* ================================================================
\* Receive-side helpers
\* ================================================================

RxSlotIndex(ns) ==
    (recv_head + ModSub(ns, recv_read)) % MaxWindowSize

RecvWindowExtent == ModSub(recv_high, recv_read)
RecvWindowEmpty == recv_high = recv_read

\* How far past the read cursor a frame may be and be held: the window,
\* or what was held when an XID made the window smaller (reach).
RecvReach == IF RecvWindowExtent > window_size THEN RecvWindowExtent ELSE window_size

\* Whether a buffer from read to high is full at a window of ws: it
\* holds as much as the window or more, which is what RNR tells the peer
\* about, and has no hole, since one with a hole has room for the frame
\* that fills it however far its extent reaches (is_full).
FullAt(ws, buf, read, high) ==
    LET held == Cardinality({i \in Slots : buf[i]})
    IN  held >= ws /\ held = ModSub(high, read)

RecvWindowFull == FullAt(window_size, recv_buf, recv_read, recv_high)

\* What a change in the room for frames calls for (room_changed): RNR
\* when the window is now full and was not, RR when it was and is not.
RoomChanged(full) ==
    /\ flow_state' = IF full THEN SetRxBusy(flow_state) ELSE ClearRxBusy(flow_state)
    /\ outbox_rr' = IF IsRxBusy(flow_state) /\ ~full THEN 1 ELSE outbox_rr
    /\ outbox_other' = outbox_other + (IF full /\ ~IsRxBusy(flow_state) THEN 1 ELSE 0)

\* V(R): the read cursor plus the run of frames with no hole in it.
\* A frame is acknowledged when it arrives, not when the session
\* reads it, so this is what N(R) reports.
RunOf(buf, head) ==
    CHOOSE k \in 0..MaxWindowSize :
        /\ \A j \in 0..(k - 1) : buf[(head + j) % MaxWindowSize] = TRUE
        /\ (k = MaxWindowSize \/ buf[(head + k) % MaxWindowSize] = FALSE)

VrOf(buf, head, read) == (read + RunOf(buf, head)) % Modulus

Vr == VrOf(recv_buf, recv_head, recv_read)

\* What a frame out of sequence calls for: REJ at V(R) into the outbox,
\* where it takes the place of a plain RR (TransmitWindow::push), unless
\* a REJ stands (reject_out_of_sequence).
RejectOutOfSequence ==
    IF reject_exception
    THEN UNCHANGED <<reject_vars, outbox_rr, outbox_other>>
    ELSE /\ reject_exception' = TRUE /\ rejected_at' = Vr /\ waiting_rej' = "Reject"
         /\ outbox_rr' = 0
         /\ outbox_other' = outbox_other + 1

\* Insert I-frame into receive window (shared by Connected and TimerRecovery:
\* on_i_ns, file).  pid \in PidTypes: the PID of this I-frame.
InsertIFrame(ns, pid) ==
    LET distance == ModSub(ns, recv_read)
        buf == [recv_buf EXCEPT ![RxSlotIndex(ns)] = TRUE]
        high == IF ModSub(ModNext(ns), recv_read) > ModSub(recv_high, recv_read)
                THEN ModNext(ns)
                ELSE recv_high
        vr == VrOf(buf, recv_head, recv_read)
        rej == ns # Vr /\ ~reject_exception
        fills == FullAt(window_size, buf, recv_read, high)
    IN
    \* Full window: busy (Busy::RX).
    IF RecvWindowFull
    THEN
        /\ flow_state' = SetRxBusy(flow_state)
        /\ UNCHANGED <<recv_buf, recv_pid, recv_high, reject_vars, peer_va, outbox_rr, outbox_other>>
    \* In-window, slot empty.
    ELSE IF distance < RecvReach /\ recv_buf[RxSlotIndex(ns)] = FALSE
    THEN
        /\ recv_buf' = buf
        /\ recv_pid' = [recv_pid EXCEPT ![RxSlotIndex(ns)] = pid]
        /\ recv_high' = high
        \* Received is acknowledged, and the peer's V(A) follows the
        \* word we owe it, which some frame of ours takes out.
        /\ peer_va' = vr
        \* The frame V(R) waited for ends the exception and is never
        \* rejected, whatever gap the frames past it leave: that gap is
        \* the loss already rejected, which the retransmission fills
        \* (4.3.2.3, SDL C4.4c; urf-vrs).  A frame out of sequence is
        \* rejected unless a REJ stands.  A REJ still in the outbox
        \* when V(R) moves no longer asks for V(R).
        /\ IF ns = Vr
           THEN reject_exception' = FALSE /\ rejected_at' = 0 /\ waiting_rej' = "None"
           ELSE IF reject_exception
           THEN UNCHANGED reject_vars
           ELSE reject_exception' = TRUE /\ rejected_at' = Vr /\ waiting_rej' = "Reject"
        \* The frame that fills the window makes the link busy (file).
        /\ outbox_rr' = IF rej THEN 0 ELSE outbox_rr
        /\ outbox_other' = outbox_other + (IF rej THEN 1 ELSE 0)
        /\ flow_state' = IF fills THEN SetRxBusy(flow_state) ELSE flow_state
    \* Out of sequence in the window, V(R) < N(S) < V(R) + k: a copy of a
    \* frame held past V(R), or one the buffer has no room for past the
    \* read cursor.  Rejected unless a REJ stands (2.2 4.3.2, "REJ ... Out
    \* of Sequence or Duplicate"; SDL C4.4c; state.rs, on_i_ns and file).
    \* The window is measured from V(R), where the peer's window starts,
    \* and not from the read cursor, which lags behind it
    \* (urf-knn.68.564).
    ELSE IF ModSub(ns, Vr) < RecvReach
    THEN
        /\ RejectOutOfSequence
        /\ UNCHANGED <<recv_buf, recv_pid, recv_high, flow_state, peer_va>>
    \* Outside the window: a copy of a frame already received and
    \* acknowledged.  It is discarded, no REJ is sent and no exception
    \* begins; the only answer is the one its P bit asks for, which the
    \* actions that take the frame give (the draft of AX.25 2.3, 4.4.2,
    \* as X.25 2.4.6.4(a); urf-knn.68.615).
    ELSE
        /\ UNCHANGED <<recv_buf, recv_pid, recv_high, flow_state, reject_vars,
                       peer_va, outbox_rr, outbox_other>>

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ recv_read = 0
    /\ window_size \in 1..MaxWindowSize
    /\ tx_pending = NoFrames
    /\ tx_pid = NoPids
    /\ tx_head = 0  /\ tx_low = 0  /\ tx_high = 0
    /\ outbox_i = 0  /\ outbox_rr = 0  /\ outbox_polls = 0  /\ outbox_other = 0
    /\ recv_buf = NoFrames
    /\ recv_pid = NoPids
    /\ recv_head = 0  /\ recv_high = 0
    /\ flow_state = "Ready"
    /\ reject_exception = FALSE
    /\ rejected_at = 0
    /\ waiting_rej = "None"
    /\ link_state = "Disconnected"
    /\ retry_count = 0
    /\ rejects = 0
    /\ disconnect_requested = FALSE
    /\ disc_owed = FALSE
    /\ reestablishes = 0
    /\ acknowledged = FALSE
    /\ recall = FALSE
    /\ requeued = FALSE
    /\ disconnect_pending = FALSE
    /\ peer_vs = 0  /\ peer_va = 0  /\ peer_sent = <<>>
    /\ decompress_buf = 0
    /\ compression_losses = 0
    /\ peer_in_batch = FALSE
    /\ delivered = 0  /\ total_events = 0
    /\ up = 0
    /\ last_consumed = "None"

\* ================================================================
\* Connected state actions
\* ================================================================

\* on_data_request(pid, data): rejected when TxBusy.
\* PID is chosen non-deterministically — the state machine passes it through.
SendData ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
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
    /\ UNCHANGED <<tx_head, tx_low, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* Peer sends RR(nr): exit_tx_busy + acknowledge_up_to.  An RR that
\* acknowledges nothing new still withdraws the peer's RNR.
PeerAcks ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ IF nr # tx_low
           THEN TxAckUpTo(nr) /\ rejects' = 0
           ELSE UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, rejects, reestablishes, acknowledged>>
        /\ flow_state' = ClearTxBusy(flow_state)
        /\ total_events' = total_events + 1
        /\ IF requeued /\ nr # tx_high
           THEN /\ outbox_i' = outbox_i + ModSub(tx_high, nr)
                /\ outbox_rr' = 0
           ELSE UNCHANGED <<outbox_i, outbox_rr>>
        /\ requeued' = FALSE
        /\ retry_count' = RetriesAfter(nr)
        /\ UNCHANGED <<tx_high, outbox_other, outbox_polls,
                        recv_read, recv_buf, recv_pid, recv_head, recv_high,
                        window_size, reject_vars,
                        link_state,
                        peer_vs, peer_va, peer_sent,
                        decompress_buf, compression_losses, peer_in_batch,
                        delivered, up, last_consumed>>
    /\ UNCHANGED <<disconnect_requested, disc_owed, recall>>

\* on_s_kind(Rej): acknowledge up to N(R), TxBusy cleared, and what is
\* still unacknowledged goes again from N(R) at once, into the outbox
\* -- at most MaxRetries times in a row with nothing acknowledged
\* since, past which the burst waits for T1 and recovery gives up
\* (the class of linux-netdev/mod-orphan PR 8).  The same in
\* TimerRecovery, whose non-final S frames go to the same code.  A REJ that leaves nothing outstanding is a plain
\* acknowledgment and does not count (rejected).  The frames sent again
\* take the place of a plain RR.
PeerRej ==
    /\ requeued' = FALSE
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ retry_count' = RetriesAfter(nr)
        /\ IF nr # tx_low
           THEN TxAckUpTo(nr)
           ELSE UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, reestablishes, acknowledged>>
        /\ LET r == IF nr # tx_low THEN 0 ELSE rejects IN
           IF r >= MaxRetries \/ nr = tx_high
           THEN rejects' = r /\ UNCHANGED <<outbox_i, outbox_rr>>
           ELSE /\ rejects' = r + 1
                /\ outbox_i' = outbox_i + ModSub(tx_high, nr)
                /\ outbox_rr' = 0
    /\ flow_state' = ClearTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_high, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, reject_vars,
                    link_state,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<disconnect_requested, disc_owed, recall>>

\* Peer sends RNR(nr): its N(R) is taken, as any S frame's is
\* (on_s_frame; SDL C4.4b: RNR, V(A) <- N(R)), then enter_tx_busy.
\* The model took none, which trace validation found.
PeerSendsRnr ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ retry_count' = RetriesAfter(nr)
        /\ IF nr # tx_low
           THEN TxAckUpTo(nr) /\ rejects' = 0
           ELSE UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, rejects, reestablishes, acknowledged>>
    /\ flow_state' = SetTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, reject_vars,
                    link_state,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<disconnect_requested, disc_owed, recall>>

\* Peer polls: an RR or I command with P=1.  Answered at once with
\* an RR (or RNR) response, F=1, at V(R) (answer_poll), which nothing
\* later takes out of the outbox; an RR takes the place of a plain one
\* (TransmitWindow::push), and any owed acknowledgment is discharged
\* with it.  A REJ at V(R) that has not gone out yet is taken from the
\* outbox and sent as the answer, F=1, unless we are busy (waiting_rej), and one that
\* waits as the answer to a poll before answers this one too, so that
\* the peer is asked once for what it must send again.  The
\* enquiry is answered in TimerRecovery too, without ending our own
\* recovery: only a *response* with F=1 does that (FinalResponse).
PeerPolls ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ outbox_rr' = IF IsRxBusy(flow_state) THEN outbox_rr ELSE 0
    /\ IF waiting_rej = "None" \/ IsRxBusy(flow_state)
       THEN /\ outbox_polls' = outbox_polls + 1
            /\ UNCHANGED <<outbox_other, waiting_rej>>
       ELSE IF waiting_rej = "Reject"
       THEN /\ outbox_polls' = outbox_polls + 1
            /\ outbox_other' = outbox_other - 1
            /\ waiting_rej' = "Answer"
       ELSE UNCHANGED <<outbox_polls, outbox_other, waiting_rej>>
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_exception, rejected_at,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* What the peer may send next: any PID, or, for a well-behaved peer
\* (wb), no Normal frame inside a batch.
PeerPids(wb) ==
    IF wb /\ peer_in_batch
    THEN {"CompressedMore", "CompressedFinal"}
    ELSE PidTypes

\* Whether the peer is inside a batch once it has sent pid.
BatchAfter(pid) ==
    CASE pid = "CompressedMore"  -> TRUE
      [] pid = "CompressedFinal" -> FALSE
      [] pid = "Normal"          -> peer_in_batch

\* The peer's record of a frame it has sent, kept for as long as it may
\* send it again: as many of its last as the window, or as it had kept
\* when an XID made the window smaller.  A well-behaved peer's
\* (wb) copy carries the PID the frame had; any other peer's may carry
\* any, so its record holds none.
Remember(wb, pid) ==
    LET sent == Append(peer_sent, IF wb THEN pid ELSE "Normal")
    IN peer_sent' = IF Len(sent) > window_size THEN Tail(sent) ELSE sent

\* The piggybacked N(R) of a peer's I frame: peer acknowledges our
\* frames.  A frame whose N(R) is outside V(A)..V(S) is dropped with
\* error J and changes nothing, so the model has no
\* action for it.
PiggybackedNr ==
    \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ retry_count' = RetriesAfter(nr)
        /\ IF nr # tx_low
           THEN TxAckUpTo(nr) /\ rejects' = 0
           ELSE UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, rejects, reestablishes, acknowledged>>

\* Peer sends I-frame with piggybacked N(R).
\* peer_in_batch tracks the peer's batches for PeerPids.
PeerSendsIFrame(wb) ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ \E pid \in PeerPids(wb) :
       LET ns == peer_vs IN
       /\ InsertIFrame(ns, pid)
       /\ PiggybackedNr
       /\ peer_vs' = ModNext(peer_vs)
       /\ peer_in_batch' = BatchAfter(pid)
       /\ Remember(wb, pid)
       /\ total_events' = total_events + 1
       /\ UNCHANGED <<tx_high, outbox_i, outbox_polls,
                       recv_read, recv_head, window_size,
                       link_state,
                       decompress_buf, compression_losses,
                       delivered, up, last_consumed>>
    /\ UNCHANGED <<disconnect_requested, disc_owed, recall>>

\* Peer loses a frame (skips a sequence number), which may have been
\* any the peer may send.  The peer may send it again (PeerResendsIFrame).
PeerLosesFrame(wb) ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ ModSub(ModNext(peer_vs), recv_read) < Modulus \div 2
    /\ peer_vs' = ModNext(peer_vs)
    /\ \E pid \in PeerPids(wb) :
        /\ peer_in_batch' = BatchAfter(pid)
        /\ Remember(wb, pid)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_va, decompress_buf, compression_losses,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* Peer sends one of its last frames again: go-back-N after our REJ, the
\* answer to its enquiry, or its own T1, with the frames past it.  Which
\* it sends, and when, is left free, so the copies a channel makes are
\* here too.  Its N(S) is what it had; a well-behaved peer's PID is
\* too.  The frame may be one the peer lost, filling the gap, one held
\* past V(R), or one below it.
PeerResendsIFrameNs(wb, ns) ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ LET back == ModSub(peer_vs, ns) IN
       /\ back \in 1..Len(peer_sent)
       /\ \E pid \in IF wb THEN {peer_sent[Len(peer_sent) - back + 1]} ELSE PidTypes :
              InsertIFrame(ns, pid)
    /\ PiggybackedNr
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_high, outbox_i, outbox_polls,
                    recv_read, recv_head, window_size,
                    link_state,
                    peer_vs, peer_sent, peer_in_batch,
                    decompress_buf, compression_losses,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<disconnect_requested, disc_owed, recall>>

\* Any of the peer's last frames, sent again.
PeerResendsIFrame(wb) ==
    /\ UNCHANGED requeued
    /\ \E back \in 1..Len(peer_sent) : PeerResendsIFrameNs(wb, ModSub(peer_vs, back))

\* take_data: the link thread's drain takes from the read cursor into
\* the session channel (link_thread.rs, take_one), in recovery too.
\* V(R) does not move with it: the frame was acknowledged when it
\* arrived, and what taking it changes is that there is room for
\* another, so a link that was busy says RR (take_rx_data).
\* Compression-aware: PID determines whether data is delivered,
\* accumulated (CompressedMore), or triggers batch completion
\* (CompressedFinal).  A batch cut off by a Normal frame, piled up
\* past MaxDecompressBuf, or that fails to inflate at its
\* CompressedFinal is discarded and counted in compression_losses;
\* the link stays up (AX.25 2.2 C6.3.2), the session is told of the
\* loss, and a Normal frame that cut one off is delivered.  A
\* well-behaved peer's (wb) batches always inflate.
\*
\* The session channel holds UpCapacity messages (session.rs,
\* UP_CAPACITY).  A Normal frame is taken only into room; a compressed
\* fragment is taken whatever the room, and what it hands over that
\* finds none waits in the drain's pending text, counted in up past
\* UpCapacity, which nothing is taken past until the session reads.
Handed(n) == up' = up + n

SessionConsumes(wb) ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ recv_buf[recv_head] = TRUE
    /\ up <= UpCapacity
    /\ recv_pid[recv_head] = "Normal" => up < UpCapacity
    \* The slot is free, with no PID, and the frame it held is the one
    \* the session took last.
    /\ recv_pid' = [recv_pid EXCEPT ![recv_head] = "Normal"]
    /\ last_consumed' = recv_pid[recv_head]
    /\ LET pid == recv_pid[recv_head]
           next_head == (recv_head + 1) % MaxWindowSize
           next_read == ModNext(recv_read)
           \* Common: clear slot, advance head and the read cursor; a
           \* busy link is busy no more, and says so with RR, unless it
           \* still holds a window of frames or more.
           AdvanceRecv ==
               /\ recv_buf' = [recv_buf EXCEPT ![recv_head] = FALSE]
               /\ recv_head' = next_head
               /\ recv_read' = next_read
               /\ UNCHANGED peer_va
               /\ RoomChanged(FullAt(window_size, recv_buf', recv_read', recv_high))
               /\ UNCHANGED reject_vars
       IN
       CASE
           \* Normal frame, no pending batch: deliver.
           pid = "Normal" /\ decompress_buf = 0 ->
               /\ AdvanceRecv
               /\ delivered' = delivered + 1
               /\ Handed(1)
               /\ UNCHANGED <<link_state, decompress_buf,
                               compression_losses>>

           \* Normal frame while accumulating: the batch is cut off
           \* and lost, and the frame is delivered.  The link stays.
        [] pid = "Normal" /\ decompress_buf > 0 ->
               /\ AdvanceRecv
               /\ delivered' = delivered + 1
               /\ compression_losses' = compression_losses + 1
               /\ decompress_buf' = 0
               /\ Handed(2)
               /\ UNCHANGED link_state

           \* CompressedMore: accumulate, don't deliver.
        [] pid = "CompressedMore" /\ decompress_buf < MaxDecompressBuf ->
               /\ AdvanceRecv
               /\ decompress_buf' = decompress_buf + 1
               /\ UNCHANGED <<link_state, delivered, up,
                               compression_losses>>

           \* CompressedMore but overflow: the batch is lost.  The
           \* link stays.
        [] pid = "CompressedMore" /\ decompress_buf >= MaxDecompressBuf ->
               /\ AdvanceRecv
               /\ compression_losses' = compression_losses + 1
               /\ decompress_buf' = 0
               /\ Handed(1)
               /\ UNCHANGED <<link_state, delivered>>

           \* CompressedFinal: the batch is complete and delivered, or
           \* it does not inflate, or inflates past the bound, and is
           \* lost.  The link stays either way.
        [] pid = "CompressedFinal" ->
               /\ AdvanceRecv
               /\ decompress_buf' = 0
               /\ Handed(1)
               /\ \/ /\ delivered' = delivered + 1
                     /\ UNCHANGED compression_losses
                  \/ /\ ~wb
                     /\ compression_losses' = compression_losses + 1
                     /\ UNCHANGED delivered
               /\ UNCHANGED link_state

    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_polls,
                    recv_high, window_size, retry_count,
                    peer_vs, peer_sent, peer_in_batch>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* The session reads a message from its channel, whatever the link does.
SessionReads ==
    /\ UNCHANGED requeued
    /\ up > 0
    /\ up' = up - 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_polls, outbox_other,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, total_events, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* ================================================================
\* Outbox actions
\* ================================================================

\* Push RR: replaces any plain RR.  It stands for every RR the code
\* sends on its own account that the model does not tie to its cause,
\* T2's above all.
PushRR ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ IF IsRxBusy(flow_state)
       THEN outbox_other' = outbox_other + 1 /\ UNCHANGED outbox_rr
       ELSE outbox_rr' = 1 /\ UNCHANGED outbox_other
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* Drain outbox: link thread takes output frames.
DrainOutbox ==
    /\ UNCHANGED requeued
    /\ outbox_i + outbox_rr + outbox_polls + outbox_other > 0
    /\ outbox_i' = 0
    /\ outbox_rr' = 0
    /\ outbox_polls' = 0
    /\ outbox_other' = 0
    /\ waiting_rej' = "None"
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_exception, rejected_at,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* ================================================================
\* Timer recovery actions
\* ================================================================

\* T1 or T3 expires in Connected: an RR P=1 enquiry goes into the
\* outbox, and the link is in TimerRecovery with one enquiry out (SDL
\* C4.4b: RC <- 1).
Enquire ==
    /\ requeued' = FALSE
    /\ link_state' = "TimerRecovery"
    /\ retry_count' = 1
    /\ outbox_rr' = 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* T3 expires: the link has been idle.
T3Expired ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    \* T3 runs only with nothing outstanding: it starts when everything
    \* is acknowledged or the link comes up, and stops when a frame goes
    \* (SDL C4.7, C4.4; Connected::acknowledged).
    /\ TxOutstanding = 0
    /\ Enquire

\* T1 expires in Connected.  It runs while frames are outstanding, and
\* while the peer is busy with nothing outstanding, and
\* stops when everything is acknowledged and the peer is not busy
\* (C4.7, Connected::acknowledged): the guard is when the code runs it.
T1ExpiredConnected ==
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ TxOutstanding > 0 \/ IsTxBusy(flow_state)
    /\ Enquire

\* T1 expires in TimerRecovery: retry (send enquiry) or give up.
T1Expired ==
    /\ UNCHANGED requeued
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
                    outbox_i, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* Final response (RR/RNR with F=1): its N(R) is taken, and RNR sets
\* TxBusy.  Nothing left unacknowledged ends recovery and the retry
\* count starts over; something left goes again from V(A), the SDL's
\* "invoke retransmission", into the outbox, and recovery goes on
\* (SDL C4.5b).  It goes again once for each enquiry, and a further
\* answer to the same one sends nothing (urf-knn.68.671): which answer
\* this is the model does not keep, so an RR may do either here, and
\* ax25_rej_recovery.tla has the rule itself.  RNR starts the retry
\* count over, except while a disconnect is pending
\* (urf-knn.68.670).  While a disconnect is pending, RNR does not end
\* recovery either, whatever it acknowledges.  An N(R) outside the
\* window is error J and changes nothing the model holds.
FinalResponse ==
    /\ link_state = "TimerRecovery"
    /\ total_events < MaxFrames
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ IF nr # tx_low
           THEN TxAckUpTo(nr) /\ rejects' = 0
           ELSE UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, rejects, reestablishes, acknowledged>>
        \* Non-deterministic: RR (clear TxBusy) or RNR (set TxBusy).  A
        \* peer that answers RNR is not sent the rest until it says
        \* otherwise: the SDL's retransmission only queues them, and
        \* "I frame pops off queue" holds them while the peer is busy
        \* (C4.5; Linux ax25_kick); T1 runs on.
        /\ \E is_rnr \in BOOLEAN :
            /\ flow_state' = IF is_rnr THEN SetTxBusy(flow_state)
                             ELSE ClearTxBusy(flow_state)
            /\ requeued' = (is_rnr /\ (nr # tx_high \/ disconnect_pending))
            /\ IF nr = tx_high /\ ~(is_rnr /\ disconnect_pending)
               THEN /\ link_state' = "Connected"
                    /\ retry_count' = 0
                    /\ UNCHANGED <<outbox_i, outbox_rr>>
               ELSE /\ IF is_rnr
                       THEN UNCHANGED <<outbox_i, outbox_rr>>
                       ELSE \/ /\ outbox_i' = outbox_i + ModSub(tx_high, nr)
                               /\ outbox_rr' = 0
                            \/ UNCHANGED <<outbox_i, outbox_rr>>
                    /\ retry_count' = IF is_rnr /\ ~disconnect_pending
                                      THEN 0
                                      ELSE RetriesAfter(nr)
                    /\ UNCHANGED link_state
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_high, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<disconnect_requested, disc_owed, recall>>

\* ================================================================
\* XID parameter negotiation
\* ================================================================

\* An XID on a link that is up settles the window size again, in place
\* (Windows::resize), whatever is outstanding or held.  A link in timer
\* recovery answers an XID as one that is up does (link.rs,
\* unnumbered_on).  Frames outstanding past a smaller window stay
\* outstanding, and no new one goes until they are fewer than it.
\* Frames held past a smaller window stay held, with the gap before
\* them if there is one, and the frames that fill the gap are still
\* taken.  A window that is full at its new size and was not at its old
\* says RNR, and one that has room again says RR.  The peer still sends
\* again what it had sent, however small the window is now.
XidNegotiate ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ \E new_ws \in 1..MaxWindowSize :
        /\ new_ws # window_size
        /\ window_size' = new_ws
        /\ RoomChanged(FullAt(new_ws, recv_buf, recv_read, recv_high))
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* ================================================================
\* Connection lifecycle
\* ================================================================

\* Helper: reset connected-mode variables to initial state.
ResetConnectedState(ws) ==
    /\ requeued' = FALSE
    /\ tx_pending' = NoFrames
    /\ tx_pid' = NoPids
    /\ tx_head' = 0  /\ tx_low' = 0  /\ tx_high' = 0
    /\ outbox_i' = 0  /\ outbox_rr' = 0  /\ outbox_polls' = 0  /\ outbox_other' = 0
    /\ recv_read' = 0
    /\ window_size' = ws
    /\ recv_buf' = NoFrames
    /\ recv_pid' = NoPids
    /\ recv_head' = 0  /\ recv_high' = 0
    /\ flow_state' = "Ready"
    /\ reject_exception' = FALSE
    /\ rejected_at' = 0
    /\ waiting_rej' = "None"
    /\ retry_count' = 0
    \* Every link starts from Conditions::default (state.rs).
    /\ rejects' = 0
    /\ decompress_buf' = 0
    /\ last_consumed' = "None"

\* Disconnected: user requests connection -> AwaitingConnection.
ConnectRequest ==
    /\ UNCHANGED requeued
    /\ link_state = "Disconnected"
    /\ total_events < MaxFrames
    /\ link_state' = "AwaitingConnection"
    /\ retry_count' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, acknowledged, recall>>
    /\ reestablishes' = 0

\* Disconnected: peer sends SABM -> accept, enter Connected.
PeerSabmWhileDisconnected ==
    /\ link_state = "Disconnected"
    /\ total_events < MaxFrames
    /\ \E ws \in 1..MaxWindowSize :
        ResetConnectedState(ws)
    /\ link_state' = "Connected"
    /\ peer_vs' = 0  /\ peer_va' = 0  /\ peer_sent' = <<>>
    /\ peer_in_batch' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<compression_losses, delivered, up>>
    /\ UNCHANGED <<disconnect_requested, disc_owed, recall>>
    /\ reestablishes' = 0
    /\ acknowledged' = FALSE

\* AwaitingConnection: peer responds UA -> enter Connected, unless the
\* session hung up while it asked (PeerUaWhileHungUp).
PeerUaWhileAwaiting ==
    /\ link_state = "AwaitingConnection"
    /\ ~disconnect_requested
    /\ total_events < MaxFrames
    /\ \E ws \in 1..MaxWindowSize :
        ResetConnectedState(ws)
    /\ link_state' = "Connected"
    /\ peer_vs' = 0  /\ peer_va' = 0  /\ peer_sent' = <<>>
    /\ peer_in_batch' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<compression_losses, delivered, up>>
    /\ UNCHANGED <<disconnect_requested, disc_owed, reestablishes, recall>>
    /\ acknowledged' = FALSE

\* AwaitingConnection: peer responds DM -> back to Disconnected.
PeerDmWhileAwaiting ==
    /\ UNCHANGED requeued
    /\ link_state = "AwaitingConnection"
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disc_owed, reestablishes, acknowledged, recall>>
    /\ disconnect_requested' = FALSE

\* AwaitingConnection: T1 expires -> retry or give up.  retry_count
\* counts the requests after the first, so the link gives up when the
\* first and those after it are MaxRetries: N2 SABM(E)s are sent, as
\* Asking::sent_n2 has it and as ax25_negotiation.tla counts them
\* (urf-knn.68.612, urf-knn.68.616).
AwaitingT1Expired ==
    /\ UNCHANGED requeued
    /\ link_state = "AwaitingConnection"
    /\ total_events < MaxFrames
    /\ IF retry_count + 1 >= MaxRetries
       THEN /\ link_state' = "Disconnected"
            /\ disconnect_requested' = FALSE
            /\ UNCHANGED retry_count
       ELSE /\ retry_count' = retry_count + 1
            /\ UNCHANGED <<link_state, disconnect_requested>>
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disc_owed, reestablishes, acknowledged, recall>>

\* AwaitingConnection: the session hangs up.  The request waits for
\* the answer to ours (C4.2's requeue): a UA brings the link up only
\* to release it, and a DM or N2 expiries end it as they would have.
HangUpWhileAwaiting ==
    /\ UNCHANGED requeued
    /\ link_state = "AwaitingConnection"
    /\ ~disconnect_requested
    /\ total_events < MaxFrames
    /\ disconnect_requested' = TRUE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disc_owed, reestablishes, acknowledged, recall>>

\* AwaitingConnection: the UA to a request the session hung up on is
\* answered with DISC -> AwaitingRelease.
PeerUaWhileHungUp ==
    /\ UNCHANGED requeued
    /\ link_state = "AwaitingConnection"
    /\ disconnect_requested
    /\ total_events < MaxFrames
    /\ link_state' = "AwaitingRelease"
    /\ retry_count' = 0
    /\ disconnect_requested' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disc_owed, reestablishes, acknowledged, recall>>

\* AwaitingConnection: the peer's DISC is answered DM, and the peer's
\* own request while the session is hung up is answered UA; either
\* way the link asks on (C4.2, C4.6).
PeerCommandWhileAwaiting ==
    /\ UNCHANGED requeued
    /\ link_state = "AwaitingConnection"
    /\ total_events < MaxFrames
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* Connected: user requests disconnect -> AwaitingRelease.
\* Clears decompress_buf — any partial batch is lost.
DisconnectRequest ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ link_state' = "AwaitingRelease"
    /\ retry_count' = 0
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* Connected or TimerRecovery: peer sends DISC -> disconnect (SDL C4.5b
\* answers it in recovery as in Connected).
\* Clears decompress_buf — any partial batch is lost.
PeerDiscWhileConnected ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    retry_count,
                    peer_vs, peer_va, peer_sent,
                    compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* Connected or TimerRecovery: the peer's DM says it has no link with
\* us, so ours is down (error E), with nothing sent back.
PeerDmWhileConnected ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    retry_count,
                    peer_vs, peer_va, peer_sent,
                    compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* Connected or TimerRecovery: peer sends a SABME this link does not
\* speak -> DM, link down (Indication::ConnectRefused).  What the link
\* held goes with it, as for DISC.
PeerSabmeRefused ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ link_state' = "Disconnected"
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    retry_count,
                    peer_vs, peer_va, peer_sent,
                    compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* Connected or TimerRecovery: the peer's FRMR is error K, and the link
\* is asked for again from the top (C4.4b, C4.5b's establish data
\* link): SABM(E) at the modulus it ran, what it held gone with it.  A
\* link whose peer has acknowledged no I frame of ours since it came up
\* is released first under RecallsUnacknowledged: DISC, and the link is
\* asked for once the peer has let it go (recall).  A link already asked
\* for again, whose peer has acknowledged no I frame of ours since, is
\* given up instead under BoundReestablish: DISC, and nothing asks for
\* it again.
PeerFrmrWhileConnected ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ IF BoundReestablish /\ reestablishes > 0
       THEN /\ link_state' = "Disconnected"
            /\ reestablishes' = 0
            /\ UNCHANGED recall
       ELSE /\ reestablishes' = reestablishes + 1
            /\ IF RecallsUnacknowledged /\ ~acknowledged
               THEN /\ link_state' = "AwaitingRelease"
                    /\ recall' = TRUE
               ELSE /\ link_state' = "AwaitingConnection"
                    /\ UNCHANGED recall
    /\ retry_count' = 0
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, acknowledged>>

\* Connected or TimerRecovery: the session asks for the link again (C4.4a,
\* C4.5a's DL-CONNECT request).  The link goes as after an FRMR, except
\* that it is never given up: a session asks only when it has been told
\* of data lost elsewhere, and so nothing the peer does repeats it.
SessionAsksAgain ==
    /\ UNCHANGED requeued
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ reestablishes' = 1
    /\ IF RecallsUnacknowledged /\ ~acknowledged
       THEN /\ link_state' = "AwaitingRelease"
            /\ recall' = TRUE
       ELSE /\ link_state' = "AwaitingConnection"
            /\ UNCHANGED recall
    /\ retry_count' = 0
    /\ decompress_buf' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, acknowledged>>

\* Connected or TimerRecovery: peer sends SABM — link reset (Error F),
\* which SDL C4.5b has in recovery as in Connected.  A copy within the
\* frame lifetime, or a repeat before the peer's first I frame, is
\* answered again and changes nothing checked here, so the model has no
\* action for it.
\* Creates a new Connected with fresh state (potentially different modulus/window).
PeerSabmWhileConnected ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ \E ws \in 1..MaxWindowSize :
        ResetConnectedState(ws)
    /\ link_state' = "Connected"
    /\ peer_vs' = 0  /\ peer_va' = 0  /\ peer_sent' = <<>>
    /\ peer_in_batch' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<compression_losses, delivered, up>>
    /\ UNCHANGED <<disconnect_requested, disc_owed, recall>>
    /\ reestablishes' = 0
    /\ acknowledged' = FALSE

\* AwaitingRelease: peer responds UA or DM -> Disconnected, or, for a
\* link released after an FRMR, AwaitingConnection: the link is asked
\* for again.
PeerResponseWhileRelease ==
    /\ UNCHANGED requeued
    /\ link_state = "AwaitingRelease"
    /\ total_events < MaxFrames
    /\ link_state' = IF recall THEN "AwaitingConnection" ELSE "Disconnected"
    /\ retry_count' = IF recall THEN 0 ELSE retry_count
    /\ recall' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged>>

\* AwaitingRelease: the session hangs up while the link is released to
\* be asked for again.  It is not asked for again, and the answer to
\* the DISC confirms the release.
HangUpWhileRecalling ==
    /\ UNCHANGED requeued
    /\ link_state = "AwaitingRelease"
    /\ recall
    /\ total_events < MaxFrames
    /\ recall' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged>>

\* AwaitingRelease: the peer's SABM(E) is answered DM, and an I or
\* supervisory command that polls DM F=1, and the link waits on for the
\* answer to its own DISC (C4.3).  Its DISC is PeerDiscWhileRelease's.
PeerCommandWhileRelease ==
    /\ UNCHANGED requeued
    /\ link_state = "AwaitingRelease"
    /\ total_events < MaxFrames
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged, recall>>

\* AwaitingRelease: the peer's DISC, crossing ours, is answered UA with
\* F copying P, and the link waits on for the answer to its own.
\* Without the answer the peer's DISC is owed one, and
\* the peer waits out N2 T1 expiries for a disconnect that succeeded.
PeerDiscWhileRelease ==
    /\ UNCHANGED requeued
    /\ link_state = "AwaitingRelease"
    /\ total_events < MaxFrames
    /\ disc_owed' = ~AnswersCrossingDisc
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, reestablishes, acknowledged, recall>>

\* AwaitingRelease: T1 expires -> DISC again, or give up at N2 (error H).
ReleaseT1Expired ==
    /\ UNCHANGED requeued
    /\ link_state = "AwaitingRelease"
    /\ total_events < MaxFrames
    /\ IF retry_count >= MaxRetries
       THEN /\ link_state' = "Disconnected"
            /\ recall' = FALSE
            /\ UNCHANGED retry_count
       ELSE /\ retry_count' = retry_count + 1
            /\ UNCHANGED <<link_state, recall>>
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes, acknowledged>>

\* The last user of the link to ask has asked for it to come down, and
\* waits for what they wrote to be acknowledged; or another user has
\* joined the link, and it stays up.
DisconnectWaits ==
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ disconnect_pending' = ~disconnect_pending
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_pending, tx_pid, tx_head, tx_low, tx_high,
                    outbox_i, outbox_rr, outbox_other, outbox_polls,
                    recv_read, recv_buf, recv_pid, recv_head, recv_high,
                    window_size, flow_state, reject_vars,
                    link_state, retry_count,
                    peer_vs, peer_va, peer_sent,
                    decompress_buf, compression_losses, peer_in_batch,
                    delivered, up, last_consumed>>
    /\ UNCHANGED <<rejects, disconnect_requested, disc_owed, reestablishes,
                    acknowledged, recall, requeued>>

\* ================================================================
\* Next
\* ================================================================

LinkStep(wb) ==
    \* Connected-mode data transfer
    \/ SendData
    \/ PeerAcks
    \/ PeerRej
    \/ PeerSendsRnr
    \/ PeerPolls
    \/ PeerSendsIFrame(wb)
    \/ PeerLosesFrame(wb)
    \/ PeerResendsIFrame(wb)
    \/ SessionConsumes(wb)
    \* Outbox
    \/ SessionReads
    \/ PushRR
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
    \/ HangUpWhileAwaiting
    \/ PeerUaWhileHungUp
    \/ PeerCommandWhileAwaiting
    \/ DisconnectRequest
    \/ PeerDiscWhileConnected
    \/ PeerDmWhileConnected
    \/ PeerSabmWhileConnected
    \/ PeerSabmeRefused
    \/ PeerFrmrWhileConnected
    \/ SessionAsksAgain
    \/ PeerResponseWhileRelease
    \/ HangUpWhileRecalling
    \/ PeerCommandWhileRelease
    \/ PeerDiscWhileRelease
    \/ ReleaseT1Expired

\* A link that comes down, or starts to, has no disconnect waiting.
NextFor(wb) ==
    \/ /\ LinkStep(wb)
       /\ disconnect_pending' = (disconnect_pending /\ link_state' \in {"Connected", "TimerRecovery"})
    \/ DisconnectWaits

Next == NextFor(FALSE)

\* ================================================================
\* Safety invariants
\* ================================================================

\* Each variable's type.  The bounds a count must keep are invariants of
\* their own below, checked rather than assumed here.
TypeOK ==
    /\ tx_pending \in [Slots -> BOOLEAN]
    /\ tx_pid \in [Slots -> PidTypes]
    /\ tx_low \in 0..(Modulus - 1)
    /\ tx_high \in 0..(Modulus - 1)
    /\ tx_head \in Slots
    /\ outbox_i \in Nat
    /\ outbox_rr \in Nat
    /\ outbox_polls \in Nat
    /\ outbox_other \in Nat
    /\ recv_buf \in [Slots -> BOOLEAN]
    /\ recv_pid \in [Slots -> PidTypes]
    /\ recv_read \in 0..(Modulus - 1)
    /\ recv_high \in 0..(Modulus - 1)
    /\ recv_head \in Slots
    /\ window_size \in 1..MaxWindowSize
    /\ flow_state \in FlowStates
    /\ reject_exception \in BOOLEAN
    /\ rejected_at \in 0..(Modulus - 1)
    /\ waiting_rej \in WaitingRejs
    /\ link_state \in LinkStates
    /\ retry_count \in Nat
    /\ rejects \in Nat
    /\ disconnect_requested \in BOOLEAN
    /\ disc_owed \in BOOLEAN
    /\ reestablishes \in 0..MaxFrames
    /\ acknowledged \in BOOLEAN
    /\ recall \in BOOLEAN
    /\ requeued \in BOOLEAN
    /\ disconnect_pending \in BOOLEAN
    /\ peer_vs \in 0..(Modulus - 1)
    /\ peer_va \in 0..(Modulus - 1)
    /\ peer_sent \in Seq(PidTypes)
    /\ decompress_buf \in Nat
    /\ compression_losses \in Nat
    /\ peer_in_batch \in BOOLEAN
    /\ delivered \in Nat
    /\ total_events \in Nat
    /\ up \in Nat
    /\ last_consumed \in {"None"} \cup PidTypes

\* Connected-mode invariants apply in Connected and TimerRecovery.
ActiveLink == link_state \in {"Connected", "TimerRecovery"}

\* No more is outstanding than the widest window.
TxSendWindowBounded ==
    ActiveLink => TxOutstanding <= MaxWindowSize

\* A new frame goes only while fewer than the window are outstanding,
\* whatever an XID left outstanding past it.
SendsWithinWindow ==
    [][ActiveLink' /\ TxOutstanding' > TxOutstanding => TxOutstanding' <= window_size']_vars

\* Ring buffer slot count matches outstanding.
TxPendingMatchesOutstanding ==
    ActiveLink => TxSlotCount = TxOutstanding

\* At most one plain RR waits to go out: each takes the place of the
\* one before.
AtMostOneRR ==
    outbox_rr <= 1

\* No slot aliasing on transmit side: the slots held are exactly the
\* run of TxOutstanding from the head, one for each frame outstanding.
\* Asking it of every pair of sequence numbers, as it did, followed
\* from TxSendWindowBounded and cost a modulus squared in each state.
TxNoSlotAliasing ==
    ActiveLink =>
        \A i \in Slots :
            tx_pending[i] <=> (i - tx_head + MaxWindowSize) % MaxWindowSize < TxOutstanding

RecvWindowBounded ==
    ActiveLink => RecvWindowExtent <= MaxWindowSize

\* What is held reaches further only within the window.
HoldsWithinWindow ==
    [][ActiveLink' /\ RecvWindowExtent' > RecvWindowExtent
       => RecvWindowExtent' <= window_size']_vars

EmptyImpliesClear ==
    ActiveLink =>
        (RecvWindowEmpty =>
            \A i \in Slots : recv_buf[i] = FALSE)

\* What we owe the peer is what has arrived, not what the session has
\* read: the tracked V(A) and the one derived from the buffer are the
\* same number, which is what acknowledging on arrival means.
AcknowledgedOnArrival ==
    ActiveLink => peer_va = Vr

\* Busy exactly while the window is full: the frame that fills it
\* makes the link busy, and the take that empties a slot ends it.
RxBusyOnlyWhenFull ==
    ActiveLink => (IsRxBusy(flow_state) <=> RecvWindowFull)

\* Nothing piles up for a session that does not read: past the
\* channel's room the drain holds at most what one take hands over (a
\* loss and a frame), and the window fills and says RNR.
SessionBound ==
    up <= UpCapacity + 2

\* No slot aliasing on receive side.
\* Every slot held is within the extent from the head, and the last
\* of the extent is held: what was received past it is in the buffer.
RxNoAliasing ==
    ActiveLink =>
        /\ \A i \in Slots :
               recv_buf[i] => (i - recv_head + MaxWindowSize) % MaxWindowSize < RecvWindowExtent
        /\ RecvWindowExtent > 0 =>
               recv_buf[(recv_head + RecvWindowExtent - 1) % MaxWindowSize]

\* A REJ that stands still asks for V(R): V(R) moves only when the
\* frame it waits for arrives, and that frame ends the exception, so
\* the next loss is rejected in its turn.
RejectAsksForVr ==
    ActiveLink /\ reject_exception => rejected_at = Vr

\* A REJ that waits to go is in the outbox, and the exception it was
\* sent for stands.
WaitingRejStands ==
    /\ waiting_rej = "Reject" => reject_exception /\ outbox_other > 0
    /\ waiting_rej = "Answer" => reject_exception /\ outbox_polls > 0

\* The retry count never exceeds N2.
RetryBounded == retry_count <= MaxRetries

\* A REJ is answered at once only MaxRetries times in a row.
RejectsBounded == rejects <= MaxRetries

\* A hang-up waits only while the link asks: every way out of
\* AwaitingConnection acts on it or drops it with the call.
RequeuedOnlyWhileAsking ==
    disconnect_requested => link_state = "AwaitingConnection"

\* Every DISC the peer sends while ours is out is answered:
\* ax25_connected_disc_ignored.cfg, where it is not,
\* violates this.
CrossingDiscAnswered == ~disc_owed

\* A link is asked for again after an FRMR at most once before the peer
\* acknowledges an I frame of ours: the re-establish
\* cannot cycle.  ax25_connected_frmr_loops.cfg, without the bound,
\* violates this.
ReestablishBounded == reestablishes <= 1

\* Only a link released after an FRMR is asked for again once the peer
\* lets it go.
RecallOnlyWhileReleasing == recall => link_state = "AwaitingRelease"

\* The peer holds no more frames to send again than the widest window.
PeerSentBounded == Len(peer_sent) <= MaxWindowSize

\* The frame V(R) waits for is never answered with REJ, whatever gap
\* the frames held past it leave: that gap is the loss already
\* rejected, which the go-back-N retransmission fills (4.3.2.3, SDL
\* C4.4c; urf-vrs).  V(R) moves only when that frame arrives, or when
\* the link starts over.  ax25_rej_recovery.tla shows what the rule of
\* before cost.
InSequenceNeverRejected ==
    [][ActiveLink /\ ActiveLink' /\ Vr' # Vr => ~reject_exception']_vars

\* ================================================================
\* Compression safety invariants, numbered as the design doc's
\* ================================================================

\* 5. Bounded accumulation: decompress_buf never exceeds its bound.
DecompressBufBounded ==
    decompress_buf <= MaxDecompressBuf

\* 7. Clean state on reset: decompress_buf is empty when the link is
\* not active.
DecompressBufClearWhenInactive ==
    ~ActiveLink => decompress_buf = 0

\* The frame at the read cursor, which SessionConsumes takes.
HeadPid == recv_pid[recv_head]

\* 1. No partial delivery: the session is handed data only for a
\* Normal frame, in a batch or out of one, or for the CompressedFinal
\* that completes a batch; a CompressedMore is never handed over on
\* its own, and a batch that is lost hands over nothing of itself.
NoPartialDelivery ==
    [][delivered' # delivered =>
        /\ SessionConsumes(FALSE)
        /\ HeadPid \in {"Normal", "CompressedFinal"}]_vars

\* 3. A Normal frame taken inside a batch loses the batch, counted in
\* compression_losses, and is delivered itself; the link stays up
\* (AX.25 2.2 C6.3.2).
InterleavingLosesTheBatch ==
    [][SessionConsumes(FALSE) /\ HeadPid = "Normal" /\ decompress_buf > 0 =>
        /\ link_state' = link_state
        /\ compression_losses' = compression_losses + 1
        /\ delivered' = delivered + 1
        /\ decompress_buf' = 0]_vars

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
    /\ WaitingRejStands
    /\ RetryBounded
    /\ RejectsBounded
    /\ RequeuedOnlyWhileAsking
    /\ CrossingDiscAnswered
    /\ ReestablishBounded
    /\ RecallOnlyWhileReleasing
    /\ PeerSentBounded
    /\ SessionBound
    \* Compression invariants
    /\ DecompressBufBounded
    /\ DecompressBufClearWhenInactive

\* Recovery ends only with nothing left unacknowledged (SDL C4.5b), so
\* a peer that answers every enquiry and acknowledges nothing is given
\* up on at N2.
RecoveryEndsAcknowledged ==
    [][link_state = "TimerRecovery" /\ link_state' = "Connected"
       => tx_low' = tx_high']_vars

\* A link that is up is asked for again with SABM(E) only where the peer
\* has acknowledged an I frame of ours since it came up, and so holds
\* the link and starts over on it; one whose peer may not hold it, as
\* LinBPQ does not until it has had an I frame from us, is released and
\* called afresh.
\* ax25_connected_frmr_unacknowledged.cfg, which asks at once, violates
\* this.
AskedAgainOnlyWhenAcknowledged ==
    [][ActiveLink /\ link_state' = "AwaitingConnection" => acknowledged]_vars

\* Only the T1 that asks again counts in recovery, and only the final
\* response that ends it starts the count over: an acknowledgment that
\* reset it would keep a link whose peer acknowledges and never
\* answers in recovery for ever.  While a disconnect is
\* pending nothing new is written, so there is only so much to
\* acknowledge, and an acknowledgment that takes some of it does start
\* the count over.  While none is pending a peer that answers a poll
\* with RNR starts it over too, since it is there and may stay busy for
\* as long as it likes (urf-knn.68.670).  Nothing else does.
RetriesOnlyGrowInRecovery ==
    [][link_state = "TimerRecovery" /\ link_state' = "TimerRecovery"
       => \/ retry_count' >= retry_count
          \/ disconnect_pending /\ tx_low' # tx_low
          \/ ~disconnect_pending /\ FinalResponse /\ IsTxBusy(flow_state')]_vars

\* While a disconnect is pending no answer that leaves the peer busy
\* ends recovery, which is what counts the polls: with
\* RetriesOnlyGrowInRecovery, a peer that answers RNR to every poll and
\* acknowledges nothing is given up on at N2 (urf-knn.68.371).
BusyPeerIsNotWaitedOnToDisconnect ==
    [][link_state = "TimerRecovery" /\ link_state' = "Connected"
       /\ disconnect_pending => ~IsTxBusy(flow_state')]_vars

\* A poll finds the REJ that asks for V(R) still in the outbox, and the
\* REJ goes as the answer.
RejBecomesAnswer ==
    /\ waiting_rej = "Reject" /\ waiting_rej' = "Answer"
    /\ outbox_other' = outbox_other - 1
    /\ outbox_polls' = outbox_polls + 1

\* Nothing queued but a plain RR is taken out of the outbox but by
\* sending it: an answer to a poll, a REJ, an RNR, a DM and an I frame
\* each go, the REJ a poll finds waiting as the answer
\* to it.  A link that starts over starts with none.
QueuedFramesGo ==
    [][\/ outbox_i' < outbox_i
       \/ outbox_polls' < outbox_polls
       \/ outbox_other' < outbox_other /\ ~RejBecomesAnswer
       => outbox_i' + outbox_rr' + outbox_polls' + outbox_other' = 0]_vars

\* A link that was busy says it is not with RR when a take or a wider
\* window makes room (take_rx_data, room_changed).
BusyEndsWithRR ==
    [][(SessionConsumes(FALSE) \/ XidNegotiate)
          /\ IsRxBusy(flow_state) /\ ~IsRxBusy(flow_state')
       => outbox_rr' = 1]_vars

\* 10. A well-behaved peer never loses a batch: under WellBehavedSpec,
\* whose peer sends no Normal frame inside a batch and whose batches
\* inflate, with a bound no batch within MaxFrames events can reach
\* (ax25_compress_well_behaved.cfg).
WellBehavedNoLoss == compression_losses = 0

\* ================================================================
\* Reachability witnesses
\*
\* Each says a compression path is never taken, and each has a
\* configuration that expects TLC to find it taken: the path is
\* reachable, and its trace is the one the Rust test of the same
\* number replays.
\* ================================================================

\* Trace 1: a compressed batch is delivered (ax25_compress_batch.cfg).
Trace1_NoBatchDelivery ==
    ~(last_consumed = "CompressedFinal" /\ compression_losses = 0)

\* Trace 2: a Normal frame inside a batch loses the batch, and the link
\* stays up (ax25_compress_interleave.cfg).
Trace2_NoInterleavingLoss ==
    ~(compression_losses > 0 /\ last_consumed = "Normal" /\ ActiveLink)

\* Trace 3: a batch past the bound is lost, and the link stays up
\* (ax25_compress_overflow.cfg).
Trace3_NoOverflowLoss ==
    ~(compression_losses > 0 /\ last_consumed = "CompressedMore"
      /\ ActiveLink)

\* Trace 4: the link goes down mid-batch, which leaves decompress_buf
\* empty (DecompressBufClearWhenInactive) (ax25_compress_disconnect.cfg).
Trace4_DisconnectClearsDecompressBuf ==
    ~(link_state = "Disconnected" /\ compression_losses = 0
      /\ last_consumed = "CompressedMore")

\* ================================================================
\* Liveness
\* ================================================================

\* TODO: liveness property needs fairness refinement for full lifecycle.
\* With connection/disconnection cycles, weak fairness on SessionConsumes
\* is insufficient — data can be stranded by disconnection.
\* Separate liveness spec needed.

Spec == Init /\ [][Next]_vars

\* The same link with a peer that sends no Normal frame inside a batch
\* and whose batches inflate.
WellBehavedSpec == Init /\ [][NextFor(TRUE)]_vars

====
