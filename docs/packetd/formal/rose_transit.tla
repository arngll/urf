---- MODULE rose_transit ----
\* Transit switching at one ROSE node: a call from one neighbor for
\* another node's address is switched onto a channel to a neighbor
\* the routes name, and the two channels are paired until the call is
\* cleared, a link goes or a neighbor restarts.  Matches src/rose.rs:
\* on_neighbors_frame's held, paired and free branches, switch_call,
\* call_on_switched, onward, ask_next, refuse, end_transit,
\* link_lost, on_channel_zero and calls_lost.  The neighbors are Sides,
\* each with a few channels; any may send anything on any channel while its link is up, any link may
\* go down and come back, and any neighbor may restart its interface
\* while its link is up, which clears every call on it as X.25 has a
\* restart do.  This node's own calls are not modeled: they only make
\* a channel busy, which a pairing does too.
\*
\* A switched call not yet accepted has, on the side it was sent to,
\* the alternatives the routes name after that neighbor, of which any
\* subset may be left: those passed over, their links not to be had,
\* are not tried.  Nor is one marked out of order: a neighbor whose
\* link fails or cannot be placed is marked so (W2VY:
\* the most preferred switch "that is not listed as Out of Order";
\* forget_link, next_leg), until its link comes up or the period
\* runs out (Unmark).  With none left a refusal there crosses to the
\* caller as any clear does.  A network-level refusal where some are
\* left, "No Path" or "Out of Order" (W2VY, "The ROSE X.25 Packet Switch", Routing), is
\* confirmed and the call sent to an alternative with its link up and
\* a free channel, the caller's pairing moved to it, while neither side
\* has a clear out; only when none remains does the refusal cross to
\* the caller, as any clear does.  With Retry FALSE every refusal
\* crosses, as the code did before ukza-831.96.73, and
\* rose_transit_unretried.cfg shows NetClearOnlyWhenNoAlternative
\* fails.  A neighbor whose calls are lost before it accepts one has
\* not established network-level communications, which W2VY's switch
\* takes as the neighbor out of order: the call goes to an alternative
\* the same way, and only when none can take it is the caller told.
\* With RetryOnLoss FALSE the caller is told at once, as the code did
\* before ukza-831.96.76, and rose_transit_lost_unretried.cfg shows
\* LossTriesAnAlternative fails.
\*
\* The channel a call was sent to is trying until the neighbor accepts
\* or refuses it.  A CALL REQUEST there is a call collision (X.25, state
\* p3): the call sent goes to an alternative, or its caller is cleared,
\* and the neighbor's is taken.  A CALL REQUEST on a paired channel in
\* any other state is not valid there: it is discarded, and both halves
\* are cleared, but for one that has a clear out already.
\*
\* On a free channel a CLEAR REQUEST is confirmed, and anything else but
\* a CALL REQUEST, a CLEAR CONFIRMATION included, is answered with a
\* CLEAR REQUEST and the channel held.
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
\* included, and sends no second clear on a channel that has one out;
\* but a CLEAR REQUEST crossing this node's on a held channel ends the
\* call there, nothing being sent, and the channel is crossed: the
\* neighbor may never confirm the clear it was sent, and its CALL REQUEST
\* there is taken.  Another CLEAR REQUEST on a crossed channel is
\* confirmed as on a free one.  Anything else but a CLEAR CONFIRMATION
\* clears a crossed channel again, which is rose_call.tla's Unfit and is
\* taken for dropped here.  That is a neighbor with the
\* confirms-collisions option.  Without it the channel is free as soon
\* as the clears cross, and a confirmation that arrives afterwards is
\* answered as on any free channel; the model has the option on.
\* A neighbor may drop the clear on any channel, clearing or held, crossed
\* or not, as a Linux node drops one for a call it no longer has; the
\* channel is then unconfirmed, and stays so if its pairing ends and it is
\* held.  T3 running out frees it, and the clear is not sent again
\* (never_confirmed).  If the channel is paired the pairing ends: the
\* partner, whose clear it was, is sent the CLEAR CONFIRMATION it waits
\* for, or, when the clear refused a loop, is handled as when the refusal
\* is confirmed.  T3 is taken to outlast the neighbor's reading of
\* the clear, so it runs out only on an unconfirmed channel.  A
\* confirmation that comes later still is one on a free channel or on
\* the next call's, which a neighbor may send at any time.  A link
\* delivers in order, so it comes before the neighbor accepts or refuses
\* a call this node sent on the channel since, and it is dropped while
\* the channel is trying (confirms_an_earlier_clear).  A channel
\* held because its call was dropped unanswered has no clear out and no
\* T3, and is not modeled.
\*
\* Left out are resets, interrupts and the numbers of Data packets.  The
\* switch resets both halves of a call for a Data packet it may not
\* pass, which ends no pairing, and drops a packet with no type.
\*
\* What is checked is safety: a pairing is symmetric, joins channels
\* on two different neighbors, and never doubles a channel; a channel
\* that is trying is paired, and one with alternatives left is trying,
\* and they name neither end; every CLEAR REQUEST not yet answered is on a channel that is clearing or
\* held, so none is paired again before its confirmation, and no
\* channel has two out at once; a neighbor whose calls are lost, its
\* link gone or its interface restarted, is left no pairing, and the
\* step sends exactly one CLEAR REQUEST to each partner left unpaired
\* that had none out and a CALL REQUEST for each call moved to an
\* alternative; a pairing ends only when a CLEAR CONFIRMATION crosses
\* it or is sent on it, a CALL REQUEST lands on it, its calls are
\* lost, or T3 runs out on a loop's refusal; no CLEAR CONFIRMATION
\* reaches the caller while its call is trying with no clear out there;
\* and a network-level refusal, or a loss before CALL ACCEPTED,
\* reaches the caller only when no alternative remains.  And liveness:
\* once a CLEAR REQUEST is out on a paired channel, the pairing ends,
\* and a held channel is freed, given only that a neighbor reads what it
\* is sent.  A neighbor's CLEAR
\* CONFIRMATION on a held or clearing channel is its answer, Answers;
\* it sends none there otherwise.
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
    Retry,      \* whether a network-level refusal tries an alternative
    RetryOnLoss, \* whether a call lost before acceptance tries one
    ForwardsLoop

