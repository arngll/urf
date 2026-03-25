---- MODULE ax25_connected ----
\* AX.25 connected-mode state machine with send/receive sides.
\*
\* Models the Connected state for a single link with both the send
\* side (pending_iframes, V(S), V(A), acknowledge_up_to) and the
\* receive side (ReceiveWindow, V(R), own_busy, SREJ/REJ).
\*
\* Peers are modeled as a single sender (their V(S)) and a single
\* receiver (their acknowledgment N(R)).  The channel between them
\* can lose or reorder frames.
\*
\* To check: tlc -config ax25-connected.cfg ax25_connected

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Modulus,        \* Sequence number modulus (8 or 128)
    WindowSize,     \* k: max outstanding frames
    MaxFrames       \* Bound on total events (for finite model)

ASSUME WindowSize \in 1..(Modulus - 1)
ASSUME Modulus \in {8, 128}

\* ================================================================
\* Modular arithmetic helpers
\* ================================================================

ModAdd(a, b) == (a + b) % Modulus
ModNext(a) == ModAdd(a, 1)
ModSub(a, b) == (a - b + Modulus) % Modulus

\* Is x in the half-open interval [lo, hi) modular?
\* When lo == hi the interval is empty.
ModInRange(x, lo, hi) ==
    LET d_x  == ModSub(x, lo)
        d_hi == ModSub(hi, lo)
    IN  d_hi > 0 /\ d_x < d_hi

\* Is nr in [va, vs] (inclusive on both ends, modular)?
\* This is the N(R) validity check from the spec.
NrInWindow(nr, va_val, vs_val) ==
    LET d_nr == ModSub(nr, va_val)
        d_vs == ModSub(vs_val, va_val)
    IN  d_nr <= d_vs

\* ================================================================
\* Variables
\* ================================================================

VARIABLES
    \* --- Our send side ---
    vs,                 \* V(S): next sequence to assign
    va,                 \* V(A): oldest unacknowledged
    pending,            \* Sequence of pending frame N(S) values
    peer_busy,          \* Peer sent RNR

    \* --- Our receive side ---
    vr,                 \* V(R): next expected (== recv_window.low)
    recv_buf,           \* Function [0..WindowSize-1] -> BOOLEAN
    recv_head,          \* Ring buffer head index
    recv_high,          \* One past highest received
    own_busy,           \* We sent RNR (window full)
    reject_exception,   \* We sent REJ (awaiting retransmit)

    \* --- Peer's send side (environment model) ---
    peer_vs,            \* Peer's next N(S) to send
    peer_va,            \* Peer's V(A) (tracks our acks)

    \* --- Observables ---
    delivered,          \* Frames delivered to session
    total_events        \* Bounding counter

vars == <<vs, va, pending, peer_busy,
          vr, recv_buf, recv_head, recv_high, own_busy, reject_exception,
          peer_vs, peer_va,
          delivered, total_events>>

\* ================================================================
\* Receive window helpers
\* ================================================================

SlotIndex(ns) ==
    (recv_head + ModSub(ns, vr)) % WindowSize

RecvWindowExtent == ModSub(recv_high, vr)

RecvWindowFull == RecvWindowExtent = WindowSize

RecvWindowEmpty == recv_high = vr

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ vs = 0
    /\ va = 0
    /\ pending = <<>>
    /\ peer_busy = FALSE
    /\ vr = 0
    /\ recv_buf = [i \in 0..(WindowSize - 1) |-> FALSE]
    /\ recv_head = 0
    /\ recv_high = 0
    /\ own_busy = FALSE
    /\ reject_exception = FALSE
    /\ peer_vs = 0
    /\ peer_va = 0
    /\ delivered = 0
    /\ total_events = 0

\* ================================================================
\* Send side actions
\* ================================================================

