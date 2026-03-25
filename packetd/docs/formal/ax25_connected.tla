---- MODULE ax25_connected ----
\* AX.25 connected-mode state machine with send/receive sides.
\*
\* Models the Connected state for a single link with both the send
\* side (pending count, V(S), V(A), acknowledge_up_to) and the
\* receive side (ReceiveWindow, V(R), own_busy, SREJ/REJ).
\*
\* The pending queue is modeled as a count, not a sequence of N(S)
\* values.  N(S) for entry i is va + i (mod Modulus).  This matches
\* the Rust code where PendingIframe has no ns field — contiguity
\* is structural.
\*
\* To check: tlc -deadlock -config ax25_connected.cfg ax25_connected

EXTENDS Integers, FiniteSets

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
ModInRange(x, lo, hi) ==
    LET d_x  == ModSub(x, lo)
        d_hi == ModSub(hi, lo)
    IN  d_hi > 0 /\ d_x < d_hi

\* Is nr in [va, vs] (inclusive, modular)?  N(R) validity check.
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
    pending_count,      \* Number of pending (unacked) frames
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

vars == <<vs, va, pending_count, peer_busy,
          vr, recv_buf, recv_head, recv_high, own_busy, reject_exception,
          peer_vs, peer_va,
          delivered, total_events>>

\* ================================================================
\* Helpers
\* ================================================================

\* N(S) for pending frame at index i (derived from position + V(A)).
PendingNs(i) == ModAdd(va, i)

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
    /\ pending_count = 0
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
    /\ pending_count' = pending_count + 1
    /\ vs' = ModNext(vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<va, peer_busy,
                    vr, recv_buf, recv_head, recv_high, own_busy,
                    reject_exception, peer_vs, peer_va, delivered>>

\* Peer acknowledges our frames: sends RR with N(R).
\* Models acknowledge_up_to: drain count = nr.distance_from(va),
\* capped at pending_count.  Matches the Rust code exactly:
\*   let count = nr.distance_from(self.va) as usize;
\*   let drain = count.min(self.pending_iframes.len());
\*   self.pending_iframes.drain(..drain);
\*   self.va = nr;
PeerAcks ==
    /\ total_events < MaxFrames
    /\ pending_count > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, va, vs)
        /\ nr # va                     \* Actually acks something
        /\ LET count == ModSub(nr, va)
               drain == IF count < pending_count THEN count
                        ELSE pending_count
           IN
           /\ pending_count' = pending_count - drain
           /\ va' = nr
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
    /\ UNCHANGED <<vs, va, pending_count,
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
            THEN TRUE
            ELSE reject_exception
       /\ total_events' = total_events + 1
       /\ UNCHANGED <<vs, va, pending_count, peer_busy,
                       vr, recv_head, peer_va, delivered>>

\* Peer's frame is lost (models packet loss).
PeerLosesFrame ==
    /\ total_events < MaxFrames
    /\ ~own_busy
    /\ ModSub(ModNext(peer_vs), vr) < WindowSize
    /\ peer_vs' = ModNext(peer_vs)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count, peer_busy,
                    vr, recv_buf, recv_head, recv_high, own_busy,
                    reject_exception, peer_va, delivered>>

\* Session consumes data from the window head (take_data).
SessionConsumes ==
    /\ recv_buf[recv_head] = TRUE
    /\ recv_buf' = [recv_buf EXCEPT ![recv_head] = FALSE]
    /\ recv_head' = (recv_head + 1) % WindowSize
    /\ vr' = ModNext(vr)
    /\ delivered' = delivered + 1
    /\ peer_va' = ModNext(vr)
    /\ own_busy' =
        IF own_busy
        THEN LET new_extent == ModSub(recv_high, ModNext(vr))
             IN  IF new_extent < WindowSize THEN FALSE ELSE TRUE
        ELSE FALSE
    /\ reject_exception' =
        IF recv_buf[(recv_head + 1) % WindowSize] = TRUE
        THEN FALSE
        ELSE reject_exception
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count, peer_busy,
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

TypeOK ==
    /\ vs \in 0..(Modulus - 1)
    /\ va \in 0..(Modulus - 1)
    /\ pending_count \in 0..WindowSize
    /\ vr \in 0..(Modulus - 1)
    /\ recv_high \in 0..(Modulus - 1)
    /\ recv_head \in 0..(WindowSize - 1)
    /\ own_busy \in BOOLEAN
    /\ peer_busy \in BOOLEAN
    /\ reject_exception \in BOOLEAN
    /\ peer_vs \in 0..(Modulus - 1)
    /\ peer_va \in 0..(Modulus - 1)

\* V(S) - V(A) == pending_count (structural contiguity).
\* This is the key invariant: the pending count exactly matches
\* the distance between va and vs.
PendingCountMatchesWindow ==
    ModSub(vs, va) = pending_count

\* Send window never exceeds capacity.
SendWindowBounded ==
    ModSub(vs, va) <= WindowSize

\* Receive window extent never exceeds capacity.
RecvWindowBounded ==
    RecvWindowExtent <= WindowSize

\* Empty receive window has no occupied slots.
EmptyImpliesClear ==
    RecvWindowEmpty =>
        \A i \in 0..(WindowSize - 1) : recv_buf[i] = FALSE

\* own_busy only when window is at capacity.
BusyOnlyWhenFull ==
    own_busy => RecvWindowExtent >= WindowSize

\* No slot aliasing in the receive window.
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
    /\ BusyOnlyWhenFull
    /\ NoAliasing

\* ================================================================
\* Liveness
\* ================================================================

EventualDelivery ==
    [](recv_buf[recv_head] => <>(delivered > 0))

\* ================================================================
\* Specification
\* ================================================================

Spec == Init /\ [][Next]_vars /\ WF_vars(SessionConsumes)

====