ASSUME Cardinality(Sides) >= 2 /\ N >= 1 /\ MaxEvents >= 1
ASSUME Retry \in BOOLEAN /\ RetryOnLoss \in BOOLEAN /\ ForwardsLoop \in BOOLEAN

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
    crossed,
    unconfirmed, \* the channels clearing or held whose CLEAR REQUEST the neighbor dropped
    trying,     \* the channels a call was sent to and is not yet accepted on
    alts,       \* each channel's alternatives left, while its call is not yet accepted
    lost,       \* the neighbor whose calls this step lost, or "none": a ghost
    refused,    \* the channel whose network-level refusal this step sent back, or NoKey: a ghost
    marked,     \* the neighbors marked out of order
    looped,
    landed,
    crossing,
    events

vars == <<pair, up, out, clearing, held, crossed, unconfirmed, trying, alts, lost, refused, marked, looped, landed, crossing, events>>

TypeOK ==
    /\ pair \in [Key -> Key \cup {NoKey}]
    /\ up \in [Sides -> BOOLEAN]
    /\ out \in [Sides -> Seq(Packet)]
    /\ clearing \subseteq Key
    /\ held \subseteq Key
    /\ crossed \subseteq held
    /\ unconfirmed \subseteq clearing \cup held
    /\ trying \subseteq Key
    /\ alts \in [Key -> SUBSET Sides]
    /\ lost \in Sides \cup {"none"}
    /\ refused \in Key \cup {NoKey}
    /\ marked \subseteq Sides
    /\ looped \subseteq Key
    /\ landed \in Key \cup {NoKey}
    /\ crossing \in {"None", "OutOfOrder"}
    /\ events \in 0..MaxEvents

KeyOf(s, ch) == [side |-> s, ch |-> ch]
Paired(k) == pair[k] # NoKey
Free(s) == {ch \in Chan : ~Paired(KeyOf(s, ch)) /\ KeyOf(s, ch) \notin held}
Sent(s, ch, kind) ==
    out' = [out EXCEPT ![s] = Append(@, [ch |-> ch, kind |-> kind])]
\* The CLEAR REQUESTs out to s on channel ch.
ClearsOut(s, ch) ==
    {i \in 1..Len(out[s]) : out[s][i] = [ch |-> ch, kind |-> "ClearRequest"]}

Unpair(k) == [pair EXCEPT ![k] = NoKey, ![pair[k]] = NoKey]

\* The pairing of k is over: both sides are free, but a partner a
\* clear is out to is held until it is confirmed (end_transit), and
\* neither side has alternatives left.
EndPairing(k) ==
    /\ pair' = Unpair(k)
    /\ clearing' = clearing \ {k, pair[k]}
    /\ held' = IF pair[k] \in clearing THEN held \cup {pair[k]} ELSE held
    /\ trying' = trying \ {k, pair[k]}
    /\ alts' = [alts EXCEPT ![k] = {}, ![pair[k]] = {}]
    /\ looped' = looped \ {k, pair[k]}

\* A switched call not yet accepted with alternatives left on k.
Pending(k) == alts[k] # {}

