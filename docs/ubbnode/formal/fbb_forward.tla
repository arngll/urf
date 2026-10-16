\* SPDX-License-Identifier: ISC
---- MODULE fbb_forward ----
EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    OrigA,
    OrigB,
    Batch,
    Refusable,
    MaxLosses,
    MaxDefers,
    MaxStoreErrors,
    BidCheck,
    RefusalSettles,
    DeferSettles,
    MarkOnSend,
    StoreErrorReceipt,
    ProposerTakesAllRejectedTurn,
    ReaderHangsUp,
    HangupTimer,
    FqEcho

ASSUME OrigA \cap OrigB = {}
ASSUME Batch >= 1
ASSUME Refusable \subseteq OrigA \cup OrigB
ASSUME MaxLosses \in Nat /\ MaxDefers \in Nat /\ MaxStoreErrors \in Nat
ASSUME \A flag \in {BidCheck, RefusalSettles, DeferSettles, MarkOnSend, StoreErrorReceipt,
                    ProposerTakesAllRejectedTurn, ReaderHangsUp, HangupTimer, FqEcho} :
           flag \in BOOLEAN

BBS == {"A", "B"}
Other(b) == IF b = "A" THEN "B" ELSE "A"
Orig(b) == IF b = "A" THEN OrigA ELSE OrigB
Msgs == OrigA \cup OrigB

Phases == {"Idle", "AwaitingSid", "AnsweringSid", "AwaitingFs", "ReceivingProposals",
           "ReceivingBlocks", "SaidFq", "ReadFq", "Closed"}
Kinds == {"SID", "Props", "FS", "Body", "FF", "FQ", "DISC"}

Rec(k, s, d) == [k |-> k, s |-> s, d |-> d]
Sid == Rec("SID", {}, <<>>)
Props(p) == Rec("Props", p, <<>>)
Fs(d) == Rec("FS", DOMAIN d, d)
Body(m) == Rec("Body", {m}, <<>>)
Ff == Rec("FF", {}, <<>>)
Fq == Rec("FQ", {}, <<>>)
Disc == Rec("DISC", {}, <<>>)

IsTurn(r) == r.k \in {"Props", "FS", "Body", "FF", "FQ"}

RECURSIVE SeqOf(_)
SeqOf(S) == IF S = {} THEN <<>>
            ELSE LET x == CHOOSE x \in S : TRUE IN <<x>> \o SeqOf(S \ {x})

Bodies(S) == [i \in 1..Cardinality(S) |-> Body(SeqOf(S)[i])]

Take(S, n) == IF Cardinality(S) <= n THEN S
              ELSE CHOOSE T \in SUBSET S : Cardinality(T) = n

VARIABLES
    queue,
    forwarded,
    refused,
    held,
    phase,
    pending,
    batch,
    sent,
    expect,
    chan,
    link,
    fqSeen,
    losses,
    defers,
    storeErrors,
    talkedAfterFq

store == <<queue, forwarded, refused, held>>
session == <<phase, pending, batch, sent, expect, chan, link, fqSeen>>
counters == <<losses, defers, storeErrors>>
vars == <<store, session, counters, talkedAfterFq>>

Init ==
    /\ queue = [b \in BBS |-> Orig(b)]
    /\ forwarded = [b \in BBS |-> {}]
    /\ refused = [b \in BBS |-> {}]
    /\ held = [b \in BBS |-> [m \in Msgs |-> 0]]
    /\ phase = [b \in BBS |-> "Idle"]
    /\ pending = [b \in BBS |-> {}]
    /\ batch = [b \in BBS |-> {}]
    /\ sent = [b \in BBS |-> {}]
    /\ expect = [b \in BBS |-> {}]
    /\ chan = [b \in BBS |-> <<>>]
    /\ link = "Down"
    /\ fqSeen = [b \in BBS |-> FALSE]
    /\ losses = 0
    /\ defers = 0
    /\ storeErrors = 0
    /\ talkedAfterFq = FALSE

Front(b) == chan[Other(b)][1]
Heard(b, kind) ==
    /\ link = "Up"
    /\ chan[Other(b)] # <<>>
    /\ Front(b).k = kind

Emit(b, out) ==
    /\ chan' = [chan EXCEPT ![Other(b)] = Tail(@), ![b] = @ \o out]
    /\ talkedAfterFq' =
           (talkedAfterFq
            \/ ((fqSeen[b] \/ fqSeen[Other(b)]) /\ \E i \in 1..Len(out) : IsTurn(out[i])))

