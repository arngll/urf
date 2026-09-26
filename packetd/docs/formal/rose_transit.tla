---- MODULE rose_transit ----
\* Transit switching at one ROSE node: a call from one neighbor for
\* another node's address is switched onto a channel to a neighbor
\* the routes name, and the two channels are paired until the call is
\* cleared, a link goes or a neighbor restarts.  Matches src/rose.rs:
\* on_tapped's held and paired branches, switch_call, onward,
\* switch_to_next, refuse, end_transit, link_lost, on_channel_zero and
\* calls_lost.  The neighbors are Sides, each with a few channels; any
\* may send anything on any channel while its link is up, any link may
\* go down and come back, and any neighbor may restart its interface
\* while its link is up, which clears every call on it as X.25 has a
\* restart do.  This node's own calls are not modeled: they only make
\* a channel busy, which a pairing does too.
\*
\* A switched call not yet accepted has, on the side it was sent to,
\* the alternatives the routes name after that neighbor, of which any
\* subset may be left: those passed over, their links not to be had,
\* are not tried.  One with none left is not told apart from a call
\* accepted, since a refusal there crosses to the caller as any clear
\* does.  A network-level refusal where some are left, "No Path" or
\* "Out of Order" (W2VY, "The ROSE X.25 Packet Switch", Routing), is
\* confirmed and the call sent to an alternative with its link up and
\* a free channel, the caller's pairing moved to it, while neither side
\* has a clear out; only when none remains does the refusal cross to
\* the caller, as any clear does.  With Retry FALSE every refusal
\* crosses, as the code did before ukza-831.96.73, and
\* rose_transit_unretried.cfg shows NetClearOnlyWhenNoAlternative
\* fails.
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
\* What is checked is safety: a pairing is symmetric, joins channels
\* on two different neighbors, and never doubles a channel; a channel
\* with alternatives left is paired, and they name neither end; every
\* CLEAR REQUEST not yet answered is on a channel that is clearing or
\* held, so none is paired again before its confirmation, and no
\* channel has two out at once; a neighbor whose calls are lost, its
\* link gone or its interface restarted, is left no pairing, and the
\* step sends exactly one CLEAR REQUEST to each partner that had none
\* out; a pairing ends only when a CLEAR CONFIRMATION crosses it or is
\* sent on it, a CALL REQUEST lands on it, or its calls are lost; and a
\* network-level refusal reaches the caller only when no alternative
\* remains.  And liveness: once a CLEAR REQUEST is out on a paired
\* channel, the pairing ends, and a held channel is freed, given that
\* a neighbor answers a clear it is sent and reads what it is sent.  A
\* neighbor's CLEAR CONFIRMATION on a held or clearing channel is its
\* answer, Answers; it sends none there otherwise.
\*
\* The neighbors' answers do not count as events, so the count that
\* bounds the state space bounds what the neighbors start, not what
\* they must finish.  It bounds what waits for a link too: a start
\* sends at most N packets to each neighbor and an answer only moves
\* one, so no constraint on what waits cuts a behavior short.
\*
\* To check: tlc -deadlock -config rose_transit.cfg rose_transit

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Sides,      \* the neighbors
    N,          \* channels per neighbor
    MaxEvents,  \* bound on what the neighbors and the links start
    Retry       \* whether a network-level refusal tries an alternative

ASSUME Cardinality(Sides) >= 2 /\ N >= 1 /\ MaxEvents >= 1
ASSUME Retry \in BOOLEAN

Chan == 1..N
Key == [side: Sides, ch: Chan]
Kinds == {"CallRequest", "CallAccepted", "Data", "ClearRequest",
          "ClearConfirmation"}
Packet == [ch: Chan, kind: Kinds]
\* Not a Key: channel 0 is the restart channel.
NoKey == [side |-> CHOOSE s \in Sides : TRUE, ch |-> 0]

VARIABLES
    pair,       \* each channel's partner, or NoKey
    up,         \* whether each neighbor's link is up
    out,        \* what has been sent to each neighbor, oldest first
    clearing,   \* the paired channels a CLEAR REQUEST is out to
    held,       \* the channels with a CLEAR REQUEST out and no pairing
    alts,       \* each channel's alternatives left, while its call is not yet accepted
    lost,       \* the neighbor whose calls this step lost, or "none": a ghost
    refused,    \* the channel whose network-level refusal this step sent back, or NoKey: a ghost
    events