\* Whether a call could go to neighbor t now: its link is up and it is
\* not marked out of order (next_leg).
Open(t) == up[t] /\ t \notin marked

\* The alternatives channel k could go to now: a neighbor
\* left to it that is open with a channel free (next_leg).
Reachable(k) == {t \in alts[k] : Open(t) /\ Free(t) # {}}

Init ==
    /\ pair = [k \in Key |-> NoKey]
    /\ up = [s \in Sides |-> TRUE]
    /\ out = [s \in Sides |-> <<>>]
    /\ clearing = {}
    /\ held = {}
    /\ crossed = {}
    /\ unconfirmed = {}
    /\ trying = {}
    /\ alts = [k \in Key |-> {}]
    /\ lost = "none"
    /\ refused = NoKey
    /\ marked = {}
    /\ looped = {}
    /\ landed = NoKey
    /\ crossing = "None"
    /\ events = 0

\* --- what a neighbor sends -------------------------------------

\* A CALL REQUEST on a free channel, switched: a free channel on
\* another neighbor, whose link is up (one open_link places counts as
\* LinkUp first; one it cannot place is passed over, and none left is
\* Refuse's out of order), the two paired, the request sent on, and
\* the channel there trying, with the alternatives left after it.
Switch(s, ch, t, ch2) ==
    LET k2 == KeyOf(t, ch2) IN
    /\ t # s
    /\ up[t]
    /\ ch \in Free(s)
    /\ ch2 \in Free(t)
    /\ pair' = [pair EXCEPT ![KeyOf(s, ch)] = k2, ![k2] = KeyOf(s, ch)]
    /\ Sent(t, ch2, "CallRequest")
    /\ trying' = trying \cup {k2}
    /\ \E rest \in SUBSET (Sides \ {s, t}) : alts' = [alts EXCEPT ![k2] = rest]
    /\ UNCHANGED <<up, clearing, held, looped>>

\* A CALL REQUEST on a free channel, refused: no route, a call
\* looping back, no link to be had, or no free channel; or a packet
\* for no call, a CLEAR CONFIRMATION included, cleared as not valid on a
\* free channel (drive_channel).  The channel is held until the
\* refusal is confirmed.
Refuse(s, ch) ==
    /\ ch \in Free(s)
    /\ Sent(s, ch, "ClearRequest")
    /\ held' = held \cup {KeyOf(s, ch)}
    /\ UNCHANGED <<pair, up, clearing, trying, alts, looped>>

\* The very call a pairing was made for, back on one of its channels
\* with no clear out: a loop, refused not obtainable with the pairing
\* kept (Linux rose_same_call); the channel is clearing.
LoopOnPaired(s, ch) ==
    LET k == KeyOf(s, ch) IN
    /\ Paired(k)
    /\ k \notin clearing
    /\ Sent(s, ch, "ClearRequest")
    /\ clearing' = clearing \cup {k}
    /\ looped' = looped \cup {k}
    /\ UNCHANGED <<pair, up, held, trying, alts>>

DeadLeg(k, retry, o) ==
    LET c == pair[k] IN
    IF retry /\ Pending(k) /\ c \notin clearing /\ Reachable(k) # {}
      THEN \E t \in Reachable(k), ch2 \in Chan :
             LET k2 == KeyOf(t, ch2) IN
             /\ ch2 \in Free(t)
             /\ pair' = [pair EXCEPT ![k] = NoKey, ![c] = k2, ![k2] = c]
             /\ out' = [o EXCEPT ![t] = Append(@, [ch |-> ch2, kind |-> "CallRequest"])]
             /\ trying' = (trying \ {k}) \cup {k2}
             /\ \E rest \in SUBSET (alts[k] \ {t}) :
                  alts' = [alts EXCEPT ![k] = {}, ![k2] = rest]
             /\ clearing' = clearing \ {k}
             /\ looped' = looped \ {k}
             /\ UNCHANGED held
      ELSE /\ pair' = Unpair(k)
           /\ clearing' = clearing \ {k, c}
           /\ looped' = looped \ {k, c}
           /\ held' = held \cup {c}
           /\ out' = IF c \in clearing THEN o
                     ELSE [o EXCEPT ![c.side] = Append(@, [ch |-> c.ch, kind |-> "ClearRequest"])]
           /\ trying' = trying \ {k, c}
           /\ alts' = [alts EXCEPT ![k] = {}, ![c] = {}]

\* Both halves of a pairing cleared and held, the partner told nothing
\* more when a clear is out to it already (clear_switched_for).
ClearBoth(k) ==
    LET c == pair[k]
        told == IF c \in clearing THEN {k} ELSE {k, c}
    IN
    /\ pair' = Unpair(k)
    /\ clearing' = clearing \ {k, c}
    /\ looped' = looped \ {k, c}
    /\ held' = held \cup {k, c}
    /\ trying' = trying \ {k, c}
    /\ alts' = [alts EXCEPT ![k] = {}, ![c] = {}]
    /\ out' = [t \in Sides |->
                 IF \E h \in told : h.side = t
                   THEN LET p == CHOOSE q \in told : q.side = t
                        IN Append(out[t], [ch |-> p.ch, kind |-> "ClearRequest"])
                   ELSE out[t]]

\* Any other CALL REQUEST on a paired channel no clear is out on.  On
\* the channel a call was sent to and is not yet accepted on, the two
\* calls collide: the pairing is over there, and the request is a new
\* call, the next step's Switch or Refuse.  On any other it is
\* discarded, and both halves are cleared (invalid_call_on_switched).
CallOnPaired(s, ch) ==
    LET k == KeyOf(s, ch) IN
    /\ Paired(k)
    /\ k \notin clearing
    /\ IF k \in trying THEN DeadLeg(k, RetryOnLoss, out) ELSE ClearBoth(k)
    /\ UNCHANGED up

\* Anything else on a paired channel goes to the partner under its
\* channel, but a second clear for a partner with one out; a CLEAR
\* REQUEST makes the partner clearing, and a CLEAR CONFIRMATION ends
\* the pairing as it goes, but one on a channel that is trying.  CALL ACCEPTED, or a clear this node does
\* not try an alternative on, ends the trying (onward).
Forward(s, ch, kind) ==
    LET k == KeyOf(s, ch) IN
    /\ Paired(k)
    /\ kind # "CallRequest"
    /\ ~(kind = "ClearRequest" /\ pair[k] \in clearing)
    /\ ~(kind = "ClearConfirmation" /\ k \in clearing \cup trying)
    /\ Sent(pair[k].side, pair[k].ch, kind)
    /\ IF kind = "ClearConfirmation"
         THEN EndPairing(k)
         ELSE /\ pair' = pair
              /\ held' = held
              /\ looped' = looped
              /\ clearing' = IF kind = "ClearRequest"
                               THEN clearing \cup {pair[k]}
                               ELSE clearing
              /\ trying' = IF kind \in {"CallAccepted", "ClearRequest"}
                             THEN trying \ {k}
                             ELSE trying
              /\ alts' = IF kind \in {"CallAccepted", "ClearRequest"}
                           THEN [alts EXCEPT ![k] = {}]
                           ELSE alts
    /\ UNCHANGED up

\* A network-level refusal on a channel with alternatives left, neither
\* side of the pairing having a clear out: confirmed, and the call sent
\* on to an alternative that can take it, the caller's pairing moved to
\* that channel, which is given the alternatives after it
\* (cause_to_pass_on, ask_next); with
\* none, or with Retry FALSE, it crosses to the caller as any clear
\* does, and the step names the channel it came on.
NetRefusal(s, ch) ==
    LET k == KeyOf(s, ch)
        c == pair[k]
    IN
    /\ Pending(k)
    /\ k \notin clearing
    /\ c \notin clearing
    /\ UNCHANGED marked
    /\ IF Retry /\ Reachable(k) # {}
         THEN \E t \in Reachable(k), ch2 \in Chan :
                LET k2 == KeyOf(t, ch2) IN
                /\ ch2 \in Free(t)
                /\ pair' = [pair EXCEPT ![k] = NoKey, ![c] = k2, ![k2] = c]
                /\ out' = [out EXCEPT
                             ![s] = Append(@, [ch |-> ch, kind |-> "ClearConfirmation"]),
                             ![t] = Append(@, [ch |-> ch2, kind |-> "CallRequest"])]
                /\ trying' = (trying \ {k}) \cup {k2}
                /\ \E rest \in SUBSET (alts[k] \ {t}) :
                     alts' = [alts EXCEPT ![k] = {}, ![k2] = rest]
                /\ refused' = NoKey
                /\ crossing' = "None"
                /\ UNCHANGED <<up, clearing, held, looped>>
         ELSE /\ Forward(s, ch, "ClearRequest")
              /\ refused' = k
              /\ crossing' = "OutOfOrder"

