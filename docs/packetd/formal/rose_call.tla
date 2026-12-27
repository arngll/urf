---- MODULE rose_call ----
\* The ROSE virtual call: one end against a far end that may do
\* anything a far end can, and timers that may run out.
\*
\* Matches protocol/src/rose/state.rs: request, incoming, accept,
\* clear, goodbye, send, room, on_packet, timer_expired, idle_expired,
\* goodbye_expired, redirect.
\* The states are Linux's six.  Sequence numbers are naturals
\* here and go on the wire mod 8; the far end's frames are in order and
\* its acknowledgments name something we sent or the next number,
\* since what does not is answered with a reset, each modeled
\* as an event of its own.
\*
\* What is checked is safety: the window holds; a piece waits
\* only when the window is full or the far end said stop; the
\* state's timer runs exactly in the states that have one, and
\* the hold-back exactly while an acknowledgment is owed; the idle
\* timer runs exactly in Data Transfer when the operator set one;
\* data goes only in Data Transfer; a closed call has no timer
\* and nothing queued; what the session wrote is acknowledged, out,
\* queued or discarded by a reset; and what the session wrote
\* before its goodbye is never added to: what the CLEAR REQUEST the
\* goodbye waits on waits for never grows.  A far end that stays RNR or
\* says nothing acknowledges none of it, so the goodbye has a timer of
\* its own, which runs exactly while the goodbye waits and clears the
\* call when it runs out.  The model has no clock, so a timer started
\* again looks like one left running: PeerAccept, and an acknowledgment
\* of something, start it again (GoodbyeTimerAt), and how long it runs,
\* 180 seconds, is checked by the code's tests alone.  Requeue is the call's
\* resend-after-reset option (urf-ln5.24.21).  Without it, as X.25
\* 4.4.3 has it and rose_call.cfg checks, a reset discards everything
\* that was out (ResetDiscardsWhatWasOut), and rose_call_unrequeued.cfg
\* shows ResetLosesNothing fails.  With it (rose_call_resend.cfg) a reset
\* sends again what was unacknowledged and loses nothing, but for what a
\* far end's reset refusing the packet itself (diagnostic 33, 38 or 39)
\* discards (ResetLosesNothing).  Message boundaries are not modeled:
\* the code also discards the rest of a message a reset cut.
\*
\* What a reset cannot promise is that nothing is repeated.  A piece
\* the far end took and had not yet acknowledged when the reset came
\* is unacknowledged here, so it goes again from zero, and the far end,
\* its V(R) zeroed too, takes it a second time.  X.25 lets a reset lose
\* data in transit; Linux's rose_requeue_frames, which the code
\* follows with Requeue, trades that loss for this repeat, and nothing in PLP tells
\* the two apart.  It is X.25's limit and is not checked here: this
\* model has one end, and what the far end passed up is not in it.
\*
\* The goodbye's own clear is an action of its own here, where the
\* code sends it in the same step as the acknowledgment that empties
\* the window (the tail of on_packet).  So the model admits one state
\* the code passes straight through, a goodbye waiting on nothing,
\* which costs the safety questions nothing.
\*
\* Two things end a call from outside it: its neighbor's link going
\* down, and the neighbor restarting its interface, which clears every
\* call on it as X.25 has a restart do.  Both are Lost, in any state
\* but Ready.  A call not yet accepted with an alternative route left
\* is not lost but redirected (src/rose.rs call_lost,
\* redirect_to_next; ukza-831.96.73, .76): it stays in Awaiting Call
\* Accepted with T1 started again, which changes nothing the model
\* holds, so Lost is the case with none left.  What they do to the node's other calls and its switched
\* ones is rose_transit.tla's.
\*
\* To check: tlc -deadlock -config rose_call.cfg rose_call

EXTENDS Integers, FiniteSets

CONSTANTS
    Window,     \* frames unacknowledged at once, 1 to 7
    MaxEvents,  \* bound on total events
    MaxRejects, \* REJs in a row with nothing acknowledged before a reset
    Requeue,    \* resend-after-reset: whether a reset sends again what was unacknowledged
    IdleTimeout \* whether the operator set an idle timeout

