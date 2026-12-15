\* SPDX-License-Identifier: ISC
---- MODULE circuit_lifecycle ----
EXTENDS Integers, Sequences

CONSTANTS
    MaxWrite,
    MaxRead,
    MaxReset,
    Window,
    UpCap,
    MaxDetach,
    HoldsFarEnd,
    ReportsLoss,
    NumbersEvents,
    DrainsFirst,
    WaitsForAnswer,
    AnswerTimeEnds,
    AbandonsAtOnce,
    DisconnectsUnowned,
    DialsOnce,
    KeepsCause,
    ClosedLast,
    ReapsOrderly,
    ReapsOwner

ASSUME MaxWrite \in Nat \ {0}
ASSUME MaxRead \in Nat \ {0}
ASSUME MaxReset \in Nat
ASSUME Window \in Nat \ {0}
ASSUME UpCap \in Nat \ {0}
ASSUME MaxDetach \in Nat
ASSUME \A f \in {HoldsFarEnd, ReportsLoss, NumbersEvents, DrainsFirst, WaitsForAnswer,
                 AnswerTimeEnds, AbandonsAtOnce, DisconnectsUnowned, DialsOnce, KeepsCause,
                 ClosedLast, ReapsOrderly, ReapsOwner} : f \in BOOLEAN

States == {"none", "dialed", "ringing", "circuit", "closing", "closed"}

Causes == {"far_refused", "dial_timed_out", "abandoned", "rejected", "unanswered",
           "endpoint_closed", "caller_gave_up", "far_disconnected", "timed_out", "shutdown",
           "shutdown_unacknowledged", "aborted", "owner_gone"}

Event == [e : {"data", "reset", "loss", "closed"}, n : Nat]

VARIABLES
    st, cause, closedWith, link, connected, abandoned, answered, placed, ua, dm,
    conn, dial, sawConnected, sawFailed,
    attached, stream, detaches,
    written, farGot,
    farSent, resets, buf, delivered, log, nextEvent, toldBefore,
    clientRead, clientLost, clientResets, lastEvent, sawClosed

call == <<st, cause, closedWith, link, connected, abandoned, answered, placed, ua, dm>>
dialing == <<dial, sawConnected, sawFailed>>
attachment == <<attached, stream>>
sending == <<written, farGot>>
receiving == <<farSent, resets, buf>>
telling == <<delivered, log, nextEvent, toldBefore>>
client == <<clientRead, clientLost, clientResets, lastEvent, sawClosed>>
vars == <<call, conn, dialing, attachment, detaches, sending, receiving, telling, client>>

TypeOK ==
    /\ st \in States
    /\ cause \in Causes \cup {"none"}
    /\ closedWith \in Causes \cup {"none"}
    /\ link \in {"none", "asking", "held", "up", "disc", "down"}
    /\ connected \in BOOLEAN
    /\ abandoned \in BOOLEAN
    /\ answered \in BOOLEAN
    /\ placed \in 0..2
    /\ ua \in 0..2
    /\ dm \in 0..2
    /\ conn \in {"up", "lost", "reaped"}
    /\ dial \in {"none", "open", "connected", "failed"}
    /\ sawConnected \in BOOLEAN
    /\ sawFailed \in BOOLEAN
    /\ attached \in BOOLEAN
    /\ stream \in Seq(Event)
    /\ detaches \in 0..MaxDetach
    /\ written \in 0..MaxWrite
    /\ farGot \in 0..MaxWrite
    /\ farSent \in 0..MaxRead
    /\ resets \in 0..MaxReset
    /\ buf \in Seq({"data", "reset"})
    /\ delivered \in 0..MaxRead
    /\ log \in SUBSET Nat
    /\ nextEvent \in Nat \ {0}
    /\ toldBefore \in 0..MaxRead
    /\ clientRead \in 0..MaxRead
    /\ clientLost \in 0..MaxRead
    /\ clientResets \in 0..MaxReset
    /\ lastEvent \in Nat
    /\ sawClosed \in BOOLEAN