Settle(b, S, into) ==
    /\ queue' = [queue EXCEPT ![b] = @ \ S]
    /\ into' = [into EXCEPT ![b] = @ \cup S]

TurnOut(b) == IF pending[b] # {} THEN <<Props(Take(pending[b], Batch))>> ELSE <<Ff>>
TurnPhase(b) == IF pending[b] # {} THEN "AwaitingFs" ELSE "ReceivingProposals"
TurnBatch(b) == IF pending[b] # {} THEN Take(pending[b], Batch) ELSE {}

TakeTurn(b, before) ==
    /\ Emit(b, before \o TurnOut(b))
    /\ phase' = [phase EXCEPT ![b] = TurnPhase(b)]
    /\ batch' = [batch EXCEPT ![b] = TurnBatch(b)]
    /\ pending' = [pending EXCEPT ![b] = @ \ TurnBatch(b)]

Reset ==
    /\ phase' = [b \in BBS |-> "Idle"]
    /\ pending' = [b \in BBS |-> {}]
    /\ batch' = [b \in BBS |-> {}]
    /\ sent' = [b \in BBS |-> {}]
    /\ expect' = [b \in BBS |-> {}]
    /\ chan' = [b \in BBS |-> <<>>]
    /\ link' = "Down"
    /\ fqSeen' = [b \in BBS |-> FALSE]

Call(b) ==
    /\ link = "Down"
    /\ queue[b] # {}
    /\ link' = "Up"
    /\ phase' = [c \in BBS |-> IF c = b THEN "AwaitingSid" ELSE "AnsweringSid"]
    /\ pending' = queue
    /\ chan' = [c \in BBS |-> IF c = b THEN <<>> ELSE <<Sid>>]
    /\ UNCHANGED <<store, batch, sent, expect, fqSeen, counters, talkedAfterFq>>

ReadSid(b) ==
    /\ Heard(b, "SID")
    /\ \/ /\ phase[b] = "AwaitingSid"
          /\ TakeTurn(b, <<Sid>>)
       \/ /\ phase[b] = "AnsweringSid"
          /\ phase' = [phase EXCEPT ![b] = "ReceivingProposals"]
          /\ Emit(b, <<>>)
          /\ UNCHANGED <<pending, batch>>
    /\ UNCHANGED <<store, sent, expect, link, fqSeen, counters>>

Wanted(b, m) == ~((BidCheck /\ held[b][m] >= 1) \/ m \in Refusable)

ReadProps(b) ==
    /\ Heard(b, "Props")
    /\ phase[b] = "ReceivingProposals"
    /\ LET p == Front(b).s IN
       \E d \in [p -> {"+", "-", "="}] :
         LET later == {m \in p : d[m] = "="}
             taken == {m \in p : d[m] = "+"} IN
         /\ \A m \in p : IF Wanted(b, m) THEN d[m] \in {"+", "="} ELSE d[m] = "-"
         /\ defers + Cardinality(later) <= MaxDefers
         /\ defers' = defers + Cardinality(later)
         /\ Settle(b, sent[b], forwarded)
         /\ sent' = [sent EXCEPT ![b] = {}]
         /\ IF taken # {}
            THEN /\ Emit(b, <<Fs(d)>>)
                 /\ phase' = [phase EXCEPT ![b] = "ReceivingBlocks"]
                 /\ expect' = [expect EXCEPT ![b] = taken]
                 /\ UNCHANGED <<pending, batch>>
            ELSE /\ TakeTurn(b, <<Fs(d)>>)
                 /\ UNCHANGED expect
    /\ UNCHANGED <<refused, held, link, fqSeen, losses, storeErrors>>

