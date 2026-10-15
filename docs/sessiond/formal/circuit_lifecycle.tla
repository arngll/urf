\* SPDX-License-Identifier: ISC
---- MODULE circuit_lifecycle ----
EXTENDS Integers, Sequences

CONSTANTS
    MaxWrite,
    MaxRead,
    Window,
    UpCap,
    MaxDetach,
    HoldsFarEnd,
    ReportsLoss,
    DrainsFirst,
    WaitsForAccept,
    HoldEnds,
    AbandonsAtOnce,
    KeepsCause,
    ClosedLast,
    ReapsOrderly,
    ReapsOwner

ASSUME MaxWrite \in Nat \ {0}
ASSUME MaxRead \in Nat \ {0}
ASSUME Window \in Nat \ {0}
ASSUME UpCap \in Nat \ {0}
ASSUME MaxDetach \in Nat
ASSUME \A f \in {HoldsFarEnd, ReportsLoss, DrainsFirst, WaitsForAccept, HoldEnds,
                 AbandonsAtOnce, KeepsCause, ClosedLast, ReapsOrderly, ReapsOwner} : f \in BOOLEAN

States == {"none", "connecting", "held", "established", "closing", "closed"}

Causes == {"far_refused", "connect_timed_out", "refused_by_us", "hold_expired",
           "far_gave_up", "far_disconnected", "timed_out", "shutdown",
           "shutdown_unacknowledged", "aborted", "owner_gone"}

Event == {"established", "data", "loss", "closed"}

VARIABLES
    st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm,
    conn, attached, stream, detaches,
    written, farGot, farSent, buf, clientRead, unreported, reportedLoss,
    sawEstablished, sawClosed

client == <<conn, attached, accepted, clientRead, sawEstablished, sawClosed>>
receive == <<farSent, buf, unreported, reportedLoss>>
vars == <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm,
          conn, attached, stream, detaches,
          written, farGot, farSent, buf, clientRead, unreported, reportedLoss,
          sawEstablished, sawClosed>>

TypeOK ==
    /\ st \in States
    /\ cause \in Causes \cup {"none"}
    /\ closedWith \in Causes \cup {"none"}
    /\ link \in {"none", "asking", "held", "up", "disc", "down"}
    /\ inbound \in BOOLEAN
    /\ abandoned \in BOOLEAN
    /\ accepted \in BOOLEAN
    /\ ua \in 0..2
    /\ dm \in 0..2
    /\ conn \in {"up", "lost", "reaped"}
    /\ attached \in BOOLEAN
    /\ stream \in Seq(Event)
    /\ detaches \in 0..MaxDetach
    /\ written \in 0..MaxWrite
    /\ farGot \in 0..MaxWrite
    /\ farSent \in 0..MaxRead
    /\ buf \in 0..MaxRead
    /\ clientRead \in 0..MaxRead
    /\ unreported \in 0..MaxRead
    /\ reportedLoss \in 0..MaxRead
    /\ sawEstablished \in BOOLEAN
    /\ sawClosed \in BOOLEAN

Init ==
    /\ st = "none"
    /\ cause = "none"
    /\ closedWith = "none"
    /\ link = "none"
    /\ inbound = FALSE
    /\ abandoned = FALSE
    /\ accepted = FALSE
    /\ ua = 0
    /\ dm = 0
    /\ conn = "up"
    /\ attached = FALSE
    /\ stream = <<>>
    /\ detaches = 0
    /\ written = 0
    /\ farGot = 0
    /\ farSent = 0
    /\ buf = 0
    /\ clientRead = 0
    /\ unreported = 0
    /\ reportedLoss = 0
    /\ sawEstablished = FALSE
    /\ sawClosed = FALSE

Room == Len(stream) < UpCap

ClosedQueued == \E k \in 1..Len(stream) : stream[k] = "closed"

DataOn(s) == Len(SelectSeq(s, LAMBDA e : e = "data"))

Close(why) ==
    /\ st' = "closed"
    /\ cause' = why
    /\ closedWith' = IF closedWith = "none" THEN why ELSE closedWith

Tell(e) ==
    stream' = IF attached /\ Room THEN Append(stream, e) ELSE stream

Connect ==
    /\ st = "none"
    /\ conn = "up"
    /\ st' = "connecting"
    /\ link' = "asking"
    /\ attached' = TRUE
    /\ UNCHANGED <<cause, closedWith, inbound, abandoned, accepted, ua, dm, conn, stream, detaches>>
    /\ UNCHANGED <<written, farGot, receive, clientRead, sawEstablished, sawClosed>>