Init ==
    /\ st = "none"
    /\ cause = "none"
    /\ closedWith = "none"
    /\ link = "none"
    /\ connected = FALSE
    /\ abandoned = FALSE
    /\ answered = FALSE
    /\ placed = 0
    /\ ua = 0
    /\ dm = 0
    /\ conn = "up"
    /\ dial = "none"
    /\ sawConnected = FALSE
    /\ sawFailed = FALSE
    /\ attached = FALSE
    /\ stream = <<>>
    /\ detaches = 0
    /\ written = 0
    /\ farGot = 0
    /\ farSent = 0
    /\ resets = 0
    /\ buf = <<>>
    /\ delivered = 0
    /\ log = {}
    /\ nextEvent = 1
    /\ toldBefore = 0
    /\ clientRead = 0
    /\ clientLost = 0
    /\ clientResets = 0
    /\ lastEvent = 0
    /\ sawClosed = FALSE

Room == Len(stream) < UpCap

ClosedQueued == \E k \in 1..Len(stream) : stream[k].e = "closed"

Count(s, x) == Len(SelectSeq(s, LAMBDA y : y = x))

Close(why) ==
    /\ st' = "closed"
    /\ cause' = why
    /\ closedWith' = IF closedWith = "none" THEN why ELSE closedWith

Dial ==
    /\ st = "none"
    /\ conn = "up"
    /\ st' = "dialed"
    /\ link' = "asking"
    /\ placed' = 1
    /\ dial' = "open"
    /\ UNCHANGED <<cause, closedWith, connected, abandoned, answered, ua, dm>>
    /\ UNCHANGED <<conn, sawConnected, sawFailed, attachment, detaches, sending, receiving, telling, client>>

DialsAgain ==
    /\ placed > 0
    /\ conn = "up"
    /\ dial = "none"
    /\ ~sawConnected
    /\ ~sawFailed
    /\ dial' = "open"
    /\ placed' = IF DialsOnce THEN placed ELSE 2
    /\ UNCHANGED <<st, cause, closedWith, link, connected, abandoned, answered, ua, dm>>
    /\ UNCHANGED <<conn, sawConnected, sawFailed, attachment, detaches, sending, receiving, telling, client>>

SayOutcome ==
    /\ dial = "open"
    /\ connected \/ st = "closed"
    /\ dial' = IF connected THEN "connected" ELSE "failed"
    /\ UNCHANGED <<call, conn, sawConnected, sawFailed, attachment, detaches, sending, receiving, telling, client>>

ReadOutcome ==
    /\ conn = "up"
    /\ dial \in {"connected", "failed"}
    /\ sawConnected' = (dial = "connected")
    /\ sawFailed' = (dial = "failed")
    /\ dial' = "none"
    /\ UNCHANGED <<call, conn, attachment, detaches, sending, receiving, telling, client>>

FarAnswers ==
    /\ link = "asking"
    /\ IF abandoned
       THEN /\ link' = IF DisconnectsUnowned THEN "disc" ELSE "up"
            /\ connected' = ~AbandonsAtOnce
            /\ UNCHANGED st
       ELSE /\ link' = "up"
            /\ connected' = TRUE
            /\ st' = "circuit"
    /\ UNCHANGED <<cause, closedWith, abandoned, answered, placed, ua, dm>>
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

DialFails(why) ==
    /\ link = "asking"
    /\ link' = "down"
    /\ IF st = "dialed" THEN Close(why) ELSE UNCHANGED <<st, cause, closedWith>>
    /\ UNCHANGED <<connected, abandoned, answered, placed, ua, dm>>
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

FarRefuses == DialFails("far_refused")

DialTimesOut == DialFails("dial_timed_out")

FarCalls ==
    /\ st = "none"
    /\ conn = "up"
    /\ st' = "ringing"
    /\ link' = IF WaitsForAnswer THEN "held" ELSE "up"
    /\ ua' = IF WaitsForAnswer THEN ua ELSE ua + 1
    /\ UNCHANGED <<cause, closedWith, connected, abandoned, answered, placed, dm>>
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

