---- MODULE rose_call ----
\* The ROSE virtual call: one end against a far end that may do
\* anything a far end can, and timers that may run out.
\*
\* Matches protocol/src/rose/state.rs: request, incoming, accept,
\* clear, goodbye, send, interrupt, room, on_packet, on_unreadable,
\* timer_expired, idle_expired, goodbye_expired, redirect, with
\* protocol/src/rose/annex_c.rs, the table of X.25's Annex C that
\* on_packet asks what a packet does in the call's state.
\* The states are Linux's six.  Sequence numbers are naturals
\* here and go on the wire mod 8; the far end's frames are in order and
\* its acknowledgments name something we sent or the next number.
\* Every packet the table answers with a reset is BadNr, and every one
\* it answers with a clear is Unfit, whatever the packet and the
\* diagnostic.  With reset_limit a packet of the first kind clears the
\* call once it has been reset that often with no data taken since, and
\* that is Unfit too: the model does not count, and lets either happen
\* in Data Transfer at any time.
\* A packet the table discards is no step, except where it
\* is the confirmation that comes after two clears or two resets
\* crossed.
\*
\* Two clears that cross end the call with nothing sent, and two resets
\* that cross are one reset with nothing sent.  A confirmation that
\* arrives after either does not belong there, and is Unfit or BadNr as
\* the table has it.  Linux confirms both all the same, so with the
\* call's confirms_collisions option (ConfirmsCollisions) one
\* confirmation is discarded after each (`crossed`): a CLEAR
\* CONFIRMATION until T3, which goes on running, runs out
\* (LateClearConfirm), and a RESET CONFIRMATION only if it is the first
\* packet to arrive since (LateResetConfirm).  rose_call.cfg is without
\* the option and rose_call_resend.cfg with it.
\*
\* A call cleared for a fault of the far end's has told its user at once
\* that it is over, and waits for the CLEAR CONFIRMATION with nobody
\* left to tell (`user`).  Ready is a free channel, and a packet that
\* does not belong there clears it in the same way.
\*
\* What is checked is safety: the window holds; a piece waits
\* only when the window is full or the far end said stop; the
\* state's timer runs exactly in the states that have one, and
\* the hold-back exactly while an acknowledgment is owed; the idle
\* timer runs exactly in Data Transfer when the operator set one;
\* data goes only in Data Transfer; a closed call has nothing queued,
\* and no timer but T3 after two clears crossed; interrupts wait for
\* confirmation only in Data Transfer; a call has a user until it is
\* told that the call is over, and a free channel has none; what the session wrote is acknowledged, out,
\* queued or discarded by a reset; and what the session wrote
\* before its goodbye is never added to: what the CLEAR REQUEST the
\* goodbye waits on waits for, data and interrupts, never grows.  A far end that stays RNR or
\* says nothing acknowledges none of it, so the goodbye has a timer of
\* its own, which runs exactly while the goodbye waits and clears the
\* call when it runs out.  The model has no clock, so a timer started
\* again looks like one left running: PeerAccept, an acknowledgment
\* of something (GoodbyeTimerAt) and InterruptConfirmed start it again, and how long it runs,
\* 180 seconds, is checked by the code's tests alone.  Requeue is the call's
\* resend_after_reset option (urf-ln5.24.21).  Without it, as X.25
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
\* redirect_to_next): it stays in Awaiting Call
\* Accepted with T1 started again, which changes nothing the model
\* holds, so Lost is the case with none left.  A CALL REQUEST from the
\* neighbor on the channel of a call not yet accepted (on_call_collision)
\* is no step where this node is the DTE on the link, and otherwise moves
\* the call to another channel in the same way, or is Lost where there is
\* none.  What they do to the node's other calls and its switched
\* ones is rose_transit.tla's.
\*
\* To check: tlc -deadlock -config rose_call.cfg rose_call

EXTENDS Integers, FiniteSets

CONSTANTS
    Window,     \* frames unacknowledged at once, 1 to 7
    MaxEvents,  \* bound on total events
    MaxInterrupts, \* bound on the session's interrupts unconfirmed at once
    MaxRejects, \* REJs in a row with nothing acknowledged before a reset
    Requeue,    \* resend_after_reset: whether a reset sends again what was unacknowledged
    ConfirmsCollisions, \* confirms_collisions: whether the far end confirms a clear or reset that crossed its own
    IdleTimeout \* whether the operator set an idle timeout