\* A CLEAR REQUEST for a free channel is confirmed, and the channel
\* stays free; or it is dropped, which the code does with one that
\* follows two it has confirmed there, so that a neighbor that answers
\* each confirmation with a clear is not answered for ever
\* (repeats_a_clear).  The model does not count them.
ClearOnFree(s, ch) ==
    /\ ch \in Free(s)
    /\ Sent(s, ch, "ClearConfirmation") \/ UNCHANGED out
    /\ UNCHANGED <<pair, up, clearing, held, trying, alts, looped>>

Crosses(s, ch) ==
    LET k == KeyOf(s, ch) IN
    /\ k \in held \ crossed
    /\ crossed' = crossed \cup {k}
    /\ UNCHANGED <<pair, up, out, clearing, held, trying, alts, looped>>

\* Another CLEAR REQUEST where the clears crossed is confirmed; one that
\* is dropped, as on a free channel, is Ignored.
ClearOnCrossed(s, ch) ==
    /\ KeyOf(s, ch) \in crossed
    /\ Sent(s, ch, "ClearConfirmation")
    /\ UNCHANGED <<pair, up, clearing, held, trying, alts, looped>>

CallOnCrossed(s, ch) ==
    LET k == KeyOf(s, ch) IN
    /\ k \in crossed
    /\ ClearsOut(s, ch) = {}
    /\ held' = held \ {k}
    /\ crossed' = crossed \ {k}
    /\ unconfirmed' = unconfirmed \ {k}
    /\ UNCHANGED <<pair, up, out, clearing, trying, alts, looped>>

