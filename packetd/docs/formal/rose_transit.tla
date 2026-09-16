---- MODULE rose_transit ----
\* Transit switching at one ROSE node: a call from one neighbour for
\* another node's address is switched onto a channel to the neighbour
\* the routes name, and the two channels are paired until the call is
\* cleared or a link goes.  Matches src/rose.rs: on_tapped's paired
\* branch, switch_call, end_transit and link_lost.  Two neighbours, L
\* and R, each with a few channels; either may send anything on any
\* channel, and either link may go down and come back.  This node's
\* own calls are not modelled: they only make a channel busy, which a
\* pairing does too.
\*
\* What is checked is safety: a pairing is symmetric, joins a channel
\* on one neighbour to a channel on the other, and never doubles a
\* channel; a link going down leaves no pairing on it and the partner
\* of each is sent a CLEAR REQUEST in the same step; and a pairing
\* ends only when a CLEAR CONFIRMATION crosses it, a CALL REQUEST
\* lands on it, or a link goes.  And one liveness property: once a
\* CLEAR REQUEST has been forwarded across a pairing, the pairing
\* ends, given that a neighbour answers a clear it is sent and reads
\* what it is sent.
\*
\* The neighbours' answers do not count as events, so the count that
\* bounds the state space bounds what the neighbours start, not what
\* they must finish.
\*
\* To check: tlc -deadlock -config rose_transit.cfg rose_transit

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    N,          \* channels per neighbour
    MaxOut,     \* the most packets waiting for one neighbour's link
    MaxEvents   \* bound on what the neighbours and the links start

ASSUME N >= 1 /\ MaxOut >= 1 /\ MaxEvents >= 1

Sides == {"L", "R"}
Other(s) == IF s = "L" THEN "R" ELSE "L"
Chan == 1..N
Key == [side: Sides, ch: Chan]
Kinds == {"CallRequest", "CallAccepted", "Data", "ClearRequest",
          "ClearConfirmation"}
Packet == [ch: Chan, kind: Kinds]
\* Not a Key: channel 0 is the restart channel.
NoKey == [side |-> "L", ch |-> 0]

VARIABLES
    pair,       \* each channel's partner, or NoKey
    up,         \* whether each neighbour's link is up
    out,        \* what has been sent to each neighbour, oldest first
    cleared,    \* the channels a CLEAR REQUEST has been forwarded across
    events

vars == <<pair, up, out, cleared, events>>

TypeOK ==
    /\ pair \in [Key -> Key \cup {NoKey}]
    /\ up \in [Sides -> BOOLEAN]
    /\ out \in [Sides -> Seq(Packet)]
    /\ cleared \subseteq Key
    /\ events \in 0..MaxEvents

KeyOf(s, ch) == [side |-> s, ch |-> ch]
Paired(k) == pair[k] # NoKey
Free(s) == {ch \in Chan : ~Paired(KeyOf(s, ch))}
Sent(s, ch, kind) ==
    out' = [out EXCEPT ![s] = Append(@, [ch |-> ch, kind |-> kind])]
Unpair(k) == [pair EXCEPT ![k] = NoKey, ![pair[k]] = NoKey]

Init ==
    /\ pair = [k \in Key |-> NoKey]
    /\ up = [s \in Sides |-> TRUE]
    /\ out = [s \in Sides |-> <<>>]
    /\ cleared = {}
    /\ events = 0

\* --- what a neighbour sends -------------------------------------

\* A CALL REQUEST on a free channel, switched: a free channel on the
\* other neighbour, the two paired, the request sent on.
Switch(s, ch, ch2) ==
    /\ ~Paired(KeyOf(s, ch))
    /\ ch2 \in Free(Other(s))
    /\ pair' = [pair EXCEPT ![KeyOf(s, ch)] = KeyOf(Other(s), ch2),
                            ![KeyOf(Other(s), ch2)] = KeyOf(s, ch)]
    /\ Sent(Other(s), ch2, "CallRequest")
    /\ UNCHANGED <<up, cleared>>

\* A CALL REQUEST on a free channel, refused: no route, a call
\* looping back, no link to be had, or no free channel.
Refuse(s, ch) ==
    /\ ~Paired(KeyOf(s, ch))
    /\ Sent(s, ch, "ClearRequest")
    /\ UNCHANGED <<pair, up, cleared>>

\* A CALL REQUEST on a paired channel: the old pairing is over (F6FBB),
\* and the request is a new call, the next step's Switch or Refuse.
CallOnPaired(s, ch) ==
    LET k == KeyOf(s, ch) IN
    /\ Paired(k)
    /\ pair' = Unpair(k)
    /\ cleared' = cleared \ {k, pair[k]}
    /\ UNCHANGED <<up, out>>

\* Anything else on a paired channel goes to the partner under its
\* channel; a CLEAR CONFIRMATION ends the pairing as it goes.
Forward(s, ch, kind) ==
    LET k == KeyOf(s, ch) IN
    /\ Paired(k)
    /\ kind # "CallRequest"
    /\ Sent(pair[k].side, pair[k].ch, kind)
    /\ IF kind = "ClearConfirmation"
         THEN /\ pair' = Unpair(k)
              /\ cleared' = cleared \ {k, pair[k]}
         ELSE /\ pair' = pair
              /\ cleared' = IF kind = "ClearRequest"
                              THEN cleared \cup {k, pair[k]}
                              ELSE cleared
    /\ UNCHANGED up

\* A CLEAR REQUEST for a channel that is not paired is confirmed, as
\* Linux confirms it.
ClearForNoCall(s, ch) ==
    /\ ~Paired(KeyOf(s, ch))
    /\ Sent(s, ch, "ClearConfirmation")
    /\ UNCHANGED <<pair, up, cleared>>