ClientAnswers ==
    /\ st = "ringing"
    /\ conn = "up"
    /\ answered' = TRUE
    /\ connected' = TRUE
    /\ ua' = IF link = "held" \/ link = "down" THEN ua + 1 ELSE ua
    /\ link' = "up"
    /\ st' = "circuit"
    /\ UNCHANGED <<cause, closedWith, abandoned, placed, dm>>
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

TurnedAway(why) ==
    /\ st = "ringing"
    /\ dm' = dm + 1
    /\ link' = "down"
    /\ Close(why)
    /\ UNCHANGED <<connected, abandoned, answered, placed, ua>>

Rejects ==
    /\ conn = "up"
    /\ TurnedAway("rejected")
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

EndpointCloses ==
    /\ conn = "up"
    /\ TurnedAway("endpoint_closed")
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

Unanswered ==
    /\ link = "held"
    /\ IF AnswerTimeEnds
       THEN TurnedAway("unanswered")
       ELSE /\ st = "ringing"
            /\ dm' = dm + 1
            /\ link' = "down"
            /\ UNCHANGED <<st, cause, closedWith, connected, abandoned, answered, placed, ua>>
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

CallerGivesUp ==
    /\ st = "ringing"
    /\ link = "held"
    /\ link' = "down"
    /\ Close("caller_gave_up")
    /\ UNCHANGED <<connected, abandoned, answered, placed, ua, dm>>
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

Abandoned(why) ==
    /\ st = "dialed"
    /\ abandoned' = TRUE
    /\ Close(why)
    /\ UNCHANGED <<link, connected, answered, placed, ua, dm>>

Abandons ==
    /\ conn = "up"
    /\ Abandoned("abandoned")
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

Attaches ==
    LET told == IF NumbersEvents THEN clientLost ELSE toldBefore
        missing == delivered - clientRead - told
        again == IF NumbersEvents THEN SelectSeq([k \in 1..(nextEvent - 1) |-> k],
                                                 LAMBDA k : k \in log /\ k > lastEvent)
                 ELSE <<>>
        resent == [k \in 1..Len(again) |-> [e |-> "reset", n |-> again[k]]]
        loses == ReportsLoss /\ missing > 0
    IN
    /\ ~attached
    /\ conn = "up"
    /\ sawConnected \/ answered
    /\ ~sawClosed
    /\ attached' = TRUE
    /\ stream' = IF loses THEN Append(resent, [e |-> "loss", n |-> nextEvent]) ELSE resent
    /\ nextEvent' = IF loses THEN nextEvent + 1 ELSE nextEvent
    /\ toldBefore' = IF loses THEN told + missing ELSE told
    /\ UNCHANGED <<call, conn, dialing, detaches, sending, receiving, delivered, log, client>>

ClientWrites ==
    /\ st = "circuit"
    /\ conn = "up"
    /\ attached
    /\ written < MaxWrite
    /\ written' = written + 1
    /\ UNCHANGED <<call, conn, dialing, attachment, detaches, farGot, receiving, telling, client>>

FarAcks ==
    /\ link = "up"
    /\ farGot < written
    /\ farGot' = farGot + 1
    /\ UNCHANGED <<call, conn, dialing, attachment, detaches, written, receiving, telling, client>>

FarSends ==
    /\ link = "up"
    /\ st \in {"circuit", "closing"}
    /\ farSent < MaxRead
    /\ Count(buf, "data") < Window \/ ~HoldsFarEnd
    /\ farSent' = farSent + 1
    /\ buf' = IF Count(buf, "data") < Window THEN Append(buf, "data") ELSE buf
    /\ UNCHANGED <<call, conn, dialing, attachment, detaches, sending, resets, telling, client>>

FarResets ==
    /\ link = "up"
    /\ st = "circuit"
    /\ resets < MaxReset
    /\ resets' = resets + 1
    /\ buf' = Append(buf, "reset")
    /\ UNCHANGED <<call, conn, dialing, attachment, detaches, sending, farSent, telling, client>>