ASSUME Window >= 1 /\ Window <= 7
ASSUME MaxEvents >= 1
ASSUME MaxRejects >= 1
ASSUME Requeue \in BOOLEAN
ASSUME IdleTimeout \in BOOLEAN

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
    goodbye,        \* the session has said goodbye and the clear waits
    goodbye_timer,  \* the timer that bounds the goodbye's wait runs
    timer,          \* the state's timer runs: T1, T2, T3 or the hold-back
    rejects,        \* REJ-driven resends in a row with nothing acknowledged since
    vr,             \* V(R): the next expected from the far end
    vl,             \* V(L): the last N(R) we sent
    written,        \* pieces the session has written, a ghost
    idle,           \* the idle timer runs
    lost,           \* pieces resets discarded, a ghost
    refused,        \* of those, pieces far-end resets refusing the packet discarded
    resets,         \* resets so far, a ghost
    events

vars == <<state, vs, va, outbox, peer_busy, own_busy, ack_pending, timer,
          rejects, goodbye, goodbye_timer, vr, vl, written, idle, lost, refused, resets, events>>

Hold == vs - va


\* Where a goodbye waits on what the session wrote.
WaitingStates ==
    {"AwaitingCallAccepted", "DataTransfer", "AwaitingResetConfirmation"}
\* What the far end has yet to acknowledge, queued and sent alike.
Owed == outbox + Hold

\* The goodbye's timer once the far end has acknowledged up to `nr`:
\* started again when that acknowledges something and a goodbye waits,
\* and otherwise as it was.
GoodbyeTimerAt(nr) == IF nr > va THEN goodbye ELSE goodbye_timer

\* What a reset puts back of `n` unacknowledged: all of it, or with
\* Requeue FALSE none.
Requeued(n) == IF Requeue THEN n ELSE 0

\* A reset of ours, or one for a REJ past the bound, with `n`
\* unacknowledged: what it puts back is not lost.
OurReset(n) ==
    /\ lost' = lost + n - Requeued(n)
    /\ resets' = resets + 1
    /\ UNCHANGED refused

Init ==
    /\ state \in {"AwaitingCallAccepted", "DataTransfer", "DeferredCallAcceptance"}
    /\ vs = 0 /\ va = 0 /\ outbox = 0
    /\ peer_busy = FALSE /\ own_busy = FALSE /\ ack_pending = FALSE
    /\ timer = (state = "AwaitingCallAccepted")
    /\ goodbye = FALSE /\ goodbye_timer = FALSE
    /\ rejects = 0
    /\ vr = 0 /\ vl = 0
    /\ written = 0
    /\ idle = (IdleTimeout /\ state = "DataTransfer")
    /\ lost = 0 /\ refused = 0 /\ resets = 0
    /\ events = 0

Tick == events' = events + 1 /\ events < MaxEvents

\* The call is over: nothing queued or out, no timer (end); the flags
\* are left as they were.
End ==
    /\ state' = "Ready"
    /\ outbox' = 0 /\ vs' = va
    /\ timer' = FALSE
    /\ goodbye' = FALSE /\ goodbye_timer' = FALSE
    /\ UNCHANGED <<ack_pending, peer_busy, own_busy>>
    /\ idle' = FALSE

\* CLEAR REQUEST goes, T3 runs, and what is queued is dropped
\* (clear_now); the flags are left as they were.
Clearing ==
    /\ state' = "AwaitingClearConfirmation"
    /\ outbox' = 0 /\ vs' = va
    /\ timer' = TRUE
    /\ goodbye' = FALSE /\ goodbye_timer' = FALSE
    /\ UNCHANGED <<va, peer_busy, own_busy, ack_pending, vr, vl>>