ASSUME Window >= 1 /\ Window <= 7
ASSUME MaxEvents >= 1
ASSUME MaxInterrupts >= 1
ASSUME MaxRejects >= 1
ASSUME Requeue \in BOOLEAN
ASSUME ConfirmsCollisions \in BOOLEAN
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
    interrupts,     \* the session's interrupts out or waiting, unconfirmed
    crossed,        \* what crossed, whose confirmation may yet arrive
    user,           \* somebody is still to be told that the call is over
    lost,           \* pieces resets discarded, a ghost
    refused,        \* of those, pieces far-end resets refusing the packet discarded
    resets,         \* resets so far, a ghost
    events

vars == <<state, vs, va, outbox, peer_busy, own_busy, ack_pending, timer,
          rejects, goodbye, goodbye_timer, vr, vl, written, idle,
          interrupts, crossed, user, lost, refused, resets, events>>

Hold == vs - va

\* Where a goodbye waits on what the session wrote.
WaitingStates ==
    {"AwaitingCallAccepted", "DataTransfer", "AwaitingResetConfirmation"}
\* What the far end has yet to acknowledge, queued and sent alike.
Unacknowledged == outbox + Hold

\* What a goodbye waits on: that, and the interrupts it has yet to
\* confirm.
Owed == Unacknowledged + interrupts

\* The goodbye's timer once the far end has acknowledged up to `nr`:
\* started again when that acknowledges something and a goodbye waits,
\* and otherwise as it was.
GoodbyeTimerAt(nr) == IF nr > va THEN goodbye ELSE goodbye_timer

\* What a reset puts back of `n` unacknowledged: all of it, or with
\* Requeue FALSE none.
Requeued(n) == IF Requeue THEN n ELSE 0

\* A reset, whichever end's, removes the interrupts, and whatever
\* arrives in Data Transfer ends the wait for a late RESET CONFIRMATION.
InterruptsGo ==
    /\ interrupts' = 0
    /\ crossed' = "none"
    /\ UNCHANGED user

\* A packet that leaves the interrupts alone.
InterruptsStay ==
    /\ crossed' = "none"
    /\ UNCHANGED <<interrupts, user>>

\* A reset of ours, or one for a REJ past the bound, with `n`
\* unacknowledged: what it puts back is not lost.
OurReset(n) ==
    /\ InterruptsGo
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
    /\ interrupts = 0 /\ crossed = "none" /\ user = TRUE
    /\ lost = 0 /\ refused = 0 /\ resets = 0
    /\ events = 0

Tick == events' = events + 1 /\ events < MaxEvents

\* The call is over, its user told: nothing queued or out, and no timer
\* (end) but T3 where our clear and the far end's crossed; the flags are
\* left as they were.
EndAfter(crossing) ==
    /\ state' = "Ready"
    /\ outbox' = 0 /\ vs' = va
    /\ interrupts' = 0 /\ user' = FALSE
    /\ crossed' = crossing
    /\ timer' = (crossing = "clears")
    /\ goodbye' = FALSE /\ goodbye_timer' = FALSE
    /\ UNCHANGED <<ack_pending, peer_busy, own_busy>>
    /\ idle' = FALSE

End == EndAfter("none")

\* CLEAR REQUEST goes, T3 runs, and what is queued is dropped
\* (request_clear); the flags are left as they were.  `somebody` is
\* whether the user is still to be told.
ClearingFor(somebody) ==
    /\ state' = "AwaitingClearConfirmation"
    /\ outbox' = 0 /\ vs' = va
    /\ interrupts' = 0 /\ crossed' = "none"
    /\ user' = somebody
    /\ timer' = TRUE
    /\ goodbye' = FALSE /\ goodbye_timer' = FALSE
    /\ UNCHANGED <<va, peer_busy, own_busy, ack_pending, vr, vl>>

Clearing == ClearingFor(user)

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
    /\ UNCHANGED <<va, peer_busy, own_busy, goodbye, goodbye_timer, vr,
                   interrupts, crossed, user>>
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
                           ack_pending, timer, vr, vl, idle,
                           interrupts, crossed, user>>
       ELSE Clearing /\ idle' = FALSE
    /\ UNCHANGED rejects

\* The far end has acknowledged and confirmed what the goodbye waited
\* on, or a reset has discarded it.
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
    /\ UNCHANGED <<state, va, peer_busy, own_busy, goodbye, goodbye_timer, vr,
                   interrupts, crossed, user>>
    /\ UNCHANGED rejects
    /\ UNCHANGED idle

\* The session's interrupt goes at once, or waits for the confirmation
\* of the last.
Interrupt ==
    /\ state = "DataTransfer"
    /\ ~goodbye
    /\ interrupts < MaxInterrupts
    /\ Tick
    /\ interrupts' = interrupts + 1
    /\ UNCHANGED <<state, vs, va, outbox, peer_busy, own_busy, ack_pending,
                   timer, rejects, goodbye, goodbye_timer, vr, vl, idle,
                   crossed, user>>