ReadFs(b) ==
    /\ Heard(b, "FS")
    /\ phase[b] = "AwaitingFs"
    /\ LET d == Front(b).d
           p == DOMAIN d
           taken == {m \in p : d[m] = "+"}
           declined == {m \in p : d[m] = "-"}
           later == {m \in p : d[m] = "="}
           settled == (IF RefusalSettles THEN declined ELSE {})
                      \cup (IF DeferSettles THEN later ELSE {})
           marked == IF MarkOnSend THEN taken ELSE {} IN
       /\ queue' = [queue EXCEPT ![b] = @ \ (settled \cup marked)]
       /\ refused' = [refused EXCEPT ![b] = @ \cup settled]
       /\ forwarded' = [forwarded EXCEPT ![b] = @ \cup marked]
       /\ sent' = [sent EXCEPT ![b] = taken \ marked]
       /\ IF taken = {} /\ ProposerTakesAllRejectedTurn
          THEN TakeTurn(b, <<>>)
          ELSE /\ Emit(b, Bodies(taken))
               /\ phase' = [phase EXCEPT ![b] = "ReceivingProposals"]
               /\ batch' = [batch EXCEPT ![b] = {}]
               /\ UNCHANGED pending
    /\ UNCHANGED <<held, expect, link, fqSeen, counters>>

ReadBody(b) ==
    /\ Heard(b, "Body")
    /\ phase[b] = "ReceivingBlocks"
    /\ LET m == CHOOSE m \in Front(b).s : TRUE
           rest == expect[b] \ {m} IN
       \/ /\ held' = [held EXCEPT ![b][m] = @ + 1]
          /\ UNCHANGED storeErrors
          /\ expect' = [expect EXCEPT ![b] = rest]
          /\ IF rest = {}
             THEN TakeTurn(b, <<>>)
             ELSE /\ Emit(b, <<>>)
                  /\ UNCHANGED <<phase, pending, batch>>
       \/ /\ storeErrors < MaxStoreErrors
          /\ storeErrors' = storeErrors + 1
          /\ UNCHANGED held
          /\ IF StoreErrorReceipt
             THEN /\ expect' = [expect EXCEPT ![b] = rest]
                  /\ IF rest = {}
                     THEN TakeTurn(b, <<>>)
                     ELSE /\ Emit(b, <<>>)
                          /\ UNCHANGED <<phase, pending, batch>>
             ELSE /\ Emit(b, <<Disc>>)
                  /\ phase' = [phase EXCEPT ![b] = "Closed"]
                  /\ UNCHANGED <<expect, pending, batch>>
    /\ UNCHANGED <<queue, forwarded, refused, sent, link, fqSeen, losses, defers>>

ReadFf(b) ==
    /\ Heard(b, "FF")
    /\ phase[b] = "ReceivingProposals"
    /\ Settle(b, sent[b], forwarded)
    /\ sent' = [sent EXCEPT ![b] = {}]
    /\ IF pending[b] # {}
       THEN /\ TakeTurn(b, <<>>)
            /\ UNCHANGED fqSeen
       ELSE /\ Emit(b, <<Fq>>)
            /\ phase' = [phase EXCEPT ![b] = "SaidFq"]
            /\ fqSeen' = [fqSeen EXCEPT ![b] = TRUE]
            /\ UNCHANGED <<pending, batch>>
    /\ UNCHANGED <<refused, held, expect, link, counters>>

ReadFq(b) ==
    /\ Heard(b, "FQ")
    /\ phase[b] = "ReceivingProposals"
    /\ Settle(b, sent[b], forwarded)
    /\ sent' = [sent EXCEPT ![b] = {}]
    /\ Emit(b, IF FqEcho THEN <<Fq>> ELSE <<>>)
    /\ phase' = [phase EXCEPT ![b] = "ReadFq"]
    /\ fqSeen' = [fqSeen EXCEPT ![b] = TRUE]
    /\ UNCHANGED <<refused, held, pending, batch, expect, link, counters>>

Drain(b) ==
    /\ link = "Up"
    /\ phase[b] \in {"SaidFq", "ReadFq"}
    /\ chan[Other(b)] # <<>>
    /\ Front(b).k # "DISC"
    /\ Emit(b, <<>>)
    /\ UNCHANGED <<store, phase, pending, batch, sent, expect, link, fqSeen, counters>>

Close(b) ==
    /\ chan' = [chan EXCEPT ![b] = @ \o <<Disc>>]
    /\ phase' = [phase EXCEPT ![b] = "Closed"]
    /\ UNCHANGED <<store, pending, batch, sent, expect, link, fqSeen, counters, talkedAfterFq>>

HangUp(b) ==
    /\ link = "Up"
    /\ ReaderHangsUp
    /\ phase[b] = "ReadFq"
    /\ Close(b)

HangupTimeout(b) ==
    /\ link = "Up"
    /\ HangupTimer
    /\ phase[b] = "SaidFq"
    /\ Close(b)