\* Send from the outbox while the window has room (kick), in state
\* `st` with the far end busy or not as `pb`, from `queued` pieces
\* with `hold` unacknowledged; the hold-back stops with data to ride
\* on, and what goes says V(R), which is then V(L).
KickIn(st, pb, queued, hold) ==
    IF st = "DataTransfer" /\ ~pb
    THEN LET room == Window - hold IN
         LET n == IF queued < room THEN queued ELSE room IN
         /\ vs' = va + hold + n
         /\ outbox' = queued - n
         /\ ack_pending' = (ack_pending /\ n = 0)
         /\ timer' = (ack_pending /\ n = 0)
         /\ vl' = IF n > 0 THEN vr ELSE vl
    ELSE /\ vs' = va + hold
         /\ outbox' = queued
         /\ UNCHANGED <<ack_pending, timer, vl>>

\* --- the session ---

Accept ==
    /\ state = "DeferredCallAcceptance"
    /\ Tick
    /\ state' = "DataTransfer"
    /\ KickIn("DataTransfer", peer_busy, outbox, Hold)
    /\ UNCHANGED <<va, peer_busy, own_busy, goodbye, goodbye_timer, vr>>
    /\ UNCHANGED rejects
    /\ idle' = IdleTimeout

Clear ==
    /\ state \in {"AwaitingCallAccepted", "DataTransfer", "AwaitingResetConfirmation", "DeferredCallAcceptance"}
    /\ Tick
    /\ Clearing
    /\ UNCHANGED rejects
    /\ idle' = FALSE

\* The session's goodbye: the clear waits on what it wrote, before the
\* call is accepted as after, and goes at once when the far end owes
\* nothing.  The goodbye's timer starts with the wait, and bounds it
\* with T1 before CALL ACCEPTED.  A goodbye given again while one waits
\* leaves the timer alone, and is no step here.
Goodbye ==
    /\ ~goodbye
    /\ state \in {"AwaitingCallAccepted", "DataTransfer", "AwaitingResetConfirmation", "DeferredCallAcceptance"}
    /\ Tick
    /\ IF state \in WaitingStates /\ Owed > 0
       THEN /\ goodbye' = TRUE /\ goodbye_timer' = TRUE
            /\ UNCHANGED <<state, vs, va, outbox, peer_busy, own_busy,
                           ack_pending, timer, vr, vl, idle>>
       ELSE Clearing /\ idle' = FALSE
    /\ UNCHANGED rejects

\* The far end has acknowledged what the goodbye waited on.  In
\* Awaiting Reset Confirmation only with Requeue FALSE: a requeue keeps
\* something owed there throughout.
GoodbyeClears ==
    /\ goodbye
    /\ state \in {"DataTransfer", "AwaitingResetConfirmation"}
    /\ Owed = 0
    /\ Tick
    /\ Clearing
    /\ UNCHANGED rejects
    /\ idle' = FALSE

SessionSend ==
    /\ ~goodbye
    /\ state \in {"AwaitingCallAccepted", "DataTransfer", "AwaitingResetConfirmation", "DeferredCallAcceptance"}
    /\ Tick
    /\ KickIn(state, peer_busy, outbox + 1, Hold)
    /\ written' = written + 1
    /\ UNCHANGED <<state, va, peer_busy, own_busy, goodbye, goodbye_timer, vr>>
    /\ UNCHANGED rejects
    /\ UNCHANGED idle

Room ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ \E has_room \in BOOLEAN :
        /\ own_busy = has_room
        /\ own_busy' = ~has_room
    /\ ack_pending' = FALSE
    /\ timer' = FALSE
    /\ vl' = vr
    /\ UNCHANGED <<state, vs, va, outbox, peer_busy, goodbye, goodbye_timer, vr>>
    /\ UNCHANGED rejects
    /\ UNCHANGED idle

\* --- the far end ---

\* CALL ACCEPTED acknowledges the CALL REQUEST, so a goodbye that waits
\* has its timer started again.
PeerAccept ==
    /\ state = "AwaitingCallAccepted"
    /\ Tick
    /\ state' = "DataTransfer"
    /\ KickIn("DataTransfer", peer_busy, outbox, Hold)
    /\ UNCHANGED <<va, peer_busy, own_busy, goodbye, vr>>
    /\ goodbye_timer' = goodbye
    /\ UNCHANGED rejects
    /\ idle' = IdleTimeout