vars == <<pair, up, out, clearing, held, alts, lost, refused, events>>

TypeOK ==
    /\ pair \in [Key -> Key \cup {NoKey}]
    /\ up \in [Sides -> BOOLEAN]
    /\ out \in [Sides -> Seq(Packet)]
    /\ clearing \subseteq Key
    /\ held \subseteq Key
    /\ alts \in [Key -> SUBSET Sides]
    /\ lost \in Sides \cup {"none"}
    /\ refused \in Key \cup {NoKey}
    /\ events \in 0..MaxEvents

KeyOf(s, ch) == [side |-> s, ch |-> ch]
Paired(k) == pair[k] # NoKey
Free(s) == {ch \in Chan : ~Paired(KeyOf(s, ch)) /\ KeyOf(s, ch) \notin held}
Sent(s, ch, kind) ==
    out' = [out EXCEPT ![s] = Append(@, [ch |-> ch, kind |-> kind])]
Unpair(k) == [pair EXCEPT ![k] = NoKey, ![pair[k]] = NoKey]

\* The pairing of k is over: both sides are free, but a partner a
\* clear is out to is held until it is confirmed (end_transit), and
\* neither side has alternatives left.
EndPairing(k) ==
    /\ pair' = Unpair(k)
    /\ clearing' = clearing \ {k, pair[k]}
    /\ held' = IF pair[k] \in clearing THEN held \cup {pair[k]} ELSE held
    /\ alts' = [alts EXCEPT ![k] = {}, ![pair[k]] = {}]

\* A switched call not yet accepted with alternatives left on k.
Pending(k) == alts[k] # {}