ReadDisc(b) ==
    /\ Heard(b, "DISC")
    /\ phase[b] # "Closed"
    /\ Emit(b, <<>>)
    /\ phase' = [phase EXCEPT ![b] = "Closed"]
    /\ UNCHANGED <<store, pending, batch, sent, expect, link, fqSeen, counters>>

Ended ==
    /\ link = "Up"
    /\ \A b \in BBS : phase[b] = "Closed"
    /\ Reset
    /\ UNCHANGED <<store, counters, talkedAfterFq>>

LinkLost ==
    /\ link = "Up"
    /\ losses < MaxLosses
    /\ losses' = losses + 1
    /\ Reset
    /\ UNCHANGED <<store, defers, storeErrors, talkedAfterFq>>

Next ==
    \/ \E b \in BBS :
        \/ Call(b)
        \/ ReadSid(b)
        \/ ReadProps(b)
        \/ ReadFs(b)
        \/ ReadBody(b)
        \/ ReadFf(b)
        \/ ReadFq(b)
        \/ Drain(b)
        \/ HangUp(b)
        \/ HangupTimeout(b)
        \/ ReadDisc(b)
    \/ Ended
    \/ LinkLost

Fairness ==
    /\ \A b \in BBS :
        /\ WF_vars(Call(b))
        /\ WF_vars(ReadSid(b))
        /\ WF_vars(ReadProps(b))
        /\ WF_vars(ReadFs(b))
        /\ WF_vars(ReadBody(b))
        /\ WF_vars(ReadFf(b))
        /\ WF_vars(ReadFq(b))
        /\ WF_vars(Drain(b))
        /\ WF_vars(HangUp(b))
        /\ WF_vars(HangupTimeout(b))
        /\ WF_vars(ReadDisc(b))
    /\ WF_vars(Ended)

Spec == Init /\ [][Next]_vars /\ Fairness

TypeOK ==
    /\ \A b \in BBS :
        /\ queue[b] \subseteq Orig(b)
        /\ forwarded[b] \subseteq Orig(b)
        /\ refused[b] \subseteq Orig(b)
        /\ held[b] \in [Msgs -> Nat]
        /\ phase[b] \in Phases
        /\ pending[b] \subseteq Orig(b)
        /\ batch[b] \subseteq Orig(b)
        /\ sent[b] \subseteq Orig(b)
        /\ expect[b] \subseteq Orig(Other(b))
        /\ \A i \in 1..Len(chan[b]) : chan[b][i].k \in Kinds
        /\ fqSeen[b] \in BOOLEAN
    /\ link \in {"Down", "Up"}
    /\ losses \in 0..MaxLosses
    /\ defers \in 0..MaxDefers
    /\ storeErrors \in 0..MaxStoreErrors
    /\ talkedAfterFq \in BOOLEAN

ForwardedOnlyWhenReceived ==
    \A b \in BBS : \A m \in forwarded[b] : held[Other(b)][m] >= 1

NoBidDeliveredTwice ==
    \A b \in BBS : \A m \in Msgs : held[b][m] <= 1

NoMessageLost ==
    \A b \in BBS : \A m \in Orig(b) :
        m \in queue[b] \/ held[Other(b)][m] >= 1 \/ m \in Refusable

Speaking(b) == \E i \in 1..Len(chan[b]) : IsTurn(chan[b][i])
Live(b) == phase[b] \notin {"Idle", "Closed"}

TurnsAgree ==
    /\ ~(Speaking("A") /\ Speaking("B"))
    /\ (link = "Up" /\ \A b \in BBS : Live(b) /\ chan[b] = <<>>)
         => \E b \in BBS : phase[b] \in {"SaidFq", "ReadFq"}

NothingAfterFq == ~talkedAfterFq

InFlight(b, m) == \E i \in 1..Len(chan[b]) : chan[b][i] = Body(m)

EverySessionEnds == link = "Up" ~> link = "Down"

EveryQueuedMessageSettles ==
    \A b \in BBS : \A m \in Orig(b) : m \in queue[b] ~> m \notin queue[b]

AcceptedIsDeliveredOrRetried ==
    \A b \in BBS : \A m \in Orig(b) :
        InFlight(b, m) ~> (held[Other(b)][m] >= 1 \/ (m \in queue[b] /\ link = "Down"))

====
