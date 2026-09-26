---- MODULE rose_transit ----
\* Transit switching at one ROSE node: a call from one neighbor for
\* another node's address is switched onto a channel to the neighbor
\* the routes name, and the two channels are paired until the call is
\* cleared, a link goes or a neighbor restarts.  Matches src/rose.rs:
\* on_tapped's held and paired branches, switch_call, refuse,
\* end_transit, link_lost, on_channel_zero and calls_lost.  Two
\* neighbors, L and R, each with a few channels; either may send
\* anything on any channel while its link is up, either link may go
\* down and come back, and either neighbor may restart its interface
\* while its link is up, which clears every call on it as X.25 has a
\* restart do.  This node's own calls are not modeled: they only make
\* a channel busy, which a pairing does too.
\*
\* A channel this node has sent a CLEAR REQUEST on is not free until
\* the neighbor confirms it, or the confirmation would end whatever
\* call was placed on the channel since.  A paired channel a clear has
\* gone to, forwarded across the pairing or this node's refusal of the
\* call come back on it, is clearing; a channel with a clear out and
\* no pairing, a refusal or the other side of a pairing that ended
\* with its clear out, is held, as Linux holds the half route.  X.25
\* has a DCE awaiting a clear confirmation drop the rest, and this
\* node drops everything else that arrives on either, a CALL REQUEST
\* included, and sends no second clear on a channel that has one out.
\*
\* What is checked is safety: a pairing is symmetric, joins a
\* channel on one neighbor to a channel on the other, and never
\* doubles a channel; every CLEAR REQUEST not yet answered is on a
\* channel that is clearing or held, so none is paired again before
\* its confirmation, and no channel has two out at once; a neighbor
\* whose calls are lost, its link gone or its interface restarted,
\* is left no pairing, and the step sends exactly one CLEAR REQUEST
\* to each partner that had none out; and a pairing ends only when
\* a CLEAR CONFIRMATION crosses it, a CALL REQUEST lands on it, or
\* its calls are lost.  And liveness: once a CLEAR REQUEST is out on
\* a paired channel, the pairing ends, and a held channel is freed,
\* given that a neighbor answers a clear it is sent and reads what
\* it is sent.  A neighbor's CLEAR CONFIRMATION on a held or clearing
\* channel is its answer, Answers; it sends none there otherwise.
\*
\* The neighbors' answers do not count as events, so the count that
\* bounds the state space bounds what the neighbors start, not what
\* they must finish.  It bounds what waits for a link too: a start
\* sends at most N packets and an answer only moves one, so no
\* constraint on what waits cuts a behavior short.
\*
\* To check: tlc -deadlock -config rose_transit.cfg rose_transit

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    N,          \* channels per neighbor
    MaxEvents   \* bound on what the neighbors and the links start

ASSUME N >= 1 /\ MaxEvents >= 1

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
    up,         \* whether each neighbor's link is up
    out,        \* what has been sent to each neighbor, oldest first
    clearing,   \* the paired channels a CLEAR REQUEST is out to
    held,       \* the channels with a CLEAR REQUEST out and no pairing
    lost,       \* the neighbor whose calls this step lost, or "none": a ghost
    events

vars == <<pair, up, out, clearing, held, lost, events>>

TypeOK ==
    /\ pair \in [Key -> Key \cup {NoKey}]
    /\ up \in [Sides -> BOOLEAN]
    /\ out \in [Sides -> Seq(Packet)]
    /\ clearing \subseteq Key
    /\ held \subseteq Key
    /\ lost \in Sides \cup {"none"}
    /\ events \in 0..MaxEvents

KeyOf(s, ch) == [side |-> s, ch |-> ch]
Paired(k) == pair[k] # NoKey
Free(s) == {ch \in Chan : ~Paired(KeyOf(s, ch)) /\ KeyOf(s, ch) \notin held}
Sent(s, ch, kind) ==
    out' = [out EXCEPT ![s] = Append(@, [ch |-> ch, kind |-> kind])]
Unpair(k) == [pair EXCEPT ![k] = NoKey, ![pair[k]] = NoKey]