\* The alternatives channel k could go to now: a neighbor
\* left to it whose link is up with a channel free (next_leg).
Reachable(k) == {t \in alts[k] : up[t] /\ Free(t) # {}}

Init ==
    /\ pair = [k \in Key |-> NoKey]
    /\ up = [s \in Sides |-> TRUE]
    /\ out = [s \in Sides |-> <<>>]
    /\ clearing = {}
    /\ held = {}
    /\ alts = [k \in Key |-> {}]
    /\ lost = "none"
    /\ refused = NoKey
    /\ events = 0

\* --- what a neighbor sends -------------------------------------

\* A CALL REQUEST on a free channel, switched: a free channel on
\* another neighbor, whose link is up (one open_link places counts as
\* LinkUp first; one it cannot place is passed over, and none left is
\* Refuse's out of order), the two paired, the request sent on, and
\* the channel there given the alternatives left after it.
Switch(s, ch, t, ch2) ==
    LET k2 == KeyOf(t, ch2) IN
    /\ t # s
    /\ up[t]
    /\ ch \in Free(s)
    /\ ch2 \in Free(t)
    /\ pair' = [pair EXCEPT ![KeyOf(s, ch)] = k2, ![k2] = KeyOf(s, ch)]
    /\ Sent(t, ch2, "CallRequest")
    /\ \E rest \in SUBSET (Sides \ {s, t}) : alts' = [alts EXCEPT ![k2] = rest]
    /\ UNCHANGED <<up, clearing, held>>

\* A CALL REQUEST on a free channel, refused: no route, a call
\* looping back, no link to be had, or no free channel.  The channel
\* is held until the refusal is confirmed.
Refuse(s, ch) ==
    /\ ch \in Free(s)
    /\ Sent(s, ch, "ClearRequest")
    /\ held' = held \cup {KeyOf(s, ch)}
    /\ UNCHANGED <<pair, up, clearing, alts>>

\* The very call a pairing was made for, back on one of its channels
\* with no clear out: a loop, refused not obtainable with the pairing
\* kept (Linux rose_same_call); the channel is clearing.
LoopOnPaired(s, ch) ==
    LET k == KeyOf(s, ch) IN
    /\ Paired(k)
    /\ k \notin clearing
    /\ Sent(s, ch, "ClearRequest")
    /\ clearing' = clearing \cup {k}
    /\ UNCHANGED <<pair, up, held, alts>>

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
\* the pairing as it goes.  CALL ACCEPTED, or a clear this node does
\* not try an alternative on, ends the trying (onward).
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
              /\ alts' = IF kind \in {"CallAccepted", "ClearRequest"}
                           THEN [alts EXCEPT ![k] = {}]
                           ELSE alts
    /\ UNCHANGED up

\* A network-level refusal on a channel with alternatives left, neither
\* side of the pairing having a clear out: confirmed, and the call sent
\* on to an alternative that can take it, the caller's pairing moved to
\* that channel, which is given the alternatives after it
\* (switch_to_next); with
\* none, or with Retry FALSE, it crosses to the caller as any clear
\* does, and the step names the channel it came on.
NetRefusal(s, ch) ==
    LET k == KeyOf(s, ch)
        c == pair[k]
    IN
    /\ Pending(k)
    /\ k \notin clearing
    /\ c \notin clearing
    /\ IF Retry /\ Reachable(k) # {}
         THEN \E t \in Reachable(k), ch2 \in Chan :
                LET k2 == KeyOf(t, ch2) IN
                /\ ch2 \in Free(t)
                /\ pair' = [pair EXCEPT ![k] = NoKey, ![c] = k2, ![k2] = c]
                /\ out' = [out EXCEPT
                             ![s] = Append(@, [ch |-> ch, kind |-> "ClearConfirmation"]),
                             ![t] = Append(@, [ch |-> ch2, kind |-> "CallRequest"])]
                /\ \E rest \in SUBSET (alts[k] \ {t}) :
                     alts' = [alts EXCEPT ![k] = {}, ![k2] = rest]
                /\ refused' = NoKey
                /\ UNCHANGED <<up, clearing, held>>
         ELSE /\ Forward(s, ch, "ClearRequest")
              /\ refused' = k

\* A CLEAR REQUEST for a free channel is confirmed, as Linux confirms
\* it.
ClearForNoCall(s, ch) ==
    /\ ch \in Free(s)
    /\ Sent(s, ch, "ClearConfirmation")
    /\ UNCHANGED <<pair, up, clearing, held, alts>>

\* Anything else for a free channel is dropped.
Dropped(s, ch, kind) ==
    /\ ch \in Free(s)
    /\ kind \in {"CallAccepted", "Data", "ClearConfirmation"}
    /\ UNCHANGED <<pair, up, out, clearing, held, alts>>

\* What arrives on a held channel, or a CALL REQUEST or a second
\* CLEAR REQUEST on a clearing one, is dropped.
Ignored(s, ch, kind) ==
    LET k == KeyOf(s, ch) IN
    /\ \/ k \in held /\ kind # "ClearConfirmation"
       \/ k \in clearing /\ kind = "CallRequest"
       \/ Paired(k) /\ pair[k] \in clearing /\ kind = "ClearRequest"
    /\ UNCHANGED <<pair, up, out, clearing, held, alts>>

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
       /\ out' = [t \in Sides |->
                    IF t = s THEN <<>>
                    ELSE out[t] \o Clears({p \in partners \ clearing : p.side = t})]
       /\ alts' = [k \in Key |-> IF k \in gone \cup partners THEN {} ELSE alts[k]]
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
    /\ UNCHANGED <<pair, out, clearing, held, alts>>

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
                              ![pair[k].side] = Append(@, [ch |-> pair[k].ch,
                                                            kind |-> "ClearConfirmation"])]
                 /\ EndPairing(k)
            ELSE /\ out' = [out EXCEPT ![s] = Tail(@)]
                 /\ held' = held \ {k}
                 /\ UNCHANGED <<pair, clearing, alts>>
    /\ UNCHANGED <<up, events>>
    /\ lost' = "none"
    /\ refused' = NoKey

\* A neighbor reads anything else it was sent.
Reads(s) ==
    /\ up[s]
    /\ Len(out[s]) > 0
    /\ Head(out[s]).kind # "ClearRequest"
    /\ out' = [out EXCEPT ![s] = Tail(@)]
    /\ UNCHANGED <<pair, up, clearing, held, alts, events>>
    /\ lost' = "none"
    /\ refused' = NoKey

