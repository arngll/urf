\* SPDX-License-Identifier: ISC
---- MODULE circuit_lifecycle ----
EXTENDS Integers, Sequences

CONSTANTS
    MaxWrite,
    MaxRead,
    MaxReset,
    Window,
    UpCap,
    HoldsFarEnd,
    DrainsFirst,
    WaitsForAnswer,
    AnswerTimeEnds,
    AbandonsAtOnce,
    DisconnectsUnowned,
    RejectsUnheard,
    LetsGoUnread,
    EndsWithStream,
    KeepsCause,
    ClosedLast,
    ReapsOrderly,
    ReapsOwner,
    NamesPid,
    TellsLoss

ASSUME MaxWrite \in Nat \ {0}
ASSUME MaxRead \in Nat \ {0}
ASSUME MaxReset \in Nat
ASSUME Window \in Nat \ {0}
ASSUME UpCap \in Nat \ {0}
ASSUME \A f \in {HoldsFarEnd, DrainsFirst, WaitsForAnswer, AnswerTimeEnds, AbandonsAtOnce,
                 DisconnectsUnowned, RejectsUnheard, LetsGoUnread, EndsWithStream, KeepsCause,
                 ClosedLast, ReapsOrderly, ReapsOwner, NamesPid, TellsLoss} : f \in BOOLEAN

States == {"none", "dialed", "ringing", "circuit", "closing", "closed"}

Causes == {"far_refused", "dial_timed_out", "abandoned", "rejected", "unanswered",
           "endpoint_closed", "caller_gave_up", "far_disconnected", "timed_out", "shutdown",
           "shutdown_unacknowledged", "aborted", "owner_gone"}

VARIABLES
    st, cause, closedWith, link, connected, abandoned, answered, ua, dm,
    conn, listen, outcome, sawConnected, sawFailed,
    attach, stream,
    written, farGot,
    farSent, resets, buf,
    clientRead, clientLost, clientResets, sawClosed

call == <<st, cause, closedWith, link, connected, abandoned, answered, ua, dm>>
asking == <<outcome, sawConnected, sawFailed>>
attachment == <<attach, stream>>
sending == <<written, farGot>>
receiving == <<farSent, resets, buf>>
client == <<clientRead, clientLost, clientResets, sawClosed>>
vars == <<call, conn, listen, asking, attachment, sending, receiving, client>>

TypeOK ==
    /\ st \in States
    /\ cause \in Causes \cup {"none"}
    /\ closedWith \in Causes \cup {"none"}
    /\ link \in {"none", "asking", "held", "up", "disc", "down"}
    /\ connected \in BOOLEAN
    /\ abandoned \in BOOLEAN
    /\ answered \in BOOLEAN
    /\ ua \in 0..2
    /\ dm \in 0..2
    /\ conn \in {"up", "gone"}
    /\ listen \in {"none", "open", "over"}
    /\ outcome \in {"none", "open", "connected", "failed"}
    /\ sawConnected \in BOOLEAN
    /\ sawFailed \in BOOLEAN
    /\ attach \in {"awaited", "open", "over"}
    /\ stream \in Seq({"data", "reset", "lost", "closed"})
    /\ written \in 0..MaxWrite
    /\ farGot \in 0..MaxWrite
    /\ farSent \in 0..MaxRead
    /\ resets \in 0..MaxReset
    /\ buf \in Seq({"data", "reset", "lost"})
    /\ clientRead \in 0..MaxRead
    /\ clientLost \in 0..MaxRead
    /\ clientResets \in 0..MaxReset
    /\ sawClosed \in BOOLEAN

Init ==
    /\ st = "none"
    /\ cause = "none"
    /\ closedWith = "none"
    /\ link = "none"
    /\ connected = FALSE
    /\ abandoned = FALSE
    /\ answered = FALSE
    /\ ua = 0
    /\ dm = 0
    /\ conn = "up"
    /\ listen = "none"
    /\ outcome = "none"
    /\ sawConnected = FALSE
    /\ sawFailed = FALSE
    /\ attach = "awaited"
    /\ stream = <<>>
    /\ written = 0
    /\ farGot = 0
    /\ farSent = 0
    /\ resets = 0
    /\ buf = <<>>
    /\ clientRead = 0
    /\ clientLost = 0
    /\ clientResets = 0
    /\ sawClosed = FALSE

Room == Len(stream) < UpCap

ClosedQueued == \E k \in 1..Len(stream) : stream[k] = "closed"

Count(s, x) == Len(SelectSeq(s, LAMBDA y : y = x))

Close(why) ==
    /\ st' = "closed"
    /\ cause' = why
    /\ closedWith' = IF closedWith = "none" THEN why ELSE closedWith