Deliver ==
    /\ buf # <<>>
    /\ attached
    /\ Room
    /\ ~ClosedQueued \/ ~ClosedLast
    /\ buf' = Tail(buf)
    /\ IF Head(buf) = "data"
       THEN /\ stream' = Append(stream, [e |-> "data", n |-> 0])
            /\ delivered' = delivered + 1
            /\ UNCHANGED <<log, nextEvent>>
       ELSE /\ stream' = Append(stream, [e |-> "reset", n |-> nextEvent])
            /\ log' = log \cup {nextEvent}
            /\ nextEvent' = nextEvent + 1
            /\ UNCHANGED delivered
    /\ UNCHANGED <<call, conn, dialing, attached, detaches, sending, farSent, resets, toldBefore, client>>

SayClosed ==
    /\ st = "closed"
    /\ attached
    /\ Room
    /\ ~ClosedQueued
    /\ buf = <<>> \/ ~ClosedLast
    /\ stream' = Append(stream, [e |-> "closed", n |-> nextEvent])
    /\ UNCHANGED <<call, conn, dialing, attached, detaches, sending, receiving, telling, client>>

ClientReads ==
    /\ attached
    /\ conn = "up"
    /\ stream # <<>>
    /\ LET it == Head(stream) IN
       /\ stream' = Tail(stream)
       /\ clientRead' = IF it.e = "data" THEN clientRead + 1 ELSE clientRead
       /\ clientLost' = IF it.e = "loss" THEN toldBefore ELSE clientLost
       /\ clientResets' = IF it.e = "reset" THEN clientResets + 1 ELSE clientResets
       /\ lastEvent' = IF it.e = "data" THEN lastEvent ELSE it.n
       /\ sawClosed' = (it.e = "closed")
       /\ attached' = (it.e # "closed")
    /\ UNCHANGED <<call, conn, dialing, detaches, sending, receiving, telling>>

StreamsEnd ==
    /\ attached' = FALSE
    /\ stream' = <<>>
    /\ dial' = "none"

ClientDetaches ==
    /\ attached \/ dial # "none"
    /\ conn = "up"
    /\ detaches < MaxDetach
    /\ detaches' = detaches + 1
    /\ StreamsEnd
    /\ UNCHANGED <<call, conn, sawConnected, sawFailed, sending, receiving, telling, client>>

Orderly(why) ==
    /\ st = "circuit"
    /\ st' = "closing"
    /\ cause' = why
    /\ UNCHANGED <<closedWith, link, connected, abandoned, answered, placed, ua, dm>>

Abortive(why) ==
    /\ st \in {"circuit", "closing"}
    /\ link' = IF link = "up" THEN "disc" ELSE link
    /\ Close(why)
    /\ UNCHANGED <<connected, abandoned, answered, placed, ua, dm>>

Rewrites(why) ==
    /\ st = "closed"
    /\ ~KeepsCause
    /\ cause' = why
    /\ UNCHANGED <<st, closedWith, link, connected, abandoned, answered, placed, ua, dm>>

ClientDisconnects ==
    /\ conn = "up"
    /\ attached
    /\ Orderly("shutdown")
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

ClientAborts ==
    /\ conn = "up"
    /\ attached
    /\ Abortive("aborted") \/ Rewrites("aborted")
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

SendsDisc ==
    /\ st = "closing"
    /\ link = "up"
    /\ farGot = written \/ ~DrainsFirst
    /\ link' = "disc"
    /\ UNCHANGED <<st, cause, closedWith, connected, abandoned, answered, placed, ua, dm>>
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

LinkDown(why) ==
    /\ link = "disc"
    /\ link' = "down"
    /\ IF st = "closing" THEN Close(why) ELSE UNCHANGED <<st, cause, closedWith>>
    /\ UNCHANGED <<connected, abandoned, answered, placed, ua, dm>>
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

FarAnswersDisc == LinkDown(cause)

DiscUnanswered == LinkDown("shutdown_unacknowledged")

LinkEnds(why) ==
    /\ link = "up"
    /\ st \in {"circuit", "closing"}
    /\ link' = "down"
    /\ Close(why)
    /\ UNCHANGED <<connected, abandoned, answered, placed, ua, dm>>
    /\ UNCHANGED <<conn, dialing, attachment, detaches, sending, receiving, telling, client>>