\* The pairing of k is over: both sides are free, but a partner a
\* clear is out to is held until it is confirmed (end_transit).
EndPairing(k) ==
    /\ pair' = Unpair(k)
    /\ clearing' = clearing \ {k, pair[k]}
    /\ held' = IF pair[k] \in clearing THEN held \cup {pair[k]} ELSE held

Init ==
    /\ pair = [k \in Key |-> NoKey]
    /\ up = [s \in Sides |-> TRUE]
    /\ out = [s \in Sides |-> <<>>]
    /\ clearing = {}
    /\ held = {}
    /\ lost = "none"
    /\ events = 0

\* --- what a neighbor sends -------------------------------------

\* A CALL REQUEST on a free channel, switched: a free channel on the
\* other neighbor, whose link is up (one open_link places counts as
\* LinkUp first; one it cannot place is Refuse's out of order), the
\* two paired, the request sent on.
Switch(s, ch, ch2) ==
    /\ up[Other(s)]
    /\ ch \in Free(s)
    /\ ch2 \in Free(Other(s))
    /\ pair' = [pair EXCEPT ![KeyOf(s, ch)] = KeyOf(Other(s), ch2),
                            ![KeyOf(Other(s), ch2)] = KeyOf(s, ch)]
    /\ Sent(Other(s), ch2, "CallRequest")
    /\ UNCHANGED <<up, clearing, held>>

\* A CALL REQUEST on a free channel, refused: no route, a call
\* looping back, no link to be had, or no free channel.  The channel
\* is held until the refusal is confirmed.
Refuse(s, ch) ==
    /\ ch \in Free(s)
    /\ Sent(s, ch, "ClearRequest")
    /\ held' = held \cup {KeyOf(s, ch)}
    /\ UNCHANGED <<pair, up, clearing>>

\* The very call a pairing was made for, back on one of its channels
\* with no clear out: a loop, refused not obtainable with the pairing
\* kept (Linux rose_same_call); the channel is clearing.
LoopOnPaired(s, ch) ==
    LET k == KeyOf(s, ch) IN
    /\ Paired(k)
    /\ k \notin clearing
    /\ Sent(s, ch, "ClearRequest")
    /\ clearing' = clearing \cup {k}
    /\ UNCHANGED <<pair, up, held>>

\* Any other CALL REQUEST on a paired channel no clear is out on: the
\* old pairing is over (F6FBB), and the request is a new call, the
\* next step's Switch or Refuse.
CallOnPaired(s, ch) ==
    LET k == KeyOf(s, ch) IN
    /\ Paired(k)
    /\ k \notin clearing
    /\ EndPairing(k)
    /\ UNCHANGED <<up, out>>

\* Anything else on a paired channel goes to the partner under its
\* channel, but a second clear for a partner with one out; a CLEAR
\* REQUEST makes the partner clearing, and a CLEAR CONFIRMATION ends
\* the pairing as it goes.
Forward(s, ch, kind) ==
    LET k == KeyOf(s, ch) IN
    /\ Paired(k)
    /\ kind # "CallRequest"
    /\ ~(kind = "ClearRequest" /\ pair[k] \in clearing)
    /\ ~(kind = "ClearConfirmation" /\ k \in clearing)
    /\ Sent(pair[k].side, pair[k].ch, kind)
    /\ IF kind = "ClearConfirmation"
         THEN EndPairing(k)
         ELSE /\ pair' = pair
              /\ held' = held
              /\ clearing' = IF kind = "ClearRequest"
                               THEN clearing \cup {pair[k]}
                               ELSE clearing
    /\ UNCHANGED up

\* A CLEAR REQUEST for a free channel is confirmed, as Linux confirms
\* it.
ClearForNoCall(s, ch) ==
    /\ ch \in Free(s)
    /\ Sent(s, ch, "ClearConfirmation")
    /\ UNCHANGED <<pair, up, clearing, held>>

\* Anything else for a free channel is dropped.
Dropped(s, ch, kind) ==
    /\ ch \in Free(s)
    /\ kind \in {"CallAccepted", "Data", "ClearConfirmation"}
    /\ UNCHANGED <<pair, up, out, clearing, held>>