Connects ==
    /\ st = "none"
    /\ conn = "up"
    /\ st' = "dialed"
    /\ link' = "asking"
    /\ outcome' = "open"
    /\ UNCHANGED <<cause, closedWith, connected, abandoned, answered, ua, dm>>
    /\ UNCHANGED <<conn, listen, sawConnected, sawFailed, attachment, sending, receiving, client>>

SayOutcome ==
    /\ outcome = "open"
    /\ connected \/ st = "closed"
    /\ outcome' = IF connected THEN "connected" ELSE "failed"
    /\ UNCHANGED <<call, conn, listen, sawConnected, sawFailed, attachment, sending, receiving, client>>

ReadOutcome ==
    /\ outcome \in {"connected", "failed"}
    /\ sawConnected' = (outcome = "connected")
    /\ sawFailed' = (outcome = "failed")
    /\ outcome' = "none"
    /\ UNCHANGED <<call, conn, listen, attachment, sending, receiving, client>>

Listens ==
    /\ conn = "up"
    /\ listen = "none"
    /\ listen' = "open"
    /\ UNCHANGED <<call, conn, asking, attachment, sending, receiving, client>>

FarAnswers ==
    /\ link = "asking"
    /\ IF abandoned
       THEN /\ link' = IF DisconnectsUnowned THEN "disc" ELSE "up"
            /\ connected' = ~AbandonsAtOnce
            /\ UNCHANGED st
       ELSE /\ link' = "up"
            /\ connected' = TRUE
            /\ st' = "circuit"
    /\ UNCHANGED <<cause, closedWith, abandoned, answered, ua, dm>>
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

DialFails(why) ==
    /\ link = "asking"
    /\ link' = "down"
    /\ IF st = "dialed" THEN Close(why) ELSE UNCHANGED <<st, cause, closedWith>>
    /\ UNCHANGED <<connected, abandoned, answered, ua, dm>>
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

FarRefuses == DialFails("far_refused")

DialTimesOut == DialFails("dial_timed_out")

FarCalls ==
    /\ st = "none"
    /\ listen = "open"
    /\ st' = "ringing"
    /\ link' = IF WaitsForAnswer THEN "held" ELSE "up"
    /\ ua' = IF WaitsForAnswer THEN ua ELSE ua + 1
    /\ UNCHANGED <<cause, closedWith, connected, abandoned, answered, dm>>
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

ClientAnswers ==
    /\ st = "ringing"
    /\ conn = "up"
    /\ answered' = TRUE
    /\ connected' = TRUE
    /\ ua' = IF link = "held" \/ link = "down" THEN ua + 1 ELSE ua
    /\ link' = "up"
    /\ st' = "circuit"
    /\ outcome' = "connected"
    /\ UNCHANGED <<cause, closedWith, abandoned, dm>>
    /\ UNCHANGED <<conn, listen, sawConnected, sawFailed, attachment, sending, receiving, client>>

TurnedAway(why) ==
    /\ st = "ringing"
    /\ dm' = dm + 1
    /\ link' = "down"
    /\ Close(why)
    /\ UNCHANGED <<connected, abandoned, answered, ua>>

Rejects ==
    /\ conn = "up"
    /\ TurnedAway("rejected")
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

ListenEnds ==
    /\ listen = "open"
    /\ listen' = "over"
    /\ IF st = "ringing" /\ RejectsUnheard
       THEN TurnedAway("endpoint_closed")
       ELSE UNCHANGED call
    /\ UNCHANGED <<conn, asking, attachment, sending, receiving, client>>

Unanswered ==
    /\ link = "held"
    /\ IF AnswerTimeEnds
       THEN TurnedAway("unanswered")
       ELSE /\ st = "ringing"
            /\ dm' = dm + 1
            /\ link' = "down"
            /\ UNCHANGED <<st, cause, closedWith, connected, abandoned, answered, ua>>
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

CallerGivesUp ==
    /\ st = "ringing"
    /\ link = "held"
    /\ link' = "down"
    /\ Close("caller_gave_up")
    /\ UNCHANGED <<connected, abandoned, answered, ua, dm>>
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

Abandoned(why) ==
    /\ st = "dialed"
    /\ abandoned' = TRUE
    /\ Close(why)
    /\ UNCHANGED <<link, connected, answered, ua, dm>>

Abandons ==
    /\ conn = "up"
    /\ Abandoned("abandoned")
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

Attaches ==
    /\ conn = "up"
    /\ sawConnected
    /\ attach = "awaited"
    /\ attach' = "open"
    /\ UNCHANGED <<call, conn, listen, asking, stream, sending, receiving, client>>