FarAnswers ==
    /\ link = "asking"
    /\ IF abandoned
       THEN /\ link' = "disc"
            /\ IF ~AbandonsAtOnce /\ attached /\ Room /\ ~ClosedQueued
               THEN stream' = Append(stream, "established")
               ELSE UNCHANGED stream
            /\ UNCHANGED <<st, cause, closedWith>>
       ELSE /\ link' = "up"
            /\ st' = "established"
            /\ Tell("established")
            /\ UNCHANGED <<cause, closedWith>>
    /\ UNCHANGED <<inbound, abandoned, accepted, ua, dm, conn, attached, detaches>>
    /\ UNCHANGED <<written, farGot, receive, clientRead, sawEstablished, sawClosed>>

ConnectFails(why) ==
    /\ link = "asking"
    /\ link' = "down"
    /\ IF st = "connecting" THEN Close(why) ELSE UNCHANGED <<st, cause, closedWith>>
    /\ UNCHANGED <<inbound, abandoned, accepted, ua, dm, conn, attached, stream, detaches>>
    /\ UNCHANGED <<written, farGot, receive, clientRead, sawEstablished, sawClosed>>

FarRefuses == ConnectFails("far_refused")

ConnectTimesOut == ConnectFails("connect_timed_out")

FarCalls ==
    /\ st = "none"
    /\ conn = "up"
    /\ st' = "held"
    /\ link' = IF WaitsForAccept THEN "held" ELSE "up"
    /\ ua' = IF WaitsForAccept THEN ua ELSE ua + 1
    /\ inbound' = TRUE
    /\ UNCHANGED <<cause, closedWith, abandoned, accepted, dm, conn, attached, stream, detaches>>
    /\ UNCHANGED <<written, farGot, receive, clientRead, sawEstablished, sawClosed>>

ClientAccepts ==
    /\ st = "held"
    /\ conn = "up"
    /\ accepted' = TRUE
    /\ ua' = IF link = "held" \/ link = "down" THEN ua + 1 ELSE ua
    /\ link' = "up"
    /\ st' = "established"
    /\ attached' = TRUE
    /\ stream' = <<"established">>
    /\ UNCHANGED <<cause, closedWith, inbound, abandoned, dm, conn, detaches>>
    /\ UNCHANGED <<written, farGot, receive, clientRead, sawEstablished, sawClosed>>

Refused(why) ==
    /\ st = "held"
    /\ dm' = dm + 1
    /\ link' = "down"
    /\ Close(why)
    /\ UNCHANGED <<inbound, abandoned, accepted, ua, conn, attached, stream, detaches>>
    /\ UNCHANGED <<written, farGot, receive, clientRead, sawEstablished, sawClosed>>

ClientRefuses ==
    /\ conn = "up"
    /\ Refused("refused_by_us")

HoldExpires ==
    /\ st = "held"
    /\ link = "held"
    /\ IF HoldEnds
       THEN Refused("hold_expired")
       ELSE /\ dm' = dm + 1
            /\ link' = "down"
            /\ UNCHANGED <<st, cause, closedWith, inbound, abandoned, accepted, ua, conn, attached, stream, detaches>>
            /\ UNCHANGED <<written, farGot, receive, clientRead, sawEstablished, sawClosed>>

FarGivesUp ==
    /\ st = "held"
    /\ link = "held"
    /\ link' = "down"
    /\ Close("far_gave_up")
    /\ UNCHANGED <<inbound, abandoned, accepted, ua, dm, conn, attached, stream, detaches>>
    /\ UNCHANGED <<written, farGot, receive, clientRead, sawEstablished, sawClosed>>

ClientWrites ==
    /\ st = "established"
    /\ conn = "up"
    /\ attached
    /\ written < MaxWrite
    /\ written' = written + 1
    /\ UNCHANGED <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm, conn, attached, stream, detaches>>
    /\ UNCHANGED <<farGot, receive, clientRead, sawEstablished, sawClosed>>

FarAcks ==
    /\ link = "up"
    /\ farGot < written
    /\ farGot' = farGot + 1
    /\ UNCHANGED <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm, conn, attached, stream, detaches>>
    /\ UNCHANGED <<written, receive, clientRead, sawEstablished, sawClosed>>

FarSends ==
    /\ link = "up"
    /\ st \in {"established", "closing"}
    /\ farSent < MaxRead
    /\ buf < Window \/ ~HoldsFarEnd
    /\ farSent' = farSent + 1
    /\ buf' = IF buf < Window THEN buf + 1 ELSE buf
    /\ UNCHANGED <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm, conn, attached, stream, detaches>>
    /\ UNCHANGED <<written, farGot, unreported, reportedLoss, client>>