\* What arrives on a held channel, or a CALL REQUEST or a second
\* CLEAR REQUEST on a clearing one, is dropped, and so is a CLEAR
\* CONFIRMATION on one that is trying with no clear out.  That second
\* clear is the neighbor's refusal all the same, and ends the trying there.
Ignored(s, ch, kind) ==
    LET k == KeyOf(s, ch) IN
    /\ \/ /\ k \in held
          /\ kind # "ClearConfirmation"
          /\ kind = "ClearRequest" => k \in crossed
          /\ kind = "CallRequest" => k \notin crossed
       \/ k \in clearing /\ kind = "CallRequest"
       \/ k \in trying \ clearing /\ kind = "ClearConfirmation"
       \/ Paired(k) /\ pair[k] \in clearing /\ kind = "ClearRequest"
    /\ IF Paired(k) /\ kind = "ClearRequest"
         THEN trying' = trying \ {k} /\ alts' = [alts EXCEPT ![k] = {}]
         ELSE UNCHANGED <<trying, alts>>
    /\ UNCHANGED <<pair, up, out, clearing, held, looped>>

\* --- the links ----------------------------------------------------

RECURSIVE Packets(_, _)
Packets(S, kind) ==
    IF S = {} THEN <<>>
    ELSE LET p == CHOOSE p \in S : TRUE
         IN Append(Packets(S \ {p}, kind), [ch |-> p.ch, kind |-> kind])

\* The calls on s not yet accepted, neither side with a clear out,
\* which try an alternative when the calls on s are lost.
Retriable(s) ==
    IF RetryOnLoss
      THEN {k \in Key : k.side = s /\ Pending(k) /\ k \notin clearing
                                   /\ pair[k] \notin clearing}
      ELSE {}

\* Every call on neighbor s is over: what waited for it is dropped
\* with what was held on it, and every pairing on it ends.  A call not
\* yet accepted goes to an alternative that can take it, a channel
\* there for each (moved, to), the caller's pairing moved to it and the
\* CALL REQUEST sent (calls_lost, ask_next); one that cannot
\* is left only when every channel its alternatives have free went to
\* another.  The partner of each other call is held, told the call is
\* out of order unless a clear is out to it already.
CallsLost(s) ==
    LET gone == {k \in Key : k.side = s /\ Paired(k)}
    IN \E moved \in SUBSET Retriable(s) :
       \E to \in [moved -> Key], rest \in [moved -> SUBSET Sides] :
       LET partners == {pair[k] : k \in gone \ moved}
           callers == {pair[k] : k \in moved}
           asked == {to[k] : k \in moved}
           Mover(c) == CHOOSE k \in moved : pair[k] = c
           Asker(n) == CHOOSE k \in moved : to[k] = n
       IN /\ \A k \in moved :
               /\ to[k].side \in alts[k]
               /\ Open(to[k].side)
               /\ to[k].ch \in Free(to[k].side)
               /\ rest[k] \subseteq alts[k] \ {to[k].side}
          /\ \A j, k \in moved : j # k => to[j] # to[k]
          /\ \A k \in Retriable(s) \ moved :
               \A t \in alts[k] : Open(t) => Free(t) \subseteq {n.ch : n \in {m \in asked : m.side = t}}
          /\ pair' = [k \in Key |->
                        CASE k \in gone \cup partners -> NoKey
                          [] k \in callers -> to[Mover(k)]
                          [] k \in asked -> pair[Asker(k)]
                          [] OTHER -> pair[k]]
          /\ clearing' = clearing \ (gone \cup partners)
          /\ looped' = looped \ (gone \cup partners)
          /\ held' = {k \in held : k.side # s} \cup partners
          /\ crossed' = {k \in crossed : k.side # s}
          /\ unconfirmed' = {k \in unconfirmed : k.side # s}
          /\ out' = [t \in Sides |->
                       IF t = s THEN <<>>
                       ELSE out[t] \o Packets({p \in partners \ clearing : p.side = t}, "ClearRequest")
                                   \o Packets({n \in asked : n.side = t}, "CallRequest")]
          /\ trying' = (trying \ (gone \cup partners)) \cup asked
          /\ alts' = [k \in Key |->
                        CASE k \in gone \cup partners -> {}
                          [] k \in asked -> rest[Asker(k)]
                          [] OTHER -> alts[k]]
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