ClientWrites ==
    /\ st = "circuit"
    /\ attach = "open"
    /\ written < MaxWrite
    /\ written' = written + 1
    /\ UNCHANGED <<call, conn, listen, asking, attachment, farGot, receiving, client>>

FarAcks ==
    /\ link = "up"
    /\ farGot < written
    /\ farGot' = farGot + 1
    /\ UNCHANGED <<call, conn, listen, asking, attachment, written, receiving, client>>

FarSends ==
    /\ link = "up"
    /\ st \in {"circuit", "closing"}
    /\ farSent < MaxRead
    /\ Count(buf, "data") < Window \/ ~HoldsFarEnd \/ NamesPid
    /\ farSent' = farSent + 1
    /\ buf' = IF Count(buf, "data") < Window THEN Append(buf, "data")
              ELSE IF NamesPid /\ TellsLoss THEN Append(buf, "lost")
              ELSE buf
    /\ UNCHANGED <<call, conn, listen, asking, attachment, sending, resets, client>>

FarResets ==
    /\ link = "up"
    /\ st = "circuit"
    /\ resets < MaxReset
    /\ resets' = resets + 1
    /\ buf' = Append(buf, "reset")
    /\ UNCHANGED <<call, conn, listen, asking, attachment, sending, farSent, client>>

Deliver ==
    /\ buf # <<>>
    /\ attach = "open"
    /\ Room
    /\ ~ClosedQueued \/ ~ClosedLast
    /\ buf' = Tail(buf)
    /\ stream' = Append(stream, Head(buf))
    /\ UNCHANGED <<call, conn, listen, asking, attach, sending, farSent, resets, client>>

Discard ==
    /\ buf # <<>>
    /\ attach = "over"
    /\ buf' = Tail(buf)
    /\ UNCHANGED <<call, conn, listen, asking, attachment, sending, farSent, resets, client>>

SayClosed ==
    /\ st = "closed"
    /\ attach = "open"
    /\ Room
    /\ ~ClosedQueued
    /\ buf = <<>> \/ ~ClosedLast
    /\ stream' = Append(stream, "closed")
    /\ UNCHANGED <<call, conn, listen, asking, attach, sending, receiving, client>>

ClientReads ==
    /\ attach = "open"
    /\ stream # <<>>
    /\ LET it == Head(stream) IN
       /\ stream' = Tail(stream)
       /\ clientRead' = IF it = "data" THEN clientRead + 1 ELSE clientRead
       /\ clientLost' = IF it = "lost" THEN clientLost + 1 ELSE clientLost
       /\ clientResets' = IF it = "reset" THEN clientResets + 1 ELSE clientResets
       /\ sawClosed' = (it = "closed")
       /\ attach' = IF it = "closed" THEN "over" ELSE attach
    /\ UNCHANGED <<call, conn, listen, asking, sending, receiving>>

Orderly(why) ==
    /\ st = "circuit"
    /\ st' = "closing"
    /\ cause' = why
    /\ UNCHANGED <<closedWith, link, connected, abandoned, answered, ua, dm>>

Abortive(why) ==
    /\ st \in {"circuit", "closing"}
    /\ link' = IF link = "up" THEN "disc" ELSE link
    /\ Close(why)
    /\ UNCHANGED <<connected, abandoned, answered, ua, dm>>

Rewrites(why) ==
    /\ st = "closed"
    /\ ~KeepsCause
    /\ cause' = why
    /\ UNCHANGED <<st, closedWith, link, connected, abandoned, answered, ua, dm>>

ClientDisconnects ==
    /\ attach = "open"
    /\ Orderly("shutdown")
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

AttachEnds ==
    /\ attach = "open"
    /\ attach' = "over"
    /\ stream' = <<>>
    /\ IF st = "circuit" /\ EndsWithStream THEN Orderly("shutdown") ELSE UNCHANGED call
    /\ UNCHANGED <<conn, listen, asking, sending, receiving, client>>

OutcomeGivenUp ==
    /\ outcome # "none"
    /\ outcome' = "none"
    /\ \/ Abandoned("abandoned")
       \/ LetsGoUnread /\ Orderly("owner_gone")
       \/ ~LetsGoUnread /\ st = "circuit" /\ UNCHANGED call
       \/ st \in {"closing", "closed"} /\ UNCHANGED call
    /\ UNCHANGED <<conn, listen, sawConnected, sawFailed, attachment, sending, receiving, client>>

ClientAborts ==
    /\ conn = "up"
    /\ sawConnected
    /\ Abortive("aborted") \/ Rewrites("aborted")
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