Deliver ==
    /\ buf > 0
    /\ attached
    /\ Room
    /\ ~ClosedQueued \/ ~ClosedLast
    /\ buf' = buf - 1
    /\ stream' = Append(stream, "data")
    /\ UNCHANGED <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm, conn, attached, detaches>>
    /\ UNCHANGED <<written, farGot, farSent, unreported, reportedLoss, client>>

SayClosed ==
    /\ st = "closed"
    /\ attached
    /\ Room
    /\ ~ClosedQueued
    /\ buf = 0 \/ ~ClosedLast
    /\ stream' = Append(stream, "closed")
    /\ UNCHANGED <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm, conn, attached, detaches>>
    /\ UNCHANGED <<written, farGot, receive, client>>

ClientReads ==
    /\ attached
    /\ conn = "up"
    /\ stream # <<>>
    /\ LET e == Head(stream) IN
       /\ stream' = Tail(stream)
       /\ clientRead' = IF e = "data" THEN clientRead + 1 ELSE clientRead
       /\ sawEstablished' = (sawEstablished \/ e = "established")
       /\ sawClosed' = (sawClosed \/ e = "closed")
       /\ attached' = (e # "closed")
    /\ UNCHANGED <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm, conn, detaches>>
    /\ UNCHANGED <<written, farGot, receive>>

Detached ==
    /\ attached' = FALSE
    /\ stream' = <<>>
    /\ unreported' = unreported + DataOn(stream)

ClientDetaches ==
    /\ attached
    /\ detaches < MaxDetach
    /\ detaches' = detaches + 1
    /\ Detached
    /\ UNCHANGED <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm, conn>>
    /\ UNCHANGED <<written, farGot, farSent, buf, reportedLoss, clientRead, sawEstablished, sawClosed>>

ClientAttaches ==
    /\ ~attached
    /\ conn = "up"
    /\ st \in {"connecting", "established", "closing", "closed"}
    /\ ~sawClosed
    /\ attached' = TRUE
    /\ stream' = IF ReportsLoss /\ unreported > 0 THEN <<"loss">> ELSE <<>>
    /\ reportedLoss' = IF ReportsLoss THEN reportedLoss + unreported ELSE reportedLoss
    /\ unreported' = IF ReportsLoss THEN 0 ELSE unreported
    /\ UNCHANGED <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm, conn, detaches>>
    /\ UNCHANGED <<written, farGot, farSent, buf, clientRead, sawEstablished, sawClosed>>

Abandon ==
    /\ abandoned' = TRUE
    /\ Close("aborted")

Orderly(why) ==
    CASE st = "established" ->
           /\ st' = "closing"
           /\ cause' = why
           /\ UNCHANGED <<closedWith, abandoned, link, dm, written>>
      [] st = "connecting" ->
           /\ Abandon
           /\ UNCHANGED <<link, dm, written>>
      [] st = "held" ->
           /\ dm' = dm + 1
           /\ link' = "down"
           /\ Close(IF why = "owner_gone" THEN "owner_gone" ELSE "refused_by_us")
           /\ UNCHANGED <<abandoned, written>>
      [] OTHER ->
           UNCHANGED <<st, cause, closedWith, abandoned, link, dm, written>>

Abortive(why) ==
    CASE st \in {"established", "closing"} ->
           /\ link' = IF link = "up" THEN "disc" ELSE link
           /\ Close(why)
           /\ UNCHANGED <<abandoned, dm, written>>
      [] st = "connecting" ->
           /\ Abandon
           /\ UNCHANGED <<link, dm, written>>
      [] st = "held" ->
           /\ dm' = dm + 1
           /\ link' = "down"
           /\ Close(why)
           /\ UNCHANGED <<abandoned, written>>
      [] st = "closed" /\ ~KeepsCause ->
           /\ cause' = why
           /\ UNCHANGED <<st, closedWith, abandoned, link, dm, written>>
      [] OTHER ->
           UNCHANGED <<st, cause, closedWith, abandoned, link, dm, written>>

ClientDisconnects ==
    /\ conn = "up"
    /\ st # "none"
    /\ Orderly("shutdown")
    /\ UNCHANGED <<inbound, accepted, ua, conn, attached, stream, detaches>>
    /\ UNCHANGED <<farGot, receive, clientRead, sawEstablished, sawClosed>>

ClientAborts ==
    /\ conn = "up"
    /\ st # "none"
    /\ Abortive("aborted")
    /\ UNCHANGED <<inbound, accepted, ua, conn, attached, stream, detaches>>
    /\ UNCHANGED <<farGot, receive, clientRead, sawEstablished, sawClosed>>

SendsDisc ==
    /\ st = "closing"
    /\ link = "up"
    /\ farGot = written \/ ~DrainsFirst
    /\ link' = "disc"
    /\ UNCHANGED <<st, cause, closedWith, inbound, abandoned, accepted, ua, dm, conn, attached, stream, detaches>>
    /\ UNCHANGED <<written, farGot, receive, client>>