\* --- the whole ------------------------------------------------------

\* A neighbor sends only over its link, which is up: the code adopts a
\* neighbor's link with the first frame off it (neighbor_of).
Starts ==
    /\ events < MaxEvents
    /\ events' = events + 1
    /\ \/ \E s \in Sides: (LinkDown(s) \/ NeighborRestart(s)) /\ refused' = NoKey
       \/ /\ lost' = "none"
          /\ \/ \E s \in Sides, ch \in Chan:
                  /\ up[s]
                  /\ \/ NetRefusal(s, ch)
                     \/ /\ refused' = NoKey
                        /\ \/ \E t \in Sides, ch2 \in Chan: Switch(s, ch, t, ch2)
                           \/ Refuse(s, ch)
                           \/ CallOnPaired(s, ch)
                           \/ LoopOnPaired(s, ch)
                           \/ \E kind \in Kinds: Forward(s, ch, kind)
                           \/ ClearForNoCall(s, ch)
                           \/ \E kind \in Kinds: Dropped(s, ch, kind)
                           \/ \E kind \in Kinds: Ignored(s, ch, kind)
             \/ \E s \in Sides: LinkUp(s) /\ refused' = NoKey

Next ==
    \/ Starts
    \/ \E s \in Sides: Answers(s) \/ Reads(s)

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ \A s \in Sides: WF_vars(Answers(s)) /\ WF_vars(Reads(s))

\* --- what is checked --------------------------------------------------

\* A pairing joins channels on two different neighbors, both ways; a
\* channel is paired with at most one.
Symmetric ==
    \A k \in Key:
        Paired(k) => /\ pair[k] \in Key
                     /\ pair[k].side # k.side
                     /\ pair[pair[k]] = k

\* A channel with alternatives left is paired, and none of them is
\* either end of the pairing.
PendingIsPaired ==
    \A k \in Key :
        Pending(k) => /\ Paired(k)
                      /\ k.side \notin alts[k]
                      /\ pair[k].side \notin alts[k]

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
\* restarted, is left no pairing, and what each other neighbor was
\* sent gains, in that step, exactly one CLEAR REQUEST for each of its
\* partners that had none out already, and nothing else.
LossTellsPartners ==
    [][\A s \in Sides:
        lost' = s =>
            LET gone == {k \in Key : k.side = s /\ Paired(k)}
            IN /\ \A k \in gone : pair'[k] = NoKey /\ pair'[pair[k]] = NoKey
               /\ \A t \in Sides \ {s} :
                    LET told == {pair[k] : k \in gone} \ clearing
                        mine == {p \in told : p.side = t}
                        added == Len(out'[t]) - Len(out[t])
                    IN /\ added = Cardinality(mine)
                       /\ SubSeq(out'[t], 1, Len(out[t])) = out[t]
                       /\ \A p \in mine :
                            \E i \in 1..added :
                                out'[t][Len(out[t]) + i] = [ch |-> p.ch, kind |-> "ClearRequest"]]_vars

\* A pairing ends only when a CLEAR CONFIRMATION crosses it or is sent
\* on it, a CALL REQUEST lands on it, or its calls are lost.
EndsOnlyOnClearOrCallOrLoss ==
    [][\A k \in Key:
        (Paired(k) /\ pair'[k] = NoKey) =>
            \/ \E s \in Sides: lost' = s
            \/ \E t \in Sides:
                 /\ Len(out'[t]) >= Len(out[t]) + 1
                 /\ \E i \in Len(out[t]) + 1..Len(out'[t]) :
                      out'[t][i].kind = "ClearConfirmation"
            \/ out' = out]_vars

\* A network-level refusal reaches the caller only when no alternative
\* is left that could take the call.
NetClearOnlyWhenNoAlternative ==
    [][\A k \in Key : refused' = k => Reachable(k) = {}]_vars

\* Once a CLEAR REQUEST is out on a paired channel, the pairing ends.
ClearedEnds == \A k \in Key: [](k \in clearing => <>(~Paired(k)))

\* A held channel is freed.
HeldIsFreed == \A k \in Key: [](k \in held => <>(k \notin held))

====
