---- MODULE rose_call ----
\* The ROSE virtual call: one end against a far end that may do
\* anything a far end can, and timers that may run out.
\*
\* Matches protocol/src/rose/state.rs: request, incoming, accept,
\* clear, send, room, on_packet, timer_expired, idle_expired.  The
\* states are Linux's six.  Sequence numbers are naturals here and
\* go on the wire mod 8; the far end sends in order and its
\* acknowledgments name something we sent or the next number, since
\* what does not is answered with a reset, which is modelled as an
\* event of its own.
\*
\* What is checked is safety: the window holds; a piece waits only
\* when the window is full or the far end said stop; the state's
\* timer runs exactly in the states that have one, and the hold-back
\* exactly while an acknowledgment is owed; data goes only in Data
\* Transfer; a closed call has no timer and nothing queued; a reset
\* leaves nothing unacknowledged.
\*
\* To check: tlc -deadlock -config rose_call.cfg rose_call

EXTENDS Integers, FiniteSets

CONSTANTS
    Window,     \* frames unacknowledged at once, 1 to 7
    MaxEvents   \* bound on total events

ASSUME Window >= 1 /\ Window <= 7
ASSUME MaxEvents >= 1

States == {"Ready", "AwaitingCallAccepted", "AwaitingClearConfirmation",
           "DataTransfer", "AwaitingResetConfirmation", "DeferredCallAcceptance"}

VARIABLES
    state,
    vs,             \* V(S): the next to send
    va,             \* V(A): the oldest unacknowledged
    outbox,         \* pieces the window has not taken
    peer_busy,      \* the far end said RNR
    own_busy,       \* we said RNR
    ack_pending,    \* an acknowledgment waits for data to ride on
    timer,          \* the state's timer runs: T1, T2, T3 or the hold-back
    vr,             \* V(R): the next expected from the far end
    peer_vs,        \* the far end has sent 0..peer_vs-1
    events

vars == <<state, vs, va, outbox, peer_busy, own_busy, ack_pending, timer,
          vr, peer_vs, events>>

Hold == vs - va

Init ==
    /\ state \in {"AwaitingCallAccepted", "DataTransfer", "DeferredCallAcceptance"}
    /\ vs = 0 /\ va = 0 /\ outbox = 0
    /\ peer_busy = FALSE /\ own_busy = FALSE /\ ack_pending = FALSE
    /\ timer = (state = "AwaitingCallAccepted")
    /\ vr = 0 /\ peer_vs = 0
    /\ events = 0

Tick == events' = events + 1 /\ events < MaxEvents

\* The call is over.
End ==
    /\ state' = "Ready"
    /\ outbox' = 0 /\ vs' = va /\ ack_pending' = FALSE
    /\ timer' = FALSE /\ peer_busy' = FALSE /\ own_busy' = FALSE

\* Send from the outbox while the window has room (kick), in state
\* `st` with the far end busy or not as `pb`, from `queued` pieces
\* with `hold` unacknowledged; the hold-back stops with data to ride on.
KickIn(st, pb, queued, hold) ==
    IF st = "DataTransfer" /\ ~pb
    THEN LET room == Window - hold IN
         LET n == IF queued < room THEN queued ELSE room IN
         /\ vs' = va + hold + n
         /\ outbox' = queued - n
         /\ ack_pending' = (ack_pending /\ n = 0)
         /\ timer' = (ack_pending /\ n = 0)
    ELSE /\ vs' = va + hold
         /\ outbox' = queued
         /\ UNCHANGED <<ack_pending, timer>>

\* --- the session ---

Accept ==
    /\ state = "DeferredCallAcceptance"
    /\ Tick
    /\ state' = "DataTransfer"
    /\ KickIn("DataTransfer", peer_busy, outbox, Hold)
    /\ UNCHANGED <<va, peer_busy, own_busy, vr, peer_vs>>

Clear ==
    /\ state \in {"AwaitingCallAccepted", "DataTransfer", "AwaitingResetConfirmation", "DeferredCallAcceptance"}
    /\ Tick
    /\ state' = "AwaitingClearConfirmation"
    /\ outbox' = 0 /\ vs' = va /\ ack_pending' = FALSE
    /\ timer' = TRUE
    /\ UNCHANGED <<va, peer_busy, own_busy, vr, peer_vs>>

SessionSend ==
    /\ state \in {"AwaitingCallAccepted", "DataTransfer", "AwaitingResetConfirmation", "DeferredCallAcceptance"}
    /\ Tick
    /\ KickIn(state, peer_busy, outbox + 1, Hold)
    /\ UNCHANGED <<state, va, peer_busy, own_busy, vr, peer_vs>>

Room ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ \E has_room \in BOOLEAN :
        /\ own_busy = has_room
        /\ own_busy' = ~has_room
    /\ ack_pending' = FALSE
    /\ timer' = FALSE
    /\ UNCHANGED <<state, vs, va, outbox, peer_busy, vr, peer_vs>>

\* --- the far end ---

PeerAccept ==
    /\ state = "AwaitingCallAccepted"
    /\ Tick
    /\ state' = "DataTransfer"
    /\ KickIn("DataTransfer", peer_busy, outbox, Hold)
    /\ UNCHANGED <<va, peer_busy, own_busy, vr, peer_vs>>

PeerClear ==
    /\ state # "Ready"
    /\ Tick
    /\ End
    /\ UNCHANGED <<va, vr, peer_vs>>

PeerClearConfirm ==
    /\ state = "AwaitingClearConfirmation"
    /\ Tick
    /\ End
    /\ UNCHANGED <<va, vr, peer_vs>>