\* We send an I-frame: assign N(S) = vs, advance vs.
\* Models on_data_request.
SendData ==
    /\ total_events < MaxFrames
    /\ ~peer_busy
    /\ ModSub(vs, va) < WindowSize   \* Send window not full
    /\ pending' = Append(pending, vs)
    /\ vs' = ModNext(vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<va, peer_busy,
                    vr, recv_buf, recv_head, recv_high, own_busy,
                    reject_exception, peer_vs, peer_va, delivered>>

\* Peer acknowledges our frames: sends RR with N(R).
\* Models receiving an S-frame RR with valid N(R).
\* This exercises acknowledge_up_to.
PeerAcks ==
    /\ total_events < MaxFrames
    /\ Len(pending) > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, va, vs)
        /\ nr # va                     \* Actually acks something
        \* --- acknowledge_up_to logic (matching Rust code) ---
        /\ LET \* Drain loop: advance va while front.ns == va and va != nr
               \* This models the while loop in acknowledge_up_to.
               \* After the loop, va is set to nr unconditionally.
               new_va == nr             \* THE BUG: unconditional va = nr
           IN
           \* Remove drained frames from pending.
           /\ pending' = SelectSeq(pending,
                LAMBDA s : ~ModInRange(s, va, nr))
           /\ va' = new_va
        /\ peer_busy' = FALSE
        /\ total_events' = total_events + 1
        /\ UNCHANGED <<vs, vr, recv_buf, recv_head, recv_high,
                        own_busy, reject_exception, peer_vs, peer_va,
                        delivered>>

\* Peer sends RNR — flow control.
PeerSendsRnr ==
    /\ total_events < MaxFrames
    /\ peer_busy' = TRUE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending,
                    vr, recv_buf, recv_head, recv_high, own_busy,
                    reject_exception, peer_vs, peer_va, delivered>>

\* ================================================================
\* Receive side actions
\* ================================================================

\* Peer sends I-frame with N(S) = peer_vs.
\* Models on_i_frame receive path (insert into window).
PeerSendsFrame ==
    /\ total_events < MaxFrames
    /\ ~own_busy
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
       \* Set own_busy if window became full.
       /\ own_busy' = IF ModSub(
              (IF ModSub(ModNext(ns), vr) > ModSub(recv_high, vr)
               THEN ModNext(ns) ELSE recv_high),
              vr) = WindowSize
            THEN TRUE
            ELSE own_busy
       /\ reject_exception' =
            IF distance > 0 /\ ~reject_exception
            THEN TRUE    \* Gap detected, REJ sent
            ELSE reject_exception
       /\ total_events' = total_events + 1
       /\ UNCHANGED <<vs, va, pending, peer_busy,
                       vr, recv_head, peer_va, delivered>>

\* Peer sends an out-of-order I-frame (skipping one).
\* Models packet loss: peer_vs advances by 2 (gap of 1).
PeerLosesFrame ==
    /\ total_events < MaxFrames
    /\ ~own_busy
    /\ ModSub(ModNext(peer_vs), vr) < WindowSize  \* ns+1 still in window
    /\ peer_vs' = ModNext(peer_vs)   \* Skip one sequence number
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending, peer_busy,
                    vr, recv_buf, recv_head, recv_high, own_busy,
                    reject_exception, peer_va, delivered>>

\* Session consumes data from the window head (take_data).
\* Advances vr, clears own_busy if space opens.
SessionConsumes ==
    /\ recv_buf[recv_head] = TRUE
    /\ recv_buf' = [recv_buf EXCEPT ![recv_head] = FALSE]
    /\ recv_head' = (recv_head + 1) % WindowSize
    /\ vr' = ModNext(vr)
    /\ delivered' = delivered + 1
    \* Advance peer_va to track our consumption (peer sees our RR).
    /\ peer_va' = ModNext(vr)
    \* Clear own_busy if window is no longer full after consumption.
    /\ own_busy' =
        IF own_busy
        THEN LET new_extent == ModSub(recv_high, ModNext(vr))
             IN  IF new_extent < WindowSize THEN FALSE ELSE TRUE
        ELSE FALSE
    \* Clear reject_exception when gap is filled (simplified).
    /\ reject_exception' =
        IF recv_buf[(recv_head + 1) % WindowSize] = TRUE
        THEN FALSE  \* Next slot also filled, gap resolved
        ELSE reject_exception
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending, peer_busy,
                    recv_high, peer_vs>>