SendsDisc ==
    /\ st = "closing"
    /\ link = "up"
    /\ farGot = written \/ ~DrainsFirst
    /\ link' = "disc"
    /\ UNCHANGED <<st, cause, closedWith, connected, abandoned, answered, ua, dm>>
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

LinkDown(why) ==
    /\ link = "disc"
    /\ link' = "down"
    /\ IF st = "closing" THEN Close(why) ELSE UNCHANGED <<st, cause, closedWith>>
    /\ UNCHANGED <<connected, abandoned, answered, ua, dm>>
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

FarAnswersDisc == LinkDown(cause)

DiscUnanswered == LinkDown("shutdown_unacknowledged")

LinkEnds(why) ==
    /\ link = "up"
    /\ st \in {"circuit", "closing"}
    /\ link' = "down"
    /\ Close(why)
    /\ UNCHANGED <<connected, abandoned, answered, ua, dm>>
    /\ UNCHANGED <<conn, listen, asking, attachment, sending, receiving, client>>

FarDisconnects == LinkEnds("far_disconnected")

LinkTimesOut ==
    /\ farGot < written
    /\ LinkEnds("timed_out")

Reaped ==
    \/ Abandoned("owner_gone")
    \/ TurnedAway("owner_gone")
    \/ ReapsOrderly /\ Orderly("owner_gone")
    \/ ~ReapsOrderly /\ Abortive("owner_gone")
    \/ st \in {"none", "closed"} /\ UNCHANGED call
    \/ ReapsOrderly /\ st = "closing" /\ UNCHANGED call

RegistrationEnds ==
    /\ conn = "up"
    /\ conn' = "gone"
    /\ listen' = "over"
    /\ IF ReapsOwner THEN Reaped ELSE UNCHANGED call
    /\ UNCHANGED <<asking, attachment, sending, receiving, client>>

Next ==
    \/ Connects
    \/ SayOutcome
    \/ ReadOutcome
    \/ Listens
    \/ FarAnswers
    \/ FarRefuses
    \/ DialTimesOut
    \/ FarCalls
    \/ ClientAnswers
    \/ Rejects
    \/ ListenEnds
    \/ Unanswered
    \/ CallerGivesUp
    \/ Abandons
    \/ Attaches
    \/ ClientWrites
    \/ FarAcks
    \/ FarSends
    \/ FarResets
    \/ Deliver
    \/ Discard
    \/ SayClosed
    \/ ClientReads
    \/ ClientDisconnects
    \/ AttachEnds
    \/ OutcomeGivenUp
    \/ ClientAborts
    \/ SendsDisc
    \/ FarAnswersDisc
    \/ DiscUnanswered
    \/ FarDisconnects
    \/ LinkTimesOut
    \/ RegistrationEnds

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(DialTimesOut)
    /\ WF_vars(Unanswered)
    /\ WF_vars(SendsDisc)
    /\ WF_vars(DiscUnanswered)
    /\ WF_vars(LinkTimesOut)

AnswersAfterAnswer == ua > 0 => answered

AnsweredOnce == ua + dm <= 1

GoodbyeLosesNothing ==
    (st = "closed" /\ connected /\ cause \in {"shutdown", "owner_gone"}) => farGot = written

NothingLostUnsaid ==
    sawClosed => clientRead + clientLost = farSent

ResetsTold == sawClosed => clientResets = resets

ClosedIsLast ==
    \A k \in 1..Len(stream) : stream[k] = "closed" => k = Len(stream)

NeverConnectedOnceAbandoned == abandoned => ~sawConnected

CauseKept == st = "closed" => cause = closedWith

RingsAListener == st = "ringing" => listen = "open"

Known == outcome # "none" \/ sawConnected

HasOwner ==
    /\ st = "circuit"
    /\ conn = "up"
    /\ attach = "open" \/ (attach = "awaited" /\ Known)

Owned == link = "up" => HasOwner \/ st = "closing"

SafetyInvariant ==
    /\ TypeOK
    /\ AnswersAfterAnswer
    /\ AnsweredOnce
    /\ GoodbyeLosesNothing
    /\ NothingLostUnsaid
    /\ ResetsTold
    /\ ClosedIsLast
    /\ NeverConnectedOnceAbandoned
    /\ CauseKept
    /\ RingsAListener
    /\ Owned

OwnerGoneEnds == conn = "gone" ~> (st \in {"none", "closed"} /\ link \in {"none", "down"})

Unowned == link \in {"asking", "up", "disc"} /\ (conn = "gone" \/ st \in {"closing", "closed"})

UnownedEnds == Unowned ~> link = "down"

====