\* A link that comes up clears the neighbor's mark (neighbor_of,
\* poll_links).
LinkUp(s) ==
    /\ ~up[s]
    /\ up' = [up EXCEPT ![s] = TRUE]
    /\ marked' = marked \ {s}
    /\ UNCHANGED <<pair, out, clearing, held, crossed, unconfirmed, trying, alts, looped>>

\* The period a neighbor is marked out of order for runs out.
Unmark(s) ==
    /\ s \in marked
    /\ marked' = marked \ {s}
    /\ UNCHANGED <<pair, up, out, clearing, held, crossed, unconfirmed, trying, alts, looped>>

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
       IN IF Paired(k) /\ k \in looped /\ ~ForwardsLoop
            THEN DeadLeg(k, Retry, [out EXCEPT ![s] = Tail(@)])
          ELSE IF Paired(k)
            THEN /\ out' = [out EXCEPT
                              ![s] = Tail(@),
                              ![pair[k].side] = Append(@, [ch |-> pair[k].ch,
                                                            kind |-> "ClearConfirmation"])]
                 /\ EndPairing(k)
            ELSE /\ out' = [out EXCEPT ![s] = Tail(@)]
                 /\ held' = held \ {k}
                 /\ UNCHANGED <<pair, clearing, trying, alts, looped>>
    /\ crossed' = crossed \ {KeyOf(s, Head(out[s]).ch)}
    /\ UNCHANGED <<up, unconfirmed, marked, events>>
    /\ lost' = "none"
    /\ refused' = NoKey
    /\ landed' = NoKey
    /\ crossing' = "None"

\* A neighbor reads anything else it was sent.
Reads(s) ==
    /\ up[s]
    /\ Len(out[s]) > 0
    /\ Head(out[s]).kind # "ClearRequest"
    /\ out' = [out EXCEPT ![s] = Tail(@)]
    /\ UNCHANGED <<pair, up, clearing, held, crossed, unconfirmed, trying, alts, marked, looped, events>>
    /\ lost' = "none"
    /\ refused' = NoKey
    /\ landed' = NoKey
    /\ crossing' = "None"

\* A neighbor drops the CLEAR REQUEST for a clearing or held channel and
\* never confirms it.
Swallows(s) ==
    /\ up[s]
    /\ Len(out[s]) > 0
    /\ Head(out[s]).kind = "ClearRequest"
    /\ KeyOf(s, Head(out[s]).ch) \in clearing \cup held
    /\ unconfirmed' = unconfirmed \cup {KeyOf(s, Head(out[s]).ch)}
    /\ out' = [out EXCEPT ![s] = Tail(@)]
    /\ UNCHANGED <<pair, up, clearing, held, crossed, trying, alts, marked, looped, events>>
    /\ lost' = "none"
    /\ refused' = NoKey
    /\ landed' = NoKey
    /\ crossing' = "None"

\* T3 runs out on a channel whose clear the neighbor dropped: the channel
\* is free, and that neighbor is sent nothing.  A pairing on it ends: the
\* partner is sent the confirmation of the clear it asked for, or, when
\* the clear refused a loop, the leg is dead (never_confirmed).
T3Expires(k) ==
    /\ k \in unconfirmed
    /\ crossed' = crossed \ {k}
    /\ unconfirmed' = unconfirmed \ {k}
    /\ IF k \in looped
         THEN DeadLeg(k, Retry, out)
       ELSE IF Paired(k)
         THEN /\ Sent(pair[k].side, pair[k].ch, "ClearConfirmation")
              /\ EndPairing(k)
         ELSE /\ held' = held \ {k}
              /\ UNCHANGED <<pair, out, clearing, trying, alts, looped>>
    /\ UNCHANGED <<up, marked, events>>
    /\ lost' = "none"
    /\ refused' = NoKey
    /\ landed' = NoKey
    /\ crossing' = "None"

\* --- the whole ------------------------------------------------------