FarDisconnects == LinkEnds("far_disconnected")

LinkTimesOut ==
    /\ farGot < written
    /\ LinkEnds("timed_out")

ContactLost ==
    /\ conn = "up"
    /\ detaches < MaxDetach
    /\ conn' = "lost"
    /\ detaches' = detaches + 1
    /\ StreamsEnd
    /\ UNCHANGED <<call, sawConnected, sawFailed, sending, receiving, telling, client>>

Resumes ==
    /\ conn = "lost"
    /\ conn' = "up"
    /\ UNCHANGED <<call, dialing, attachment, detaches, sending, receiving, telling, client>>

Reaped ==
    \/ Abandoned("owner_gone")
    \/ TurnedAway("owner_gone")
    \/ ReapsOrderly /\ Orderly("owner_gone")
    \/ ~ReapsOrderly /\ Abortive("owner_gone")
    \/ st \in {"none", "closed"} /\ UNCHANGED call
    \/ ReapsOrderly /\ st = "closing" /\ UNCHANGED call

GraceEnds ==
    /\ conn = "lost"
    /\ conn' = "reaped"
    /\ IF ReapsOwner THEN Reaped ELSE UNCHANGED call
    /\ UNCHANGED <<dialing, attachment, detaches, sending, receiving, telling, client>>

Next ==
    \/ Dial
    \/ DialsAgain
    \/ SayOutcome
    \/ ReadOutcome
    \/ FarAnswers
    \/ FarRefuses
    \/ DialTimesOut
    \/ FarCalls
    \/ ClientAnswers
    \/ Rejects
    \/ EndpointCloses
    \/ Unanswered
    \/ CallerGivesUp
    \/ Abandons
    \/ Attaches
    \/ ClientWrites
    \/ FarAcks
    \/ FarSends
    \/ FarResets
    \/ Deliver
    \/ SayClosed
    \/ ClientReads
    \/ ClientDetaches
    \/ ClientDisconnects
    \/ ClientAborts
    \/ SendsDisc
    \/ FarAnswersDisc
    \/ DiscUnanswered
    \/ FarDisconnects
    \/ LinkTimesOut
    \/ ContactLost
    \/ Resumes
    \/ GraceEnds

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(DialTimesOut)
    /\ WF_vars(Unanswered)
    /\ WF_vars(SendsDisc)
    /\ WF_vars(DiscUnanswered)
    /\ WF_vars(LinkTimesOut)
    /\ WF_vars(GraceEnds)

AnswersAfterAnswer == ua > 0 => answered

AnsweredOnce == ua + dm <= 1

DialedOnce == placed <= 1

GoodbyeLosesNothing ==
    (st = "closed" /\ connected /\ cause \in {"shutdown", "owner_gone"}) => farGot = written

NothingLostUnsaid ==
    sawClosed => clientRead + clientLost = farSent

ResetsTold == sawClosed => clientResets = resets

ClosedIsLast ==
    \A k \in 1..Len(stream) : stream[k].e = "closed" => k = Len(stream)

NeverConnectedOnceAbandoned == abandoned => ~sawConnected

CauseKept == st = "closed" => cause = closedWith

HasOwner == st = "circuit" /\ conn # "reaped"

Owned == link = "up" => HasOwner \/ st = "closing"

SafetyInvariant ==
    /\ TypeOK
    /\ AnswersAfterAnswer
    /\ AnsweredOnce
    /\ DialedOnce
    /\ GoodbyeLosesNothing
    /\ NothingLostUnsaid
    /\ ResetsTold
    /\ ClosedIsLast
    /\ NeverConnectedOnceAbandoned
    /\ CauseKept
    /\ Owned

OwnerGoneEnds == conn = "reaped" ~> (st \in {"none", "closed"} /\ link \in {"none", "down"})

Unowned == link \in {"asking", "up", "disc"} /\ (conn = "reaped" \/ st \in {"closing", "closed"})

UnownedEnds == Unowned ~> link = "down"

====