Room ==
    /\ state = "DataTransfer"
    /\ Tick
    /\ \E has_room \in BOOLEAN :
        /\ own_busy = has_room
        /\ own_busy' = ~has_room
    /\ ack_pending' = FALSE
    /\ timer' = FALSE
    /\ vl' = vr
    /\ UNCHANGED <<state, vs, va, outbox, peer_busy, goodbye, goodbye_timer, vr,
                   interrupts, crossed, user>>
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
    /\ UNCHANGED <<va, peer_busy, own_busy, goodbye, vr, interrupts, crossed, user>>
    /\ goodbye_timer' = goodbye
    /\ UNCHANGED rejects
    /\ idle' = IdleTimeout

\* The far end's CLEAR REQUEST: confirmed, or, crossing ours, taken as
\* the end of the call with nothing sent, T3 being left running where the
\* far end may yet confirm ours.  On a free channel it is confirmed and
\* changes nothing, which is no step.
PeerClear ==
    /\ state # "Ready"
    /\ Tick
    /\ EndAfter(IF state = "AwaitingClearConfirmation" /\ ConfirmsCollisions THEN "clears" ELSE "none")
    /\ UNCHANGED <<va, vr, vl>>
    /\ UNCHANGED rejects

PeerClearConfirm ==
    /\ state = "AwaitingClearConfirmation"
    /\ Tick
    /\ End
    /\ UNCHANGED <<va, vr, vl>>
    /\ UNCHANGED rejects

\* The CLEAR CONFIRMATION of a clear that crossed ours, discarded; or a
\* call the far end places on the channel, which ends the wait too.
LateClearConfirm ==
    /\ state = "Ready" /\ crossed = "clears"
    /\ Tick
    /\ crossed' = "none" /\ timer' = FALSE
    /\ UNCHANGED <<state, vs, va, outbox, peer_busy, own_busy, ack_pending,
                   rejects, goodbye, goodbye_timer, vr, vl, idle,
                   interrupts, user>>

\* A packet that the table answers with a clear in this state, a CLEAR
\* CONFIRMATION nothing asked for among them: the user is told at once.
Unfit ==
    /\ state # "AwaitingClearConfirmation"
    /\ Tick
    /\ ClearingFor(FALSE)
    /\ idle' = FALSE
    /\ UNCHANGED rejects

\* An INTERRUPT CONFIRMATION for the interrupt that is out: the next
\* goes, if one waits.
InterruptConfirmed ==
    /\ state = "DataTransfer" /\ interrupts > 0
    /\ Tick
    /\ interrupts' = interrupts - 1
    /\ goodbye_timer' = goodbye
    /\ crossed' = "none"
    /\ UNCHANGED <<state, vs, va, outbox, peer_busy, own_busy, ack_pending,
                   timer, rejects, goodbye, vr, vl, idle, user>>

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
    /\ InterruptsStay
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
    /\ InterruptsStay
    /\ UNCHANGED <<state, peer_busy, own_busy, goodbye>>
    /\ UNCHANGED idle