LinkDown(why) ==
    /\ link' = "down"
    /\ IF st = "closing" THEN Close(why) ELSE UNCHANGED <<st, cause, closedWith>>
    /\ UNCHANGED <<inbound, abandoned, accepted, ua, dm, conn, attached, stream, detaches>>
    /\ UNCHANGED <<written, farGot, receive, client>>

FarAnswersDisc ==
    /\ link = "disc"
    /\ LinkDown(cause)

DiscUnanswered ==
    /\ link = "disc"
    /\ LinkDown("shutdown_unacknowledged")

FarDisconnects ==
    /\ link = "up"
    /\ st \in {"established", "closing"}
    /\ link' = "down"
    /\ Close("far_disconnected")
    /\ UNCHANGED <<inbound, abandoned, accepted, ua, dm, conn, attached, stream, detaches>>
    /\ UNCHANGED <<written, farGot, receive, client>>

LinkTimesOut ==
    /\ link = "up"
    /\ st \in {"established", "closing"}
    /\ farGot < written
    /\ link' = "down"
    /\ Close("timed_out")
    /\ UNCHANGED <<inbound, abandoned, accepted, ua, dm, conn, attached, stream, detaches>>
    /\ UNCHANGED <<written, farGot, receive, client>>

ConnectionLost ==
    /\ conn = "up"
    /\ detaches < MaxDetach
    /\ conn' = "lost"
    /\ detaches' = detaches + 1
    /\ IF attached THEN Detached ELSE UNCHANGED <<attached, stream, unreported>>
    /\ UNCHANGED <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm>>
    /\ UNCHANGED <<written, farGot, farSent, buf, reportedLoss, clientRead, sawEstablished, sawClosed>>

Resumes ==
    /\ conn = "lost"
    /\ conn' = "up"
    /\ UNCHANGED <<st, cause, closedWith, link, inbound, abandoned, accepted, ua, dm, attached, stream, detaches>>
    /\ UNCHANGED <<written, farGot, receive, clientRead, sawEstablished, sawClosed>>

GraceEnds ==
    /\ conn = "lost"
    /\ conn' = "reaped"
    /\ IF ~ReapsOwner
       THEN UNCHANGED <<st, cause, closedWith, abandoned, link, dm, written>>
       ELSE IF ReapsOrderly
            THEN Orderly("owner_gone")
            ELSE Abortive("owner_gone")
    /\ UNCHANGED <<inbound, accepted, ua, attached, stream, detaches>>
    /\ UNCHANGED <<farGot, receive, clientRead, sawEstablished, sawClosed>>

Next ==
    \/ Connect
    \/ FarAnswers
    \/ FarRefuses
    \/ ConnectTimesOut
    \/ FarCalls
    \/ ClientAccepts
    \/ ClientRefuses
    \/ HoldExpires
    \/ FarGivesUp
    \/ ClientWrites
    \/ FarAcks
    \/ FarSends
    \/ Deliver
    \/ SayClosed
    \/ ClientReads
    \/ ClientDetaches
    \/ ClientAttaches
    \/ ClientDisconnects
    \/ ClientAborts
    \/ SendsDisc
    \/ FarAnswersDisc
    \/ DiscUnanswered
    \/ FarDisconnects
    \/ LinkTimesOut
    \/ ConnectionLost
    \/ Resumes
    \/ GraceEnds

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(ConnectTimesOut)
    /\ WF_vars(HoldExpires)
    /\ WF_vars(SendsDisc)
    /\ WF_vars(DiscUnanswered)
    /\ WF_vars(LinkTimesOut)
    /\ WF_vars(GraceEnds)

AnswersAfterAccept == ua > 0 => accepted

AnsweredOnce == ua + dm <= 1

GoodbyeLosesNothing ==
    (st = "closed" /\ cause \in {"shutdown", "owner_gone"}) => farGot = written

NothingLostUnsaid ==
    sawClosed => clientRead + reportedLoss = farSent

ClosedIsLast ==
    \A k \in 1..Len(stream) : stream[k] = "closed" => k = Len(stream)

NeverEstablishedOnceAbandoned == abandoned => ~sawEstablished

CauseKept == st = "closed" => cause = closedWith

SafetyInvariant ==
    /\ TypeOK
    /\ AnswersAfterAccept
    /\ AnsweredOnce
    /\ GoodbyeLosesNothing
    /\ NothingLostUnsaid
    /\ ClosedIsLast
    /\ NeverEstablishedOnceAbandoned
    /\ CauseKept

OwnerGoneEnds == conn = "reaped" ~> (st \in {"none", "closed"} /\ link \in {"none", "down"})

====
