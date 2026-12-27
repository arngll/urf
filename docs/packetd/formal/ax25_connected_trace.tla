---- MODULE ax25_connected_trace ----
\* Trace validation of ax25_connected.tla (ukza-831.10): whether the
\* model admits what one end of the code did in a run of the paired
\* property test (protocol/src/ax25/paired, trace_tests.rs), step by
\* step.  tools/tla.sh --traces writes each trace as the module
\* ax25_trace_data, whose Trace is a sequence of observations, and asks
\* TLC for a behavior of the model that matches every one in turn.
\*
\* An observation is the link's state, and, while the link is up,
\* V(S), V(A), V(R), the read cursor, the window, the two busy
\* conditions, the reject exception and the retry count.  Between two,
\* the model may take up to MaxHidden steps the trace cannot see: the
\* peer losing a frame, the session reading.  Then one step, or none,
\* must leave the link as the next observation has it: the code did
\* something the model does in one step, or something that changes
\* nothing the model holds.  The paired test sends no compressed frame,
\* and what the outbox holds is not observed (Unseen, TraceConstraint).
\* Neither end of it has a session, so no disconnect is ever pending.
\*
\* TraceComplete fails exactly when TLC finds the whole trace matched:
\* the trace is accepted when TLC reports it violated, and rejected
\* when the search ends without.  The counts the model keeps to bound
\* its own search, and what it delivered, are left out of the view, so
\* states that differ only in them are one.

EXTENDS ax25_connected, ax25_trace_data

CONSTANT MaxHidden

VARIABLES
    l,          \* the observation matched last
    hidden      \* the steps taken since, none of which shows

trace_vars == <<vars, l, hidden>>

Up(o) == o.link \in {"Connected", "TimerRecovery"}

\* The model's state, after a step, as observation o has the code's.
Shows(o) ==
    /\ link_state' = o.link
    \* An I frame that arrived is the peer's next frame, or one it sent
    \* before; no other event is the peer sending.
    /\ IF "ns" \in DOMAIN o
       THEN peer_vs' = ModNext(o.ns) \/ peer_vs' = peer_vs
       ELSE peer_vs' = peer_vs
    /\ Up(o) =>
         /\ Modulus = o.m
         /\ tx_high' = o.vs
         /\ tx_low' = o.va
         /\ Vr' = o.vr
         /\ recv_read' = o.read
         /\ recv_high' = o.high
         /\ window_size' = o.ws
         /\ IsRxBusy(flow_state') = o.rxb
         /\ IsTxBusy(flow_state') = o.txb
         /\ reject_exception' = o.rej
         /\ retry_count' = o.rc

\* What an observation sees of the model, before a step.
Seen ==
    <<link_state, tx_high, tx_low, Vr, recv_read, recv_high, window_size,
      flow_state, reject_exception, retry_count>>

TraceInit ==
    /\ Init
    /\ l = 1
    /\ hidden = 0
    /\ link_state = Trace[1].link

\* What the code's trace cannot see happen: the peer losing frames, on
\* the way to the next I frame the code hears, whose N(S) says how many;
\* the session reading.  The outbox's own steps, draining it, an RR
\* queued and a poll answered, change nothing a trace shows or any
\* step taken here reads, so they are not taken, and the outbox, with
\* whether a REJ waits in it, is left out of the view.
Unseen ==
    \/ /\ "ns" \in DOMAIN Trace[l + 1]
       /\ peer_vs # Trace[l + 1].ns
       /\ ModSub(Trace[l + 1].ns, peer_vs) < Modulus \div 2
       /\ PeerLosesFrame(FALSE)
    \/ SessionReads

\* Every step but the peer's I frames that the model takes to match an
\* observation.
Other ==
    \/ SendData \/ PeerAcks \/ PeerRej \/ PeerSendsRnr
    \/ SessionConsumes(FALSE)
    \/ T3Expired \/ T1ExpiredConnected \/ T1Expired \/ FinalResponse
    \/ XidNegotiate
    \/ ConnectRequest \/ PeerSabmWhileDisconnected \/ PeerUaWhileAwaiting
    \/ PeerDmWhileAwaiting \/ AwaitingT1Expired \/ HangUpWhileAwaiting
    \/ PeerUaWhileHungUp \/ PeerCommandWhileAwaiting \/ DisconnectRequest
    \/ PeerDiscWhileConnected \/ PeerDmWhileConnected \/ PeerSabmWhileConnected
    \/ PeerSabmeRefused \/ PeerFrmrWhileConnected \/ SessionAsksAgain
    \/ PeerResponseWhileRelease
    \/ HangUpWhileRecalling \/ PeerCommandWhileRelease \/ PeerDiscWhileRelease
    \/ ReleaseT1Expired

\* The step that matches observation o: the peer's frame numbered as the
\* one that arrived, sent for the first time or again, when one did, and
\* any other step otherwise.
Seeable(o) ==
    IF "ns" \in DOMAIN o
    THEN \/ peer_vs = o.ns /\ PeerSendsIFrame(FALSE)
         \/ PeerResendsIFrameNs(FALSE, o.ns)
    ELSE Other

TraceNext ==
    \/ \* A step the code's trace cannot see.
       /\ l < Len(Trace)
       /\ hidden < MaxHidden
       /\ Unseen
       /\ UNCHANGED disconnect_pending
       /\ hidden' = hidden + 1
       /\ UNCHANGED l
    \/ \* The next observation: one step, or none, leaves the link so.
       /\ l < Len(Trace)
       /\ \/ Seeable(Trace[l + 1])
          \/ UNCHANGED vars
       /\ UNCHANGED disconnect_pending
       /\ Shows(Trace[l + 1])
       /\ l' = l + 1
       /\ hidden' = 0

TraceSpec == TraceInit /\ [][TraceNext]_trace_vars

\* The paired test writes no compressed frame: every frame is Normal.
TraceConstraint ==
    /\ \A i \in Slots : recv_pid[i] = "Normal" /\ tx_pid[i] = "Normal"
    /\ decompress_buf = 0
    /\ compression_losses = 0

\* Violated when the whole trace is matched: the trace is accepted.
TraceComplete == l < Len(Trace)

\* Two states that differ only in what bounds the search, what was
\* delivered or what waits in the outbox are one.
TraceView ==
    <<tx_pending, tx_head, tx_low, tx_high,
      recv_read, recv_buf, recv_head, recv_high,
      window_size, flow_state, reject_exception, rejected_at,
      link_state, retry_count, rejects, disconnect_requested, disc_owed,
      reestablishes, acknowledged, recall, peer_vs, peer_va, peer_sent,
      up, l, hidden>>

====