\* Anything else for a channel that is not paired is dropped.
Dropped(s, ch, kind) ==
    /\ ~Paired(KeyOf(s, ch))
    /\ kind \in {"CallAccepted", "Data", "ClearConfirmation"}
    /\ UNCHANGED <<pair, up, out, cleared>>

\* --- the links ----------------------------------------------------

RECURSIVE Clears(_)
Clears(S) ==
    IF S = {} THEN <<>>
    ELSE LET p == CHOOSE p \in S : TRUE
         IN Append(Clears(S \ {p}), [ch |-> p.ch, kind |-> "ClearRequest"])

\* A neighbour's link goes: what waited for it is lost, every pairing
\* on it ends, and the partner of each is told the call is out of
\* order.
LinkDown(s) ==
    /\ up[s]
    /\ up' = [up EXCEPT ![s] = FALSE]
    /\ LET gone == {k \in Key : k.side = s /\ Paired(k)}
           partners == {pair[k] : k \in gone}
       IN /\ pair' = [k \in Key |->
                        IF k \in gone \/ k \in partners THEN NoKey ELSE pair[k]]
          /\ cleared' = cleared \ (gone \cup partners)
          /\ out' = [out EXCEPT ![s] = <<>>,
                                ![Other(s)] = @ \o Clears(partners)]

LinkUp(s) ==
    /\ ~up[s]
    /\ up' = [up EXCEPT ![s] = TRUE]
    /\ UNCHANGED <<pair, out, cleared>>

\* --- what a neighbour does with what it is sent -------------------

\* A neighbour answers a CLEAR REQUEST at the head of what it was sent
\* with a CLEAR CONFIRMATION on that channel, which this node handles
\* as it handles any: forwarded across the pairing, ending it, or
\* dropped for a channel that is not paired.
Answers(s) ==
    /\ Len(out[s]) > 0
    /\ Head(out[s]).kind = "ClearRequest"
    /\ LET ch == Head(out[s]).ch
           k == KeyOf(s, ch)
       IN IF Paired(k)
            THEN /\ out' = [out EXCEPT
                              ![s] = Tail(@),
                              ![Other(s)] = Append(@, [ch |-> pair[k].ch,
                                                        kind |-> "ClearConfirmation"])]
                 /\ pair' = Unpair(k)
                 /\ cleared' = cleared \ {k, pair[k]}
            ELSE /\ out' = [out EXCEPT ![s] = Tail(@)]
                 /\ UNCHANGED <<pair, cleared>>
    /\ UNCHANGED <<up, events>>

\* A neighbour reads anything else it was sent.
Reads(s) ==
    /\ Len(out[s]) > 0
    /\ Head(out[s]).kind # "ClearRequest"
    /\ out' = [out EXCEPT ![s] = Tail(@)]
    /\ UNCHANGED <<pair, up, cleared, events>>

\* --- the whole ------------------------------------------------------

Starts ==
    /\ events < MaxEvents
    /\ events' = events + 1
    /\ \/ \E s \in Sides, ch \in Chan:
            \/ \E ch2 \in Chan: Switch(s, ch, ch2)
            \/ Refuse(s, ch)
            \/ CallOnPaired(s, ch)
            \/ \E kind \in Kinds: Forward(s, ch, kind)
            \/ ClearForNoCall(s, ch)
            \/ \E kind \in Kinds: Dropped(s, ch, kind)
       \/ \E s \in Sides: LinkUp(s)
       \/ \E s \in Sides: LinkDown(s)

Next ==
    \/ Starts
    \/ \E s \in Sides: Answers(s) \/ Reads(s)

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ \A s \in Sides: WF_vars(Answers(s)) /\ WF_vars(Reads(s))

OutBounded == \A s \in Sides: Len(out[s]) <= MaxOut

\* --- what is checked --------------------------------------------------

\* A pairing joins a channel on one neighbour to a channel on the
\* other, both ways; a channel is paired with at most one.
Symmetric ==
    \A k \in Key:
        Paired(k) => /\ pair[k] \in Key
                     /\ pair[k].side = Other(k.side)
                     /\ pair[pair[k]] = k

\* A link going down leaves no pairing on it, and the partner of each
\* is sent a CLEAR REQUEST in the same step.
DownTellsPartners ==
    [][\A s \in Sides:
        (up[s] /\ ~up'[s]) =>
            \A k \in Key:
                (k.side = s /\ Paired(k)) =>
                    /\ pair'[k] = NoKey
                    /\ pair'[pair[k]] = NoKey
                    /\ \E i \in 1..Len(out'[Other(s)]):
                          out'[Other(s)][i] = [ch |-> pair[k].ch,
                                               kind |-> "ClearRequest"]]_vars

\* A pairing ends only when a CLEAR CONFIRMATION crosses it, a CALL
\* REQUEST lands on it, or a link goes.
EndsOnlyOnClearOrCallOrLoss ==
    [][\A k \in Key:
        (Paired(k) /\ pair'[k] = NoKey) =>
            \/ \E s \in Sides: up[s] /\ ~up'[s]
            \/ \E s \in Sides:
                 LET t == Other(s) IN
                 /\ Len(out'[t]) = Len(out[t]) + 1
                 /\ out'[t][Len(out'[t])].kind = "ClearConfirmation"
            \/ out' = out]_vars

\* Once a CLEAR REQUEST has been forwarded across a pairing, the
\* pairing ends.
ClearedEnds == \A k \in Key: [](k \in cleared => <>(~Paired(k)))

====