\* What arrives on a held channel, or a CALL REQUEST or a second
\* CLEAR REQUEST on a clearing one, is dropped.
Ignored(s, ch, kind) ==
    LET k == KeyOf(s, ch) IN
    /\ \/ k \in held /\ kind # "ClearConfirmation"
       \/ k \in clearing /\ kind = "CallRequest"
       \/ Paired(k) /\ pair[k] \in clearing /\ kind = "ClearRequest"
    /\ UNCHANGED <<pair, up, out, clearing, held>>

\* --- the links ----------------------------------------------------

RECURSIVE Clears(_)
Clears(S) ==
    IF S = {} THEN <<>>
    ELSE LET p == CHOOSE p \in S : TRUE
         IN Append(Clears(S \ {p}), [ch |-> p.ch, kind |-> "ClearRequest"])

\* Every call on neighbor s is over: what waited for it is dropped
\* with what was held on it, every pairing on it ends, and the partner
\* of each is held, told the call is out of order unless a clear is
\* out to it already (calls_lost).
CallsLost(s) ==
    LET gone == {k \in Key : k.side = s /\ Paired(k)}
        partners == {pair[k] : k \in gone}
    IN /\ pair' = [k \in Key |->
                     IF k \in gone \/ k \in partners THEN NoKey ELSE pair[k]]
       /\ clearing' = clearing \ (gone \cup partners)
       /\ held' = {k \in held : k.side # s} \cup partners
       /\ out' = [out EXCEPT ![s] = <<>>,
                             ![Other(s)] = @ \o Clears(partners \ clearing)]
       /\ lost' = s

\* A neighbor's link goes, and every call on it with it.
LinkDown(s) ==
    /\ up[s]
    /\ up' = [up EXCEPT ![s] = FALSE]
    /\ CallsLost(s)

\* A neighbor restarts its live interface, which clears every call on
\* it as X.25 has a restart do.  The neighbor ignores what it was sent
\* before it has our confirmation, as X.25 has a DTE awaiting one do,
\* so what waited for it counts as dropped.  A restart that answers or
\* crosses ours on a link just up is not this: no call is on it yet.
NeighborRestart(s) ==
    /\ up[s]
    /\ UNCHANGED up
    /\ CallsLost(s)

LinkUp(s) ==
    /\ ~up[s]
    /\ up' = [up EXCEPT ![s] = TRUE]
    /\ UNCHANGED <<pair, out, clearing, held>>

\* --- what a neighbor does with what it is sent -------------------

\* A neighbor answers a CLEAR REQUEST at the head of what it was sent
\* with a CLEAR CONFIRMATION on that channel, which this node handles
\* as it handles any: forwarded across the pairing, ending it, or
\* freeing a held channel.
Answers(s) ==
    /\ up[s]
    /\ Len(out[s]) > 0
    /\ Head(out[s]).kind = "ClearRequest"
    /\ LET ch == Head(out[s]).ch
           k == KeyOf(s, ch)
       IN IF Paired(k)
            THEN /\ out' = [out EXCEPT
                              ![s] = Tail(@),
                              ![Other(s)] = Append(@, [ch |-> pair[k].ch,
                                                        kind |-> "ClearConfirmation"])]
                 /\ EndPairing(k)
            ELSE /\ out' = [out EXCEPT ![s] = Tail(@)]
                 /\ held' = held \ {k}
                 /\ UNCHANGED <<pair, clearing>>
    /\ UNCHANGED <<up, events>>
    /\ lost' = "none"

\* A neighbor reads anything else it was sent.
Reads(s) ==
    /\ up[s]
    /\ Len(out[s]) > 0
    /\ Head(out[s]).kind # "ClearRequest"
    /\ out' = [out EXCEPT ![s] = Tail(@)]
    /\ UNCHANGED <<pair, up, clearing, held, events>>
    /\ lost' = "none"

\* --- the whole ------------------------------------------------------

