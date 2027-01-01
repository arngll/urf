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
\* The link starts disconnected and comes up (Establish) with a window
\* the XID before the connection settled, and comes up again after an
\* N2 give-up takes it down: every invariant holds on every link, not
\* only the first.  How it comes up is one step here; the SABM(E) and
\* UA are ax25_negotiation's and ax25_collision's subject.
\*
\* The send side is V(A), V(S) and an outbox.  The code keeps what is
\* outstanding in seq::Unacknowledged, a deque from V(A) that numbers
\* what it holds and so cannot alias.
\*
\* The receive side is the code's ReceiveWindow (seq.rs): a ring from
\* read, what the session has taken, with V(R) and high beside it.
\* V(R) moves when a frame arrives in sequence, over every frame held
\* after it (4.2.2.4: V(R) "is updated upon the reception of an
\* error-free I frame whose send sequence number equals the present
\* received state variable value"), and is what an N(R)
\* acknowledges; read moves when the session takes one.  AckOnRead is
\* the old model's rule, V(R) moving when the session reads, and
\* ax25_combined_ack_on_read.cfg shows AcknowledgesWhatArrived catching
\* it.  The reject exception and what it sends are ax25_connected's.
\*
\* A frame on the air has its H bits set on a leading run of its path:
\* digipeaters repeat in order.  RepeatByPath is a routing rule that
\* reads that H bit rather than the hop it consumed, and
\* ax25_combined_repeat_by_path.cfg shows RetransmitImpliesDigipeat
\* catching it: a frame that arrives with our hop already repeated,
\* a copy, is repeated again.
\*
\* WindowSize is a variable — XID negotiation can change it.
\* link_state tracks Connected/TimerRecovery/Disconnected.
\* Includes adversarial peer actions.
\*
\* What the model leaves out: the N(R) of each queued frame, and
\* AtMostOneRR, which ax25_outbox states over the queue as a sequence;
\* the N(R) of the peer's I frames and the peer sending a frame again,
\* which ax25_connected has; DISC.
\*
\* To check: tlc -deadlock -config ax25_combined.cfg ax25_combined

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Modulus,        \* Sequence number modulus (8)
    MaxWindowSize,  \* Upper bound for window size
    MaxRetries,     \* N2: max retransmission attempts
    MaxFrames,      \* Bound on total events
    PathLen,        \* Digipeater path length
    NumIds,         \* Total station IDs across all ports
    AckOnRead,      \* whether V(R) moves on the session's read, not arrival
    RepeatByPath    \* whether a frame is repeated on an H bit it arrived with

ASSUME Modulus \in {4, 8, 128}
ASSUME MaxWindowSize \in 1..(Modulus - 1)
ASSUME MaxRetries >= 1
ASSUME NumIds >= 1
ASSUME AckOnRead \in BOOLEAN
ASSUME RepeatByPath \in BOOLEAN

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
    \* Send side: V(A), V(S) + outbox
    tx_low, tx_high, requeued,
    queued,
    \* Receive window: what the session has read, V(R), and one past
    \* the highest frame held
    read, vr, recv_buf, recv_head, recv_high,
    window_size,
    flow_state,
    link_state, retry_count,
    \* Peer environment
    peer_vs,
    \* Routing configuration (frozen at init)
    our_ids,
    \* Routing in-progress state
    rt_active, rt_path, rt_dst, rt_ns, rt_consumed,
    \* Whether the last frame routed was repeated
    rt_repeated,
    \* Counters
    delivered_count, total_events

vars == <<tx_low, tx_high, requeued,
          queued,
          read, vr, recv_buf, recv_head, recv_high,
          window_size,
          flow_state,
          link_state, retry_count,
          peer_vs, our_ids,
          rt_active, rt_path, rt_dst, rt_ns, rt_consumed, rt_repeated,
          delivered_count, total_events>>

send_vars == <<tx_low, tx_high, requeued>>
recv_vars == <<read, vr, recv_buf, recv_head, recv_high>>
routing_vars == <<rt_active, rt_path, rt_dst, rt_ns, rt_consumed, rt_repeated>>

\* ================================================================
\* Transmit-side helpers
\* ================================================================

TxOutstanding == ModSub(tx_high, tx_low)
TxWindowFull == TxOutstanding = window_size

\* ================================================================
\* Receive-side helpers
\* ================================================================

\* The ring slot of sequence number ns, counted from read.
RxSlotIndex(ns) ==
    (recv_head + ModSub(ns, read)) % window_size

RecvWindowExtent == ModSub(recv_high, read)
RecvWindowEmpty == recv_high = read
RecvHeld == Cardinality({i \in 0..(window_size - 1) : recv_buf[i]})
\* ReceiveWindow::is_full: every slot holds a frame.
RecvWindowFull == RecvHeld = window_size

\* V(R) after the frames in buf: from v, over every frame held, up to
\* hi at most.
RunEnd(buf, v, hi) ==
    LET slot(ns) == (recv_head + ModSub(ns, read)) % window_size
        len == ModSub(hi, v)
        d == CHOOSE d \in 0..len :
                /\ \A e \in 0..(d - 1) : buf[slot(ModAdd(v, e))]
                /\ (d = len \/ ~buf[slot(ModAdd(v, d))])
    IN ModAdd(v, d)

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

\* A path as it may arrive: the hops already repeated come first.
ArrivingPaths ==
    {p \in [1..PathLen -> [id: Ids, h: BOOLEAN]] :
        \A i, j \in 1..PathLen : i < j /\ p[j].h => p[i].h}

\* ================================================================
\* Init
\* ================================================================

\* No link: nothing outstanding, nothing held, nothing queued.
NoLink(ws) ==
    /\ tx_low' = 0 /\ tx_high' = 0 /\ requeued' = FALSE
    /\ queued' = 0
    /\ read' = 0 /\ vr' = 0
    /\ recv_buf' = [i \in 0..(ws - 1) |-> FALSE]
    /\ recv_head' = 0 /\ recv_high' = 0
    /\ flow_state' = "Ready"
    /\ retry_count' = 0
    /\ peer_vs' = 0

Init ==
    /\ window_size = 1
    /\ tx_low = 0 /\ tx_high = 0 /\ requeued = FALSE
    /\ queued = 0
    /\ read = 0 /\ vr = 0
    /\ recv_buf = [i \in 0..0 |-> FALSE]
    /\ recv_head = 0 /\ recv_high = 0
    /\ flow_state = "Ready"
    /\ link_state = "Disconnected"
    /\ retry_count = 0
    /\ peer_vs = 0
    /\ our_ids \in {s \in SUBSET Ids : s # {}}
    /\ rt_active = FALSE
    /\ rt_path = <<>>
    /\ rt_dst = 1
    /\ rt_ns = 0
    /\ rt_consumed = FALSE
    /\ rt_repeated = FALSE
    /\ delivered_count = 0
    /\ total_events = 0

\* ================================================================
\* Establishment
\* ================================================================

\* The link comes up, at the window the XID before it settled.
Establish ==
    /\ ~rt_active
    /\ link_state = "Disconnected"
    /\ total_events < MaxFrames
    /\ \E ws \in 1..MaxWindowSize :
        /\ window_size' = ws
        /\ NoLink(ws)
    /\ link_state' = "Connected"
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<our_ids, routing_vars, delivered_count>>

\* ================================================================
\* Connected-mode actions
\* ================================================================

\* An I frame removes every plain RR queued.
SendData ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ ~IsTxBusy(flow_state)
    /\ ~TxWindowFull
    /\ tx_high' = ModNext(tx_high)
    /\ queued' = queued + 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_low, requeued, recv_vars,
                    window_size, flow_state,
                    link_state, retry_count,
                    peer_vs, our_ids, routing_vars, delivered_count>>

PeerAcks ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    \* An RR that acknowledges nothing new still withdraws the peer's
    \* RNR (SDL C4.4b; state.rs, on_s_kind).
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ tx_low' = nr
        /\ IF requeued /\ nr # tx_high
           THEN queued' = queued + ModSub(tx_high, nr)
           ELSE UNCHANGED queued
    /\ requeued' = FALSE
    /\ flow_state' = ClearTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_high, recv_vars,
                    window_size,
                    link_state, retry_count,
                    peer_vs, our_ids, routing_vars, delivered_count>>

\* RNR takes its N(R) as any S frame does (SDL C4.4b, on_s_frame).
PeerSendsRnr ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ tx_low' = nr
    /\ flow_state' = SetTxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_high, requeued, queued, recv_vars,
                    window_size,
                    link_state, retry_count,
                    peer_vs, our_ids, routing_vars, delivered_count>>

\* take_next: the session reads the frame at read.  V(R) does not move,
\* the frame having been acknowledged when it arrived, unless AckOnRead.
SessionConsumes ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ recv_buf[recv_head]
    /\ recv_buf' = [recv_buf EXCEPT ![recv_head] = FALSE]
    /\ recv_head' = (recv_head + 1) % window_size
    /\ read' = ModNext(read)
    /\ vr' = IF AckOnRead THEN ModNext(read) ELSE vr
    /\ delivered_count' = delivered_count + 1
    /\ flow_state' = ClearRxBusy(flow_state)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<send_vars, queued, recv_high, window_size, link_state, retry_count,
                    peer_vs, our_ids, routing_vars>>

\* ================================================================
\* Outbox actions
\* ================================================================

PushS ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ queued' = queued + 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<send_vars, recv_vars,
                    window_size, flow_state,
                    link_state, retry_count,
                    peer_vs, our_ids, routing_vars, delivered_count>>

\* Drain outbox: link thread takes output frames.
DrainOutbox ==
    /\ ~rt_active
    /\ total_events < MaxFrames
    /\ queued > 0
    /\ queued' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<send_vars, recv_vars,
                    window_size, flow_state,
                    link_state, retry_count,
                    peer_vs, our_ids, routing_vars, delivered_count>>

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
    /\ UNCHANGED <<send_vars, queued, recv_vars,
                    window_size,
                    link_state, retry_count,
                    our_ids, routing_vars, delivered_count>>

PeerSendsFrameAboveWindow ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ ~RecvWindowFull
    /\ LET distance == ModSub(peer_vs, read)
       IN
       /\ distance >= window_size
       /\ distance < Modulus \div 2
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<send_vars, queued, recv_vars,
                    window_size, flow_state,
                    link_state, retry_count,
                    our_ids, routing_vars, delivered_count>>

PeerLosesFrame ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ ~IsRxBusy(flow_state)
    /\ ModSub(ModNext(peer_vs), vr) < Modulus \div 2
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<send_vars, queued, recv_vars,
                    window_size, flow_state,
                    link_state, retry_count,
                    our_ids, routing_vars, delivered_count>>

\* ================================================================
\* Timer recovery
\* ================================================================

\* T1 or T3 runs out in Connected: one enquiry is out (SDL C4.4b,
\* RC <- 1; state.rs, enquire).
T3Expired ==
    /\ ~rt_active
    /\ link_state = "Connected"
    /\ total_events < MaxFrames
    /\ link_state' = "TimerRecovery"
    /\ retry_count' = 1
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<send_vars, queued, recv_vars,
                    window_size, flow_state,
                    peer_vs, our_ids, routing_vars, delivered_count>>

\* T1 in timer recovery: poll again, or give up at N2, and the link,
\* its windows and its queue are gone.
T1Expired ==
    /\ ~rt_active
    /\ link_state = "TimerRecovery"
    /\ total_events < MaxFrames
    /\ IF retry_count >= MaxRetries
       THEN /\ link_state' = "Disconnected"
            /\ NoLink(window_size)
       ELSE /\ retry_count' = retry_count + 1
            /\ UNCHANGED <<link_state, send_vars, queued, recv_vars,
                           flow_state, peer_vs>>
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<window_size, our_ids, routing_vars, delivered_count>>

\* The answer to the enquiry: recovery ends only with nothing left
\* unacknowledged, and otherwise, unless it is RNR, the rest goes again from V(A) (SDL
\* C4.5b; state.rs, on_final_response), or nothing does where it has
\* gone since the enquiry already (urf-knn.68.671).  RNR starts the
\* retry count over (urf-knn.68.670).  An N(R)
\* outside the window is error J and changes nothing.
FinalResponse ==
    /\ ~rt_active
    /\ link_state = "TimerRecovery"
    /\ total_events < MaxFrames
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, tx_low, tx_high)
        /\ tx_low' = nr
        /\ \E is_rnr \in BOOLEAN :
            /\ flow_state' = IF is_rnr THEN SetTxBusy(flow_state)
                             ELSE ClearTxBusy(flow_state)
            /\ requeued' = (is_rnr /\ nr # tx_high)
            /\ IF nr = tx_high
               THEN /\ link_state' = "Connected"
                    /\ retry_count' = 0
                    /\ UNCHANGED queued
               ELSE /\ IF is_rnr
                       THEN UNCHANGED queued
                       ELSE \/ queued' = queued + ModSub(tx_high, nr)
                            \/ UNCHANGED queued
                    /\ retry_count' = IF is_rnr THEN 0 ELSE retry_count
                    /\ UNCHANGED link_state
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<tx_high, recv_vars,
                    window_size,
                    peer_vs, our_ids, routing_vars, delivered_count>>

\* ================================================================
\* XID parameter negotiation
\* ================================================================

\* Connected::on_xid_command on a link with nothing sent, held or
\* waiting to go out: new windows.  The code changes the windows in
\* place whatever is outstanding or held (Windows::resize), which
\* ax25_connected has.  A link in timer recovery answers an XID as one
\* that is up does.
XidNegotiate ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ tx_high = 0 /\ tx_low = 0 /\ read = 0 /\ vr = 0
    /\ RecvWindowEmpty
    /\ queued = 0
    /\ \E new_ws \in 1..MaxWindowSize :
        /\ new_ws # window_size
        /\ window_size' = new_ws
        /\ recv_buf' = [i \in 0..(new_ws - 1) |-> FALSE]
    /\ recv_head' = 0
    /\ recv_high' = 0
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<send_vars, queued, read, vr, flow_state,
                    link_state, retry_count,
                    peer_vs, our_ids, routing_vars, delivered_count>>

\* ================================================================
\* Digipeat routing actions
\* ================================================================

\* A frame from the peer arrives, its path as digipeaters left it.
FrameArrives ==
    /\ ~rt_active
    /\ link_state \in {"Connected", "TimerRecovery"}
    /\ total_events < MaxFrames
    /\ rt_active' = TRUE
    /\ rt_path' \in ArrivingPaths
    /\ rt_dst' \in Ids
    /\ rt_ns' = peer_vs
    /\ peer_vs' = ModNext(peer_vs)
    /\ rt_consumed' = FALSE
    /\ rt_repeated' = FALSE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<send_vars, queued, recv_vars,
                    window_size, flow_state,
                    link_state, retry_count,
                    our_ids, delivered_count>>

ConsumeHop ==
    /\ rt_active
    /\ NextHopIsOurs(rt_path, our_ids)
    /\ LET i == FirstUnrepeated(rt_path)
       IN rt_path' = [rt_path EXCEPT ![i].h = TRUE]
    /\ rt_consumed' = TRUE
    /\ UNCHANGED <<send_vars, queued, recv_vars,
                    window_size, flow_state,
                    link_state, retry_count,
                    peer_vs, our_ids,
                    rt_active, rt_dst, rt_ns, rt_repeated,
                    delivered_count, total_events>>

\* The frame at rt_ns, for us, into the receive window.
Receive ==
    LET slot == RxSlotIndex(rt_ns)
        buf == [recv_buf EXCEPT ![slot] = TRUE]
        high == IF ModSub(ModNext(rt_ns), read) > RecvWindowExtent
                THEN ModNext(rt_ns)
                ELSE recv_high
    IN
    /\ recv_buf' = buf
    /\ recv_high' = high
    /\ vr' = IF AckOnRead THEN vr ELSE RunEnd(buf, vr, high)

FinalizeRouting ==
    /\ rt_active
    /\ CannotConsumeMore(rt_path, our_ids)
    /\ rt_active' = FALSE
    /\ LET for_us == rt_dst \in our_ids /\ RtPathComplete(rt_path)
           repeated_here ==
               IF RepeatByPath
               THEN \E i \in 1..Len(rt_path) : rt_path[i].h /\ rt_path[i].id \in our_ids
               ELSE rt_consumed
       IN
       /\ IF for_us /\ ~IsRxBusy(flow_state) /\ RecvWindowFull
          THEN
             /\ flow_state' = SetRxBusy(flow_state)
             /\ UNCHANGED <<recv_buf, recv_high, vr>>
          ELSE IF for_us /\ ~IsRxBusy(flow_state)
                  /\ ModSub(rt_ns, read) < window_size
                  /\ ~recv_buf[RxSlotIndex(rt_ns)]
          THEN
             /\ Receive
             /\ UNCHANGED flow_state
          ELSE
             /\ UNCHANGED <<recv_buf, recv_high, vr, flow_state>>
       /\ rt_repeated' = (repeated_here /\ ~for_us)
    /\ UNCHANGED <<send_vars, queued, read, recv_head, window_size,
                    link_state, retry_count,
                    peer_vs, our_ids,
                    rt_path, rt_dst, rt_ns, rt_consumed,
                    delivered_count, total_events>>

\* ================================================================
\* Next
\* ================================================================

Next ==
    \/ Establish
    \/ SendData
    \/ PeerAcks
    \/ PeerSendsRnr
    \/ SessionConsumes
    \/ PeerSendsFrameWhileFull
    \/ PeerSendsFrameAboveWindow
    \/ PeerLosesFrame
    \/ PushS
    \/ DrainOutbox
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

TxSendWindowBounded == TxOutstanding <= window_size

RecvWindowBounded == RecvWindowExtent <= window_size

EmptyImpliesClear ==
    RecvWindowEmpty => \A i \in 0..(window_size - 1) : ~recv_buf[i]

RxBusyOnlyWhenFull == IsRxBusy(flow_state) => RecvWindowFull

\* Every slot held is within the extent from the head, and the last of
\* the extent is held.  Asking it of every pair of sequence numbers, as
\* it did, followed from RecvWindowBounded and cost a modulus squared in
\* each state, which at modulus 128 TLC could not get through.
RxNoAliasing ==
    /\ \A i \in 0..(window_size - 1) :
           recv_buf[i] => (i - recv_head + window_size) % window_size < RecvWindowExtent
    /\ RecvWindowExtent > 0 =>
           recv_buf[(recv_head + RecvWindowExtent - 1) % window_size]

\* V(R) acknowledges what has arrived in sequence: every frame from
\* read up to V(R) is held, and the frame at V(R), below high, is the
\* one missing.  What the session has read does not come into it.
AcknowledgesWhatArrived ==
    /\ ModSub(vr, read) <= RecvWindowExtent
    /\ \A d \in 0..(ModSub(vr, read) - 1) : recv_buf[(recv_head + d) % window_size]
    /\ vr # recv_high => ~recv_buf[RxSlotIndex(vr)]


\* A frame is repeated only when this station consumed its hop in it.
RetransmitImpliesDigipeat == rt_repeated => rt_consumed

RetryBounded ==
    link_state = "TimerRecovery" => retry_count <= MaxRetries

SafetyInvariant ==
    /\ TxSendWindowBounded
    /\ RecvWindowBounded
    /\ EmptyImpliesClear
    /\ RxBusyOnlyWhenFull
    /\ RxNoAliasing
    /\ AcknowledgesWhatArrived
    /\ RetransmitImpliesDigipeat
    /\ RetryBounded

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