\* An N(R) that acknowledges nothing, or any other packet the table or
\* its notes answer with a reset: our reset, T2.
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
\* the sequence at all (the code's bound is the modulus).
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
                /\ InterruptsStay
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
    /\ InterruptsGo
    /\ ack_pending' = FALSE /\ peer_busy' = FALSE /\ own_busy' = FALSE
    /\ timer' = FALSE
    /\ rejects' = 0
    /\ vl' = vr
    /\ UNCHANGED <<state, va, goodbye, goodbye_timer, vr>>
    /\ idle' = IdleTimeout

\* Our reset is confirmed, or the far end's crosses it and nothing is
\* sent: Data Transfer, and what waited goes.
PeerResetConfirm ==
    /\ state = "AwaitingResetConfirmation"
    /\ Tick
    /\ state' = "DataTransfer"
    /\ crossed' \in {"none"} \cup (IF ConfirmsCollisions THEN {"resets"} ELSE {})
    /\ UNCHANGED <<interrupts, user>>
    /\ LET n == IF outbox < Window THEN outbox ELSE Window IN
       /\ vs' = va + n
       /\ outbox' = outbox - n
    /\ ack_pending' = FALSE /\ peer_busy' = FALSE /\ own_busy' = FALSE
    /\ timer' = FALSE
    /\ rejects' = 0
    /\ vl' = vr
    /\ UNCHANGED <<va, goodbye, goodbye_timer, vr>>
    /\ idle' = IdleTimeout

\* The RESET CONFIRMATION of a reset that crossed ours, before anything
\* else has arrived: discarded.
LateResetConfirm ==
    /\ state = "DataTransfer" /\ crossed = "resets"
    /\ Tick
    /\ crossed' = "none"
    /\ UNCHANGED <<state, vs, va, outbox, peer_busy, own_busy, ack_pending,
                   timer, rejects, goodbye, goodbye_timer, vr, vl, idle,
                   interrupts, user>>

\* The link under the call went, or the neighbor restarted its
\* interface: the call is over as a link failure and nothing is sent
\* on it.  src/rose.rs calls_lost drops the call, unless it is not yet
\* accepted and an alternative is left, which redirects it (see the
\* header); Lost takes it to Ready, a free channel.
Lost ==
    /\ state # "Ready"
    /\ Tick
    /\ End
    /\ UNCHANGED <<va, vr, vl>>
    /\ UNCHANGED rejects

\* --- the timers ---

\* T1 or T2: cleared.  T3: gone, or, after two clears crossed, the end
\* of the wait for a CLEAR CONFIRMATION.  The hold-back: the
\* acknowledgment goes.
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
                           goodbye_timer, vr, idle, interrupts, crossed, user>>
         [] state = "Ready" ->
            /\ crossed' = "none"
            /\ timer' = FALSE
            /\ UNCHANGED <<state, vs, va, outbox, peer_busy, own_busy, ack_pending,
                           goodbye, goodbye_timer, vr, vl, idle, interrupts, user>>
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
          \/ Interrupt
          \/ Room
          \/ PeerAccept
          \/ PeerClear
          \/ PeerClearConfirm
          \/ LateClearConfirm
          \/ Unfit
          \/ InterruptConfirmed
          \/ Lost
          \/ PeerAck
          \/ PeerData
          \/ PeerResetConfirm
          \/ LateResetConfirm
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
    /\ interrupts \in 0..MaxInterrupts
    /\ crossed \in {"none", "clears", "resets"}
    /\ user \in BOOLEAN
    /\ lost \in Nat /\ refused \in Nat /\ refused <= lost
    /\ resets \in Nat

WindowHolds == Hold <= Window

\* Data goes only in Data Transfer.
DataOnlyInTransfer == state # "DataTransfer" => Hold = 0

\* A piece waits only when the window is full or the far end is busy.
QueueOnlyWhenBlocked ==
    (state = "DataTransfer" /\ outbox > 0) => (Hold = Window \/ peer_busy)

\* The state's timer runs in the waiting states, never in Deferred, in
\* Ready exactly while the confirmation of a clear that crossed ours may
\* yet arrive, and in Data Transfer exactly while an acknowledgment is
\* owed.
TimerFitsState ==
    /\ state \in {"AwaitingCallAccepted", "AwaitingClearConfirmation", "AwaitingResetConfirmation"} => timer
    /\ state = "DeferredCallAcceptance" => ~timer
    /\ state = "Ready" => (timer = (crossed = "clears"))
    /\ state = "DataTransfer" => (timer = ack_pending)

\* What End leaves, restated: a closed call holds nothing.
ClosedIsFinal ==
    state = "Ready" => (outbox = 0 /\ Hold = 0 /\ interrupts = 0 /\ ~goodbye_timer)

\* Interrupts are unconfirmed only in Data Transfer.
InterruptsOnlyInTransfer == interrupts > 0 => state = "DataTransfer"

\* A confirmation is discarded only where a crossing left the call, and
\* only from a far end that confirms collisions.
CrossedFitsState ==
    /\ crossed # "none" => ConfirmsCollisions
    /\ crossed = "clears" => state = "Ready"
    /\ crossed = "resets" => state = "DataTransfer"

\* A call in progress has a user, and a channel that is free has none.
\* A call that is being cleared has one until it is told.
UserFitsState ==
    /\ state = "Ready" => ~user
    /\ state \notin {"Ready", "AwaitingClearConfirmation"} => user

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
    [][goodbye => outbox' + (vs' - va') + interrupts' <= Owed]_vars

\* What the session wrote is acknowledged, out, queued, or discarded
\* by a reset, while the call is up.
ResetAccounted ==
    state \in {"DataTransfer", "AwaitingResetConfirmation"} => va + Unacknowledged + lost = written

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
    /\ InterruptsOnlyInTransfer
    /\ CrossedFitsState
    /\ UserFitsState
    /\ ResetAccounted
    /\ IdleFitsState

====