\* A neighbor sends only over its link, which is up: the code adopts a
\* neighbor's link with the first frame off it (neighbor_of).
Starts ==
    /\ events < MaxEvents
    /\ events' = events + 1
    /\ \/ \E s \in Sides: /\ LinkDown(s) /\ refused' = NoKey /\ landed' = NoKey
                             /\ crossing' = "None"
                             /\ \E m \in BOOLEAN : marked' = IF m THEN marked \cup {s} ELSE marked
       \/ \E s \in Sides: NeighborRestart(s) /\ refused' = NoKey
                                /\ UNCHANGED marked /\ landed' = NoKey /\ crossing' = "None"
       \/ /\ lost' = "none"
          /\ \/ \E s \in Sides, ch \in Chan:
                  /\ up[s]
                  /\ \/ NetRefusal(s, ch) /\ landed' = NoKey /\ UNCHANGED <<crossed, unconfirmed>>
                     \/ /\ refused' = NoKey /\ landed' = NoKey /\ crossing' = "None"
                        /\ Refuse(s, ch)
                        /\ UNCHANGED <<crossed, unconfirmed>>
                        /\ \E t \in Sides \ {s}, m \in BOOLEAN :
                             marked' = IF m THEN marked \cup {t} ELSE marked
                     \/ /\ refused' = NoKey
                        /\ crossing' = "None"
                        /\ UNCHANGED marked
                        /\ \/ CallOnPaired(s, ch) /\ landed' = KeyOf(s, ch)
                              /\ UNCHANGED <<crossed, unconfirmed>>
                           \/ Crosses(s, ch) /\ landed' = NoKey /\ UNCHANGED unconfirmed
                           \/ CallOnCrossed(s, ch) /\ landed' = NoKey
                           \/ /\ landed' = NoKey
                              /\ UNCHANGED <<crossed, unconfirmed>>
                              /\ \/ \E t \in Sides, ch2 \in Chan: Switch(s, ch, t, ch2)
                                 \/ LoopOnPaired(s, ch)
                                 \/ \E kind \in Kinds: Forward(s, ch, kind)
                                 \/ ClearOnFree(s, ch)
                                 \/ ClearOnCrossed(s, ch)
                                 \/ \E kind \in Kinds: Ignored(s, ch, kind)
             \/ \E s \in Sides: LinkUp(s) /\ refused' = NoKey /\ landed' = NoKey /\ crossing' = "None"
             \/ \E s \in Sides: Unmark(s) /\ refused' = NoKey /\ landed' = NoKey /\ crossing' = "None"

Next ==
    \/ Starts
    \/ \E s \in Sides: Answers(s) \/ Reads(s) \/ Swallows(s)
    \/ \E k \in Key: T3Expires(k)

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ \A s \in Sides: WF_vars(Answers(s)) /\ WF_vars(Reads(s))
    /\ \A k \in Key: WF_vars(T3Expires(k))

\* --- what is checked --------------------------------------------------

\* A pairing joins channels on two different neighbors, both ways; a
\* channel is paired with at most one.
Symmetric ==
    \A k \in Key:
        Paired(k) => /\ pair[k] \in Key
                     /\ pair[k].side # k.side
                     /\ pair[pair[k]] = k

\* A channel that is trying is paired; one with alternatives left is
\* trying, and none of them is either end of the pairing.
PendingIsPaired ==
    /\ \A k \in trying : Paired(k)
    /\ \A k \in Key :
        Pending(k) => /\ k \in trying
                      /\ k.side \notin alts[k]
                      /\ pair[k].side \notin alts[k]

\* A neighbor whose link is down has no pairing, no held channel and
\* nothing waiting for it.
DownIsEmpty ==
    \A s \in Sides :
        ~up[s] => /\ out[s] = <<>>
                  /\ \A k \in Key : k.side = s => ~Paired(k) /\ k \notin held

\* Every CLEAR REQUEST not yet answered is on a channel clearing or
\* held, and so is not paired again until its confirmation or until T3
\* runs out; each such channel has exactly one out, but an unconfirmed
\* one, whose clear the neighbor dropped, has none.
ClearsAreHeld ==
    /\ clearing \subseteq {k \in Key : Paired(k)}
    /\ \A k \in held : ~Paired(k)
    /\ \A k \in Key :
         Cardinality(ClearsOut(k.side, k.ch)) =
             IF k \in (clearing \cup held) \ unconfirmed THEN 1 ELSE 0