PeerClear ==
    /\ state # "Ready"
    /\ Tick
    /\ End
    /\ UNCHANGED <<va, vr, vl>>
    /\ UNCHANGED rejects

PeerClearConfirm ==
    /\ state = "AwaitingClearConfirmation"
    /\ Tick
    /\ End
    /\ UNCHANGED <<va, vr, vl>>
    /\ UNCHANGED rejects

\* RR or RNR naming something we sent, or the next number.
PeerAck ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ \E nr \in va..vs, busy \in BOOLEAN :
        /\ va' = nr
        /\ goodbye_timer' = GoodbyeTimerAt(nr)
        /\ rejects' = IF nr > va THEN 0 ELSE rejects
        /\ peer_busy' = busy
        /\ IF ~busy
           THEN LET room == Window - (vs - nr) IN
                LET n == IF outbox < room THEN outbox ELSE room IN
                /\ vs' = vs + n
                /\ outbox' = outbox - n
                /\ ack_pending' = (ack_pending /\ n = 0)
                /\ timer' = (ack_pending /\ n = 0)
                /\ vl' = IF n > 0 THEN vr ELSE vl
           ELSE UNCHANGED <<vs, outbox, ack_pending, timer, vl>>
    /\ UNCHANGED <<state, own_busy, goodbye, vr>>
    /\ UNCHANGED idle