\* RR or RNR naming something we sent, or the next number.
PeerAck ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ \E nr \in va..vs, busy \in BOOLEAN :
        /\ va' = nr
        /\ peer_busy' = busy
        /\ IF ~busy
           THEN LET room == Window - (vs - nr) IN
                LET n == IF outbox < room THEN outbox ELSE room IN
                /\ vs' = vs + n
                /\ outbox' = outbox - n
                /\ ack_pending' = (ack_pending /\ n = 0)
                /\ timer' = (ack_pending /\ n = 0)
           ELSE UNCHANGED <<vs, outbox, ack_pending, timer>>
    /\ UNCHANGED <<state, own_busy, vr, peer_vs>>

\* The far end's next frame, in order, with an acknowledgment on it.
PeerData ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ peer_vs' = peer_vs + 1
    /\ vr' = vr + 1
    /\ \E nr \in va..vs : va' = nr
    /\ peer_busy' = FALSE
    \* The window full is acknowledged now, else on the hold-back.
    /\ LET owed == (vr' - vr) IN
       IF owed >= Window
       THEN ack_pending' = FALSE /\ timer' = FALSE
       ELSE ack_pending' = TRUE /\ timer' = TRUE
    /\ LET room == Window - (vs - va') IN
       LET n == IF outbox < room THEN outbox ELSE room IN
       /\ vs' = vs + n
       /\ outbox' = outbox - n
    /\ UNCHANGED <<state, own_busy>>

\* An N(R) that acknowledges nothing: our reset, T2.
BadNr ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ state' = "AwaitingResetConfirmation"
    /\ outbox' = outbox + Hold /\ vs' = va
    /\ ack_pending' = FALSE /\ peer_busy' = FALSE /\ own_busy' = FALSE
    /\ timer' = TRUE
    /\ UNCHANGED <<va, vr, peer_vs>>

\* The far end's reset while we are in Data Transfer: confirmed,
\* everything unacknowledged goes again, at once as far as the
\* window allows.
PeerReset ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ LET queued == outbox + Hold IN
       LET n == IF queued < Window THEN queued ELSE Window IN
       /\ vs' = va + n
       /\ outbox' = queued - n
    /\ ack_pending' = FALSE /\ peer_busy' = FALSE /\ own_busy' = FALSE
    /\ timer' = FALSE
    /\ UNCHANGED <<state, va, vr, peer_vs>>

\* Our reset is confirmed, or the far end resets too: Data Transfer,
\* and what waited goes.
PeerResetConfirm ==
    /\ state = "AwaitingResetConfirmation"
    /\ Tick
    /\ state' = "DataTransfer"
    /\ LET n == IF outbox < Window THEN outbox ELSE Window IN
       /\ vs' = va + n
       /\ outbox' = outbox - n
    /\ ack_pending' = FALSE
    /\ timer' = FALSE
    /\ UNCHANGED <<va, peer_busy, own_busy, vr, peer_vs>>

\* --- the timers ---

\* T1 or T2: cleared.  T3: gone.  The hold-back: the acknowledgment goes.
TimerExpired ==
    /\ timer
    /\ Tick
    /\ CASE state \in {"AwaitingCallAccepted", "AwaitingResetConfirmation"} ->
            /\ state' = "AwaitingClearConfirmation"
            /\ outbox' = 0 /\ vs' = va /\ ack_pending' = FALSE
            /\ timer' = TRUE
            /\ UNCHANGED <<va, peer_busy, own_busy, vr, peer_vs>>
         [] state = "AwaitingClearConfirmation" ->
            /\ End
            /\ UNCHANGED <<va, vr, peer_vs>>
         [] state = "DataTransfer" ->
            /\ ack_pending' = FALSE
            /\ timer' = FALSE
            /\ UNCHANGED <<state, vs, va, outbox, peer_busy, own_busy, vr, peer_vs>>

Next ==
    \/ Accept
    \/ Clear
    \/ SessionSend
    \/ Room
    \/ PeerAccept
    \/ PeerClear
    \/ PeerClearConfirm
    \/ PeerAck
    \/ PeerData
    \/ BadNr
    \/ PeerReset
    \/ PeerResetConfirm
    \/ TimerExpired

Spec == Init /\ [][Next]_vars

\* --- what must hold ---

TypeOK ==
    /\ state \in States
    /\ vs \in Nat /\ va \in Nat /\ va <= vs
    /\ outbox \in Nat
    /\ vr \in Nat /\ peer_vs \in Nat /\ vr = peer_vs
    /\ peer_busy \in BOOLEAN /\ own_busy \in BOOLEAN
    /\ ack_pending \in BOOLEAN /\ timer \in BOOLEAN

WindowHolds == Hold <= Window

\* Data goes only in Data Transfer.
DataOnlyInTransfer == state # "DataTransfer" => Hold = 0

\* A piece waits only when the window is full or the far end is busy.
QueueOnlyWhenBlocked ==
    (state = "DataTransfer" /\ outbox > 0) => (Hold = Window \/ peer_busy)

\* The state's timer runs in the waiting states, never in Ready or
\* Deferred, and in Data Transfer exactly while an acknowledgment is owed.
TimerFitsState ==
    /\ state \in {"AwaitingCallAccepted", "AwaitingClearConfirmation", "AwaitingResetConfirmation"} => timer
    /\ state \in {"Ready", "DeferredCallAcceptance"} => ~timer
    /\ state = "DataTransfer" => (timer = ack_pending)

ClosedIsFinal == state = "Ready" => (outbox = 0 /\ Hold = 0 /\ ~timer)

SafetyInvariant ==
    /\ TypeOK
    /\ WindowHolds
    /\ DataOnlyInTransfer
    /\ QueueOnlyWhenBlocked
    /\ TimerFitsState
    /\ ClosedIsFinal

====