\* A neighbor sends only over its link, which is up: the code adopts a
\* neighbor's link with the first frame off it (neighbor_of).
Starts ==
    /\ events < MaxEvents
    /\ events' = events + 1
    /\ \/ \E s \in Sides: LinkDown(s) \/ NeighborRestart(s)
       \/ /\ lost' = "none"
          /\ \/ \E s \in Sides, ch \in Chan:
                  /\ up[s]
                  /\ \/ \E ch2 \in Chan: Switch(s, ch, ch2)
                     \/ Refuse(s, ch)
                     \/ CallOnPaired(s, ch)
                     \/ LoopOnPaired(s, ch)
                     \/ \E kind \in Kinds: Forward(s, ch, kind)
                     \/ ClearForNoCall(s, ch)
                     \/ \E kind \in Kinds: Dropped(s, ch, kind)
                     \/ \E kind \in Kinds: Ignored(s, ch, kind)
             \/ \E s \in Sides: LinkUp(s)

Next ==
    \/ Starts
    \/ \E s \in Sides: Answers(s) \/ Reads(s)

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ \A s \in Sides: WF_vars(Answers(s)) /\ WF_vars(Reads(s))

\* --- what is checked --------------------------------------------------

\* A pairing joins a channel on one neighbor to a channel on the
\* other, both ways; a channel is paired with at most one.
Symmetric ==
    \A k \in Key:
        Paired(k) => /\ pair[k] \in Key
                     /\ pair[k].side = Other(k.side)
                     /\ pair[pair[k]] = k

\* The CLEAR REQUESTs out to s on channel ch.
ClearsOut(s, ch) ==
    {i \in 1..Len(out[s]) : out[s][i] = [ch |-> ch, kind |-> "ClearRequest"]}

\* A neighbor whose link is down has no pairing, no held channel and
\* nothing waiting for it.
DownIsEmpty ==
    \A s \in Sides :
        ~up[s] => /\ out[s] = <<>>
                  /\ \A k \in Key : k.side = s => ~Paired(k) /\ k \notin held

\* Every CLEAR REQUEST not yet answered is on a channel clearing or
\* held, and so is not paired again until its confirmation; each such
\* channel has exactly one out.
ClearsAreHeld ==
    /\ clearing \subseteq {k \in Key : Paired(k)}
    /\ \A k \in held : ~Paired(k)
    /\ \A k \in Key :
         Cardinality(ClearsOut(k.side, k.ch)) = IF k \in clearing \cup held THEN 1 ELSE 0

\* A neighbor whose calls are lost, its link gone or its interface
\* restarted, is left no pairing, and what the other neighbor was sent
\* gains, in that step, exactly one CLEAR REQUEST for each partner that
\* had none out already, and nothing else.
LossTellsPartners ==
    [][\A s \in Sides:
        lost' = s =>
            LET t == Other(s)
                gone == {k \in Key : k.side = s /\ Paired(k)}
                told == {pair[k] : k \in gone} \ clearing
                added == Len(out'[t]) - Len(out[t])
            IN /\ \A k \in gone : pair'[k] = NoKey /\ pair'[pair[k]] = NoKey
               /\ added = Cardinality(told)
               /\ SubSeq(out'[t], 1, Len(out[t])) = out[t]
               /\ \A p \in told :
                    \E i \in 1..added :
                        out'[t][Len(out[t]) + i] = [ch |-> p.ch, kind |-> "ClearRequest"]]_vars

\* A pairing ends only when a CLEAR CONFIRMATION crosses it, a CALL
\* REQUEST lands on it, or its calls are lost.
EndsOnlyOnClearOrCallOrLoss ==
    [][\A k \in Key:
        (Paired(k) /\ pair'[k] = NoKey) =>
            \/ \E s \in Sides: lost' = s
            \/ \E s \in Sides:
                 LET t == Other(s) IN
                 /\ Len(out'[t]) = Len(out[t]) + 1
                 /\ out'[t][Len(out'[t])].kind = "ClearConfirmation"
            \/ out' = out]_vars

\* Once a CLEAR REQUEST is out on a paired channel, the pairing ends.
ClearedEnds == \A k \in Key: [](k \in clearing => <>(~Paired(k)))

\* A held channel is freed.
HeldIsFreed == \A k \in Key: [](k \in held => <>(k \notin held))

====