\* The far end's next frame, in order, with an acknowledgment on it.
PeerData ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ vr' = vr + 1
    /\ \E nr \in va..vs :
        /\ va' = nr
        /\ rejects' = (IF nr > va THEN 0 ELSE rejects)
        /\ goodbye_timer' = GoodbyeTimerAt(nr)
    \* The window full since V(L) is acknowledged now; else data that
    \* goes in the same step (the tail's kick) says it, and failing
    \* both, it waits on the hold-back.
    /\ LET full == vr' - vl = Window IN
       LET room == Window - (vs - va') IN
       LET n == IF peer_busy THEN 0
                ELSE IF outbox < room THEN outbox ELSE room IN
       /\ ack_pending' = (~full /\ n = 0)
       /\ timer' = (~full /\ n = 0)
       /\ vs' = vs + n
       /\ outbox' = outbox - n
       /\ vl' = IF full \/ n > 0 THEN vr' ELSE vl
    /\ UNCHANGED <<state, peer_busy, own_busy, goodbye>>
    /\ UNCHANGED idle

\* An N(R) that acknowledges nothing: our reset, T2.
BadNr ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ state' = "AwaitingResetConfirmation"
    /\ outbox' = outbox + Requeued(Hold) /\ vs' = va
    /\ OurReset(Hold)
    /\ ack_pending' = FALSE /\ peer_busy' = FALSE /\ own_busy' = FALSE
    /\ timer' = TRUE
    /\ rejects' = 0
    /\ vl' = vr
    /\ UNCHANGED <<va, goodbye, goodbye_timer, vr>>
    /\ idle' = FALSE

OutOfTurn ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ state' = "AwaitingResetConfirmation"
    /\ \E nr \in va..vs :
        /\ va' = nr /\ vs' = nr
        /\ goodbye_timer' = GoodbyeTimerAt(nr)
        /\ outbox' = outbox + Requeued(vs - nr)
        /\ OurReset(vs - nr)
    /\ ack_pending' = FALSE /\ peer_busy' = FALSE /\ own_busy' = FALSE
    /\ timer' = TRUE
    /\ rejects' = 0
    /\ vl' = vr
    /\ UNCHANGED <<goodbye, vr>>
    /\ idle' = FALSE

\* A REJ naming something we sent, or the next number: what is not
\* acknowledged goes again, at once as far as the window allows.  At
\* most MaxRejects times in a row with nothing acknowledged since:
\* past that it is a reset, as BadNr is, the far end not following
\* the sequence at all (ukza-1nl.27; the code's bound is the modulus).
PeerRej ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ \E nr \in va..vs :
        LET r == IF nr > va THEN 0 ELSE rejects IN
        /\ goodbye_timer' = GoodbyeTimerAt(nr)
        /\ IF r >= MaxRejects
           THEN /\ state' = "AwaitingResetConfirmation"
                /\ va' = nr /\ vs' = nr /\ outbox' = outbox + Requeued(vs - nr)
                /\ OurReset(vs - nr)
                /\ rejects' = 0
                /\ ack_pending' = FALSE /\ peer_busy' = FALSE /\ own_busy' = FALSE
                /\ timer' = TRUE
                /\ vl' = vr
                /\ idle' = FALSE
           ELSE LET queued == outbox + (vs - nr) IN
                LET n == IF queued < Window THEN queued ELSE Window IN
                /\ va' = nr /\ vs' = nr + n /\ outbox' = queued - n
                /\ rejects' = r + 1
                /\ peer_busy' = FALSE
                /\ ack_pending' = (ack_pending /\ n = 0)
                /\ timer' = (ack_pending /\ n = 0)
                /\ vl' = IF n > 0 THEN vr ELSE vl
                /\ UNCHANGED <<state, own_busy, idle, lost, refused, resets>>
    /\ UNCHANGED <<goodbye, vr>>

\* The far end's reset while we are in Data Transfer: confirmed,
\* everything unacknowledged goes again, at once as far as the
\* window allows, with Requeue and unless its diagnostic refuses the
\* packet itself.
PeerReset ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ \E refusing \in BOOLEAN :
       LET back == IF refusing THEN 0 ELSE Requeued(Hold) IN
       LET queued == outbox + back IN
       LET n == IF queued < Window THEN queued ELSE Window IN
       /\ vs' = va + n
       /\ outbox' = queued - n
       /\ lost' = lost + Hold - back
       /\ refused' = refused + (IF refusing THEN Hold ELSE 0)
       /\ resets' = resets + 1
    /\ ack_pending' = FALSE /\ peer_busy' = FALSE /\ own_busy' = FALSE
    /\ timer' = FALSE
    /\ rejects' = 0
    /\ vl' = vr
    /\ UNCHANGED <<state, va, goodbye, goodbye_timer, vr>>
    /\ idle' = IdleTimeout

\* Our reset is confirmed, or the far end resets too: Data Transfer,
\* and what waited goes.
PeerResetConfirm ==
    /\ state = "AwaitingResetConfirmation"
    /\ Tick
    /\ state' = "DataTransfer"
    /\ LET n == IF outbox < Window THEN outbox ELSE Window IN
       /\ vs' = va + n
       /\ outbox' = outbox - n
    /\ ack_pending' = FALSE /\ peer_busy' = FALSE /\ own_busy' = FALSE
    /\ timer' = FALSE
    /\ rejects' = 0
    /\ vl' = vr
    /\ UNCHANGED <<va, goodbye, goodbye_timer, vr>>
    /\ idle' = IdleTimeout

\* The link under the call went, or the neighbor restarted its
\* interface: the call is over as a link failure and nothing is sent
\* on it.  src/rose.rs calls_lost drops the call, unless it is not yet
\* accepted and an alternative is left, which redirects it (see the
\* header); Lost takes it to Ready, where nothing more happens to it.
Lost ==
    /\ state # "Ready"
    /\ Tick
    /\ End
    /\ UNCHANGED <<va, vr, vl>>
    /\ UNCHANGED rejects

\* --- the timers ---

\* T1 or T2: cleared.  T3: gone.  The hold-back: the acknowledgment goes.
TimerExpired ==
    /\ timer
    /\ Tick
    /\ CASE state \in {"AwaitingCallAccepted", "AwaitingResetConfirmation"} ->
            Clearing /\ UNCHANGED idle
         [] state = "AwaitingClearConfirmation" ->
            /\ End
            /\ UNCHANGED <<va, vr, vl>>
         [] state = "DataTransfer" ->
            /\ ack_pending' = FALSE
            /\ timer' = FALSE
            /\ vl' = vr
            /\ UNCHANGED <<state, vs, va, outbox, peer_busy, own_busy, goodbye,
                           goodbye_timer, vr, idle>>
    /\ UNCHANGED rejects

\* The idle timer ran out, in Data Transfer as it runs only there: the
\* call is cleared.
IdleExpired ==
    /\ idle
    /\ Tick
    /\ Clearing
    /\ idle' = FALSE
    /\ UNCHANGED rejects

\* The goodbye's timer ran out: the call is cleared with what the
\* goodbye waited on unacknowledged.
GoodbyeExpired ==
    /\ goodbye_timer
    /\ Tick
    /\ Clearing
    /\ idle' = FALSE
    /\ UNCHANGED rejects

Next ==
    \/ SessionSend /\ UNCHANGED <<lost, refused, resets>>
    \/ /\ \/ BadNr
          \/ OutOfTurn
          \/ PeerRej
          \/ PeerReset
       /\ UNCHANGED written
    \/ /\ \/ Accept
          \/ Clear
          \/ Goodbye
          \/ GoodbyeClears
          \/ Room
          \/ PeerAccept
          \/ PeerClear
          \/ PeerClearConfirm
          \/ Lost
          \/ PeerAck
          \/ PeerData
          \/ PeerResetConfirm
          \/ TimerExpired
          \/ IdleExpired
          \/ GoodbyeExpired
       /\ UNCHANGED <<written, lost, refused, resets>>

Spec == Init /\ [][Next]_vars

\* --- what must hold ---

TypeOK ==
    /\ state \in States
    /\ vs \in Nat /\ va \in Nat /\ va <= vs
    /\ outbox \in Nat
    /\ vr \in Nat /\ vl \in Nat /\ vl <= vr
    /\ peer_busy \in BOOLEAN /\ own_busy \in BOOLEAN
    /\ ack_pending \in BOOLEAN /\ timer \in BOOLEAN
    /\ goodbye \in BOOLEAN /\ goodbye_timer \in BOOLEAN
    /\ rejects \in Nat
    /\ written \in Nat
    /\ idle \in BOOLEAN
    /\ lost \in Nat /\ refused \in Nat /\ refused <= lost
    /\ resets \in Nat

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

\* What End leaves, restated: a closed call holds nothing.
ClosedIsFinal ==
    state = "Ready" => (outbox = 0 /\ Hold = 0 /\ ~timer /\ ~goodbye_timer)

\* The idle timer runs exactly in Data Transfer, when there is one.
IdleFitsState == idle = (IdleTimeout /\ state = "DataTransfer")

\* A REJ is answered at once only MaxRejects times in a row.
RejectsBounded == rejects <= MaxRejects

\* A goodbye waits only where there is something to wait for.
GoodbyeOnlyWhereItWaits ==
    goodbye => state \in WaitingStates

\* The goodbye's timer runs exactly while a goodbye waits, so no wait is
\* without a bound.
GoodbyeTimerFitsGoodbye == goodbye_timer = goodbye

\* Nothing the session writes after its goodbye is taken, so what the
\* clear waits on never grows.  SessionSend's guard says as much; a
\* requeue keeps the total owed.
NothingIsTakenAfterAGoodbye ==
    [][goodbye => outbox' + (vs' - va') <= Owed]_vars

\* What the session wrote is acknowledged, out, queued, or discarded
\* by a reset, while the call is up.
ResetAccounted ==
    state \in {"DataTransfer", "AwaitingResetConfirmation"} => va + Owed + lost = written

\* A reset loses nothing but what a far end's reset refusing the packet
\* discards: with Requeue.
ResetLosesNothing == lost = refused

\* Every reset discards what was out after the acknowledgment it came
\* with: without Requeue.
ResetDiscardsWhatWasOut ==
    [][resets' # resets => lost' = lost + (vs - va')]_vars

SafetyInvariant ==
    /\ TypeOK
    /\ RejectsBounded
    /\ GoodbyeOnlyWhereItWaits
    /\ GoodbyeTimerFitsGoodbye
    /\ WindowHolds
    /\ DataOnlyInTransfer
    /\ QueueOnlyWhenBlocked
    /\ TimerFitsState
    /\ ClosedIsFinal
    /\ ResetAccounted
    /\ IdleFitsState

====