\* A neighbor whose calls are lost, its link gone or its interface
\* restarted, is left no pairing, and the partner of each is unpaired
\* or paired with a channel on another neighbor; what each other
\* neighbor was sent gains, in that step, exactly one CLEAR REQUEST for
\* each of its partners left unpaired that had none out already, one
\* CALL REQUEST for each channel on it a call went to, and nothing else.
LossTellsPartners ==
    [][\A s \in Sides:
        lost' = s =>
            LET gone == {k \in Key : k.side = s /\ Paired(k)}
                callers == {pair[k] : k \in gone}
            IN /\ \A k \in gone : pair'[k] = NoKey
               /\ \A c \in callers :
                    pair'[c] = NoKey \/ pair'[c].side \notin {s, c.side}
               /\ \A t \in Sides \ {s} :
                    LET told == {c \in callers \ clearing :
                                   c.side = t /\ pair'[c] = NoKey}
                        asked == {pair'[c] : c \in callers} \cap {n \in Key : n.side = t}
                        added == Len(out'[t]) - Len(out[t])
                        Sends(p, kind) ==
                            \E i \in 1..added :
                                out'[t][Len(out[t]) + i] = [ch |-> p.ch, kind |-> kind]
                    IN /\ added = Cardinality(told) + Cardinality(asked)
                       /\ SubSeq(out'[t], 1, Len(out[t])) = out[t]
                       /\ \A p \in told : Sends(p, "ClearRequest")
                       /\ \A n \in asked : Sends(n, "CallRequest")]_vars

\* A pairing ends only when a CLEAR CONFIRMATION crosses it or is sent
\* on it, a CALL REQUEST lands on it, its calls are lost, or T3 runs out
\* on the refusal of a loop there.
EndsOnlyOnClearOrCallOrLoss ==
    [][\A k \in Key:
        (Paired(k) /\ pair'[k] = NoKey) =>
            \/ \E s \in Sides: lost' = s
            \/ \E t \in Sides:
                 /\ Len(out'[t]) >= Len(out[t]) + 1
                 /\ \E i \in Len(out[t]) + 1..Len(out'[t]) :
                      out'[t][i].kind = "ClearConfirmation"
            \/ \E t \in Sides :
                 /\ out[t] # <<>>
                 /\ Head(out[t]).kind = "ClearRequest"
                 /\ KeyOf(t, Head(out[t]).ch) \in {k, pair[k]}
            \/ \E j \in {k, pair[k]} : j \in looped \cap unconfirmed /\ j \notin unconfirmed'
            \/ landed' # NoKey]_vars

\* A network-level refusal reaches the caller only when no alternative
\* is left that could take the call.
NetClearOnlyWhenNoAlternative ==
    [][\A k \in Key : refused' = k => Reachable(k) = {}]_vars

\* A call not yet accepted, neither side with a clear out, whose
\* neighbor's calls are lost, is left unpaired only when no alternative
\* left to it could take the call: every channel free on one that is
\* open went to another call.
LossTriesAnAlternative ==
    [][\A s \in Sides : lost' = s =>
        \A k \in Key :
            (/\ k.side = s
             /\ Pending(k)
             /\ k \notin clearing
             /\ pair[k] \notin clearing
             /\ pair'[pair[k]] = NoKey)
            => \A t \in alts[k] : Open(t) =>
                 \A ch \in Free(t) : \E c \in Key \ {pair[k]} : pair'[c] = KeyOf(t, ch)]_vars

ExhaustedIsOutOfOrder == refused # NoKey => crossing = "OutOfOrder"

NoConfirmationForALoop ==
    [][\A t \in Sides :
        (Len(out'[t]) > Len(out[t]) /\ out'[t][Len(out'[t])].kind = "ClearConfirmation")
        => LET c == KeyOf(t, out'[t][Len(out'[t])].ch)
           IN ~(Paired(c) /\ pair[c] \in looped)]_vars

\* No CLEAR CONFIRMATION is sent to the caller of a call not yet accepted
\* while no clear is out on the channel the call was sent to.
NoConfirmationWhileTrying ==
    [][\A k \in trying \ clearing :
        LET c == pair[k] IN
        \A i \in Len(out[c.side]) + 1..Len(out'[c.side]) :
            out'[c.side][i] # [ch |-> c.ch, kind |-> "ClearConfirmation"]]_vars

\* A CALL REQUEST on a paired channel leaves the partner cleared, or
\* with the call it placed sent to an alternative; and the channel it
\* came on is cleared too, but in a call collision.
LandingTellsPartner ==
    [][landed' # NoKey =>
        LET c == pair[landed'] IN
        /\ \/ c \in held'
           \/ pair'[c] # NoKey /\ pair'[c].side \notin {landed'.side, c.side}
        /\ landed' \notin trying => landed' \in held']_vars

\* Once a CLEAR REQUEST is out on a paired channel, the pairing ends,
\* whether or not the neighbor confirms.
ClearedEnds == \A k \in Key: [](k \in clearing => <>(~Paired(k)))

\* A held channel is freed, whether or not the neighbor confirms.
HeldIsFreed == \A k \in Key: [](k \in held => <>(k \notin held))

====