\* ================================================================
\* Combined next-state relation
\* ================================================================

Next ==
    \/ SendData
    \/ PeerAcks
    \/ PeerSendsRnr
    \/ PeerSendsFrame
    \/ PeerLosesFrame
    \/ SessionConsumes

\* ================================================================
\* Safety invariants
\* ================================================================

\* Type invariant: all variables in expected ranges.
TypeOK ==
    /\ vs \in 0..(Modulus - 1)
    /\ va \in 0..(Modulus - 1)
    /\ vr \in 0..(Modulus - 1)
    /\ recv_high \in 0..(Modulus - 1)
    /\ recv_head \in 0..(WindowSize - 1)
    /\ own_busy \in BOOLEAN
    /\ peer_busy \in BOOLEAN
    /\ reject_exception \in BOOLEAN
    /\ peer_vs \in 0..(Modulus - 1)
    /\ peer_va \in 0..(Modulus - 1)

\* V(A) never exceeds V(S): the number of outstanding frames
\* is always <= WindowSize.
SendWindowBounded ==
    ModSub(vs, va) <= WindowSize

\* The pending queue is consistent with V(A) and V(S):
\* every pending frame has N(S) in [V(A), V(S)).
PendingInWindow ==
    \A i \in 1..Len(pending) :
        ModInRange(pending[i], va, vs)

\* V(A) never jumps past a pending frame.
\* THIS IS THE PROPERTY THAT CATCHES THE acknowledge_up_to BUG.
\* If there are pending frames, the oldest must have N(S) == V(A).
\* If V(A) jumped past it, this invariant is violated.
AckConsistentWithPending ==
    Len(pending) > 0 => pending[1] = va

\* Receive window extent never exceeds capacity.
RecvWindowBounded ==
    RecvWindowExtent <= WindowSize

\* Empty window has no occupied slots.
EmptyImpliesClear ==
    RecvWindowEmpty =>
        \A i \in 0..(WindowSize - 1) : recv_buf[i] = FALSE

\* own_busy only when window is at capacity.
BusyOnlyWhenFull ==
    own_busy => RecvWindowExtent >= WindowSize

\* No slot aliasing: occupied slots have distinct sequence numbers.
\* (Guaranteed by the SlotIndex formula, verified here.)
NoAliasing ==
    \A ns1, ns2 \in 0..(Modulus - 1) :
        /\ ModInRange(ns1, vr, recv_high)
        /\ ModInRange(ns2, vr, recv_high)
        /\ ns1 # ns2
        /\ recv_buf[SlotIndex(ns1)]
        /\ recv_buf[SlotIndex(ns2)]
        => SlotIndex(ns1) # SlotIndex(ns2)

\* Combined safety invariant.
SafetyInvariant ==
    /\ TypeOK
    /\ SendWindowBounded
    /\ PendingInWindow
    /\ AckConsistentWithPending
    /\ RecvWindowBounded
    /\ EmptyImpliesClear
    /\ BusyOnlyWhenFull
    /\ NoAliasing

\* ================================================================
\* Liveness properties
\* ================================================================

\* If a frame is at the window head, it is eventually delivered.
\* Requires weak fairness on SessionConsumes.
EventualDelivery ==
    [](recv_buf[recv_head] => <>(delivered > 0))

\* ================================================================
\* Specification
\* ================================================================

Spec == Init /\ [][Next]_vars /\ WF_vars(SessionConsumes)

====
