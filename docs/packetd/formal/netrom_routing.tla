---- MODULE netrom_routing ----
\* The routes two NET/ROM nodes hold to one destination, and what each
\* has told the other of them, by NODES broadcasts and by INP3's RIFs.
\*
\* Matches packetd/protocol/src/netrom/routing.rs (Table: heard_nodes,
\* learn, lock, unlock, age, nodes_for, heard_rif, transport_changed,
\* rifs_for, forget_negative, interlink, interlink_lost, link_lost) and
\* what packetd/src/router.rs does with it (tell_rifs, tell_what_is_gone,
\* fire_inp3, own_probe_reflected, on_tapped, link_lost).
\*
\* The nodes are a and b.  Each has two neighbors: the other node, "peer",
\* and "rest", which stands for the rest of the network and may say
\* anything of the destination at any time.  So a route through "rest"
\* does not depend on what this node tells it, and a loop can form only
\* between a and b.
\*
\* The link between a and b carries RIFs in order and without loss while
\* it lasts, since AX.25 sends a frame again until it is acknowledged.
\* Each end learns by itself that the link has gone: one end can give the
\* link up and ask for it again while the other end still has it, and
\* the other end's link then starts over.  What the end that gave up had
\* queued is lost, and what the other end had queued is sent again.  A
\* full queue takes no RIF.  A NODES broadcast is a UI frame, which the
\* other node hears or does not.
\*
\* An INP3 metric is one number here, the target time.  Hops are left
\* out: they grow with each node as the time does, and have a limit of the
\* same kind.  Horizon is the time that says a node cannot be reached.  A
\* node adds its own transport time to what the other tells it; what
\* "rest" says has it added already.  A NET/ROM quality is a small number,
\* and passing through a node takes one from it, where the code multiplies
\* and divides by 256; both make a relayed route worse than the route it
\* was made from.
\*
\* What happens from outside (a new word from "rest", a loss, a change of
\* transport time, a relayed frame, a configured route) happens at most
\* Events times, so what is checked to hold in the end holds once these
\* have stopped.  That a queue is full when a RIF is due counts as one of
\* them: the link has fallen behind, which it does not do for ever.
\*
\* Properties:
\*
\*   - InUse: every INP3 route a node holds that is not lost is what the
\*     latest word of its neighbor makes it now, and is within the node's
\*     limit; the node uses the fastest of them, also while the loss of a
\*     faster one waits to be told.
\*   - Supported: a learned NET/ROM route is worth no more than the
\*     latest word of its neighbor made it.  It may be worth less: the
\*     loss of the link takes a third from it.
\*   - Locked: the destination is locked exactly while a configured
\*     route to it remains.
\*   - NoneBack: no route is told to the neighbor it goes through.
\*   - Settles: in the end what a node last heard of the other is the
\*     route the other has for it, or that it has none; a node uses the
\*     fastest route it has been offered within its limit; and the two do
\*     not use each other.  A route that a slower link put past the limit
\*     comes back only at the neighbor's next refresh, so the second part
\*     holds in the end and not always.
\*   - Fades: when "rest" no longer has the destination and no route to it
\*     is configured, no NET/ROM route to it is left in the end.
\*
\* docs/packetd/netrom1.pdf defines the NODES broadcast, the quality
\* of a relayed route, the obsolescence count and the least quality.  The
\* INP3 specification defines the RIF, the horizon, the order in which bad
\* and good news is told, and poison reverse.  Where they are silent the
\* model follows the code, and the code follows this:
\*
\*   - A NODES entry worth less than the least quality withdraws the
\*     route held through that neighbor.  netrom1.pdf says only that such
\*     a route is ignored (urf-knn.68.466).
\*   - A relayed frame adds a route to its origin only if there is none
\*     through that neighbor, and otherwise renews the count.  LinBPQ
\*     adds one so that a node that spoke to us can be answered
\*     (urf-knn.68.461).
\*   - The loss of a link takes a third from the quality of every
\*     learned route through it.  netrom1.pdf has no such rule.
\*   - A negative RIP withdraws the learned NET/ROM route through that
\*     neighbor too; a RIP past our own limit withdraws only the INP3
\*     route.
\*   - INP3 routes are used before NET/ROM ones, whatever their quality.
\*   - A change in time is told when it is large enough, and a smaller one
\*     at the next refresh.
\*   - A RIF the link's queue has no room for ends the link.  The INP3
\*     specification establishes the interlink again when bad news cannot
\*     be sent in time (urf-knn.68.462).
\*
\* Left out: aliases and options; the other neighbors a node tells, since
\* nothing they are told comes back but as a word of "rest"; the
\* limit of three routes, of which there are two here; eviction from a
\* full table and `packetctl`'s forget; that a destination is new, since a
\* neighbor never told of it is told at the same moment anyway; the
\* provisional transport time before the first measurement; the derated
\* quality of a neighbor itself, which the next broadcast restores; and
\* normalization.
\*
\* A constant named for a rule is TRUE where the rule is kept.  With one
\* of them FALSE the model has a fault, and a configuration shows the
\* property that fails.  Two of the rules are not kept by the code yet, so
\* a configuration with these TRUE shows what the code is to do:
\*
\*   - TellsRestart (urf-knn.68.500): when the other end asks for a link this end still
\*     has, the link starts over and the router is not told.  It keeps the
\*     routes it learned, but the other end has forgotten what it told and
\*     does not withdraw them.
\*   - LockForgetsLearned (urf-knn.68.501): a route configured to a destination that has
\*     learned routes leaves them as they are.  No later broadcast changes
\*     them, and one of them can outrank the configured route.

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Inp3,               \* the nodes do INP3 with each other
    Nodes,              \* the nodes broadcast NODES
    Locks,              \* routes are configured and removed
    Horizon,            \* the time of a node that cannot be reached
    Limit,              \* the slowest route a node takes
    PeerLimit,          \* the slowest route the other node takes, as it said
    MaxTransport,       \* transport times are 1..MaxTransport
    Slack,              \* a change of this much or less waits for a refresh
    Cap,                \* RIFs a link's queue holds
    MaxQuality,
    MinQuality,
    Obsolescence,
    Events,
    LimitWithdraws,     \* urf-knn.68.455: a RIP past our limit withdraws
    MoveIsLimited,      \* urf-knn.68.468: so does a slower transport time
    WithheldWithdraws,  \* urf-knn.68.456: a route withheld is withdrawn
    PassesOverLost,     \* urf-knn.68.457: a lost route is passed over
    FullEndsLink,       \* urf-knn.68.462: a RIF without room ends the link
    LearnOnlyAdds,      \* urf-knn.68.461: a frame changes no quality
    LeastWithdraws,     \* urf-knn.68.466: too low a quality withdraws
    KeepsOtherLock,     \* urf-knn.68.458: the other configured route locks
    TellsRestart,       \* urf-knn.68.500: the router hears of a restart
    LockForgetsLearned  \* urf-knn.68.501: a configured route stands alone

ASSUME /\ {Horizon, Limit, PeerLimit, MaxTransport, Cap, MaxQuality, MinQuality,
           Obsolescence} \subseteq Nat \ {0}
       /\ {Slack, Events} \subseteq Nat
       /\ PeerLimit <= Limit
       /\ Limit < Horizon
       /\ MinQuality < MaxQuality
       /\ {Inp3, Nodes, Locks, LimitWithdraws, MoveIsLimited, WithheldWithdraws,
           PassesOverLost, FullEndsLink, LearnOnlyAdds, LeastWithdraws, KeepsOtherLock,
           TellsRestart, LockForgetsLearned} \subseteq BOOLEAN

Node == {"a", "b"}
Via == {"peer", "rest"}
Other(n) == IF n = "a" THEN "b" ELSE "a"
Min(s) == CHOOSE x \in s : \A y \in s : x <= y

VARIABLES
    node,    \* what each node keeps
    queue,   \* the RIFs each node has given its link to the other
    offers,  \* the quality "rest" has the destination at, for each node
    events

vars == <<node, queue, offers, events>>

NoRoute == [quality |-> 0, count |-> 0, locked |-> FALSE]

\* up: the node has the link.  inp3: the other is an INP3 neighbor.
\* measured: the node has its own RTT message back.  inp3_routes: in the
\* order the table keeps them, a lost one at the horizon.  told: the time the
\* other was last told, 0 for none.  said and word are not in the code:
\* the latest time and quality each neighbor gave, 0 for none.
NodeState ==
    [up : BOOLEAN, inp3 : BOOLEAN, measured : BOOLEAN,
     transport : 1..MaxTransport,
     inp3_routes : UNION {[1..k -> [via : Via, time : 1..Horizon]] : k \in 0..2},
     told : 0..Horizon,
     said : [Via -> 0..Horizon],
     routes : [Via -> [quality : 0..MaxQuality, count : 0..Obsolescence, locked : BOOLEAN]],
     locked : BOOLEAN,
     word : [Via -> 0..MaxQuality]]

TypeOK ==
    /\ node \in [Node -> NodeState]
    /\ \A n \in Node : Len(queue[n]) <= Cap /\ \A k \in 1..Len(queue[n]) : queue[n][k] \in 1..Horizon
    /\ offers \in [Node -> 0..MaxQuality]
    /\ events \in 0..Events

Init ==
    /\ node = [n \in Node |->
                [up |-> TRUE, inp3 |-> FALSE, measured |-> FALSE, transport |-> 1,
                 inp3_routes |-> <<>>, told |-> 0, said |-> [v \in Via |-> 0],
                 routes |-> [v \in Via |-> NoRoute], locked |-> FALSE,
                 word |-> [v \in Via |-> 0]]]
    /\ queue = [n \in Node |-> <<>>]
    /\ offers = [n \in Node |-> 0]
    /\ events = 0

----
\* The INP3 routes of one node.

Through(rs, v) == {k \in 1..Len(rs) : rs[k].via = v}

InOrder(rs) == IF Len(rs) = 2 /\ rs[2].time < rs[1].time THEN <<rs[2], rs[1]>> ELSE rs

\* The first route is kept at the horizon until the loss is told; any
\* other goes at once.
Lose(rs, v) ==
    IF Through(rs, v) = {} THEN rs
    ELSE IF rs[1].via = v THEN [rs EXCEPT ![1].time = Horizon]
    ELSE <<rs[1]>>

Take(rs, v, time) ==
    LET route == [via |-> v, time |-> time] IN
    InOrder(IF Through(rs, v) = {} THEN Append(rs, route)
            ELSE [k \in 1..Len(rs) |-> IF rs[k].via = v THEN route ELSE rs[k]])

HearTime(rs, v, time, limited) ==
    IF time >= Horizon THEN Lose(rs, v)
    ELSE IF time <= Limit THEN Take(rs, v, time)
    ELSE IF limited THEN Lose(rs, v)
    ELSE rs

Usable(rs) ==
    {k \in 1..Len(rs) : rs[k].time < Horizon /\ (PassesOverLost \/ k = 1)}

\* The learned and configured NET/ROM routes of one node.
Held(routes) == {v \in Via : routes[v].quality > 0}

Best(routes) == CHOOSE v \in Held(routes) : \A w \in Held(routes) :
                    routes[w].quality <= routes[v].quality

NoHop == [via |-> "none", time |-> 0]

Inp3Hop(s) == IF Usable(s.inp3_routes) = {} THEN NoHop
              ELSE s.inp3_routes[Min(Usable(s.inp3_routes))]

Withdraw(s, v) ==
    [s EXCEPT !.routes[v] = IF @.locked THEN @ ELSE NoRoute, !.word[v] = 0]

ForgetNegative(s) ==
    LET left == SelectSeq(s.inp3_routes, LAMBDA r : r.time < Horizon) IN
    [s EXCEPT !.inp3_routes = left, !.told = IF left = <<>> THEN 0 ELSE @]

TwoThirds(quality) == IF quality <= 1 THEN quality ELSE (2 * quality) \div 3

\* Router::link_lost.  The other node is told nothing, being no INP3
\* neighbor any more; those told of a lost best route are not modeled, and
\* the route is then forgotten.
Lost(s) ==
    LET wasBest == s.inp3_routes # <<>> /\ s.inp3_routes[1].via = "peer"
        peer == s.routes["peer"]
        after == [s EXCEPT !.up = FALSE, !.inp3 = FALSE, !.measured = FALSE, !.told = 0,
                           !.said["peer"] = 0,
                           !.inp3_routes = Lose(@, "peer"),
                           !.routes["peer"].quality =
                                IF peer.locked THEN @ ELSE TwoThirds(@)]
    IN IF wasBest THEN ForgetNegative(after) ELSE after

----
\* Table::rifs_for, for the one destination.  0 is nothing to tell.

Withheld(route) == route.via = "peer" \/ (route.time < Horizon /\ route.time > PeerLimit)

Wanted(telling, told, time) ==
    CASE telling = "everything" -> TRUE
      [] telling = "negative" ->
            told = 0 \/ (time > told /\ (time = Horizon \/ time - told > Slack))
      [] telling = "negative always" -> told = 0 \/ time > told
      [] telling = "positive" ->
            told = 0 \/ (time < told /\ (told = Horizon \/ told - time > Slack))

ToTell(s, telling) ==
    IF ~s.inp3 \/ s.inp3_routes = <<>> THEN 0
    ELSE LET first == s.inp3_routes[1]
             hasOurs == s.told \in 1..(Horizon - 1)
             time == IF Withheld(first) THEN Horizon ELSE first.time
         IN IF Withheld(first) /\ ~(WithheldWithdraws /\ hasOurs) THEN 0
            ELSE IF Wanted(telling, s.told, time) THEN time
            ELSE 0

\* Router::tell_rifs: the node and its queue afterwards.
Tell(s, q, telling) ==
    LET time == ToTell(s, telling) IN
    IF time = 0 THEN [node |-> s, queue |-> q]
    ELSE IF Len(q) < Cap THEN [node |-> [s EXCEPT !.told = time], queue |-> Append(q, time)]
    ELSE IF FullEndsLink THEN [node |-> Lost(s), queue |-> <<>>]
    ELSE [node |-> [s EXCEPT !.told = time], queue |-> q]

Becomes(n, told) ==
    /\ node' = [node EXCEPT ![n] = told.node]
    /\ queue' = [queue EXCEPT ![n] = told.queue]

Happens == events < Events /\ events' = events + 1

FullFor(n, telling) == Len(queue[n]) = Cap /\ ToTell(node[n], telling) # 0

----
\* The link.

GivesUp(n) ==
    /\ node[n].up
    /\ Happens
    /\ node' = [node EXCEPT ![n] = Lost(@)]
    /\ queue' = [queue EXCEPT ![n] = <<>>]
    /\ UNCHANGED offers

\* The other end takes the link, or, if it still has the old one, has
\* that start over.
Links(n) ==
    LET p == Other(n)
        startsOver == node[p].up
    IN
    /\ ~node[n].up
    /\ node' = [node EXCEPT ![n].up = TRUE,
                            ![p] = IF startsOver /\ TellsRestart
                                   THEN [Lost(@) EXCEPT !.up = TRUE]
                                   ELSE [@ EXCEPT !.up = TRUE]]
    /\ queue' = [queue EXCEPT ![p] = IF startsOver /\ TellsRestart THEN <<>> ELSE @]
    /\ UNCHANGED <<offers, events>>

BothUp == \A n \in Node : node[n].up

\* The node's RTT message comes back.  The other end has seen it, so it
\* takes this node for an INP3 neighbor if it had not.
Measures(n) ==
    LET told == Tell([node[n] EXCEPT !.measured = TRUE, !.inp3 = TRUE], queue[n], "everything")
    IN
    /\ Inp3
    /\ BothUp
    /\ ~node[n].measured
    /\ node' = [node EXCEPT ![n] = told.node, ![Other(n)].inp3 = TRUE]
    /\ queue' = [queue EXCEPT ![n] = told.queue]
    /\ UNCHANGED <<offers, events>>

TransportChanges(n) ==
    LET s == node[n]
        at == Through(s.inp3_routes, "peer")
    IN
    /\ Inp3
    /\ s.measured
    /\ Happens
    /\ \E t \in (1..MaxTransport) \ {s.transport} :
        LET moved(k) == s.inp3_routes[k].time - s.transport + t
            routes ==
                IF at = {} \/ s.inp3_routes[Min(at)].time = Horizon THEN s.inp3_routes
                ELSE IF ~MoveIsLimited /\ moved(Min(at)) < Horizon
                THEN Take(s.inp3_routes, "peer", moved(Min(at)))
                ELSE HearTime(s.inp3_routes, "peer", moved(Min(at)), TRUE)
        IN node' = [node EXCEPT ![n].transport = t, ![n].inp3_routes = routes]
    /\ UNCHANGED <<queue, offers>>

----
\* INP3.

\* A RIF before the other is taken for an INP3 neighbor is not read.
HearsRif(n) ==
    LET p == Other(n)
        s == node[n]
        time == Head(queue[p])
        heard == [s EXCEPT !.said["peer"] = time,
                           !.inp3_routes = HearTime(@, "peer",
                                IF time = Horizon THEN Horizon ELSE time + s.transport,
                                LimitWithdraws)]
    IN
    /\ BothUp
    /\ queue[p] # <<>>
    /\ queue' = [queue EXCEPT ![p] = Tail(@)]
    /\ node' = [node EXCEPT ![n] = IF ~s.inp3 THEN s
                                   ELSE IF time = Horizon THEN Withdraw(heard, "peer")
                                   ELSE heard]
    /\ UNCHANGED <<offers, events>>

RestSays(n) ==
    /\ Inp3
    /\ Happens
    /\ \E time \in (1..Horizon) \ {node[n].said["rest"]} :
        LET heard == [node[n] EXCEPT !.said["rest"] = time,
                                     !.inp3_routes = HearTime(@, "rest", time, LimitWithdraws)]
        IN node' = [node EXCEPT ![n] = IF time = Horizon THEN Withdraw(heard, "rest") ELSE heard]
    /\ UNCHANGED <<queue, offers>>

\* The link to "rest" goes, which is told at once if it had the best route.
RestLost(n) ==
    LET s == node[n]
        wasBest == s.inp3_routes # <<>> /\ s.inp3_routes[1].via = "rest"
        after == [s EXCEPT !.said["rest"] = 0, !.inp3_routes = Lose(@, "rest"),
                           !.routes["rest"].quality = IF s.routes["rest"].locked THEN @
                                                      ELSE TwoThirds(@)]
        told == Tell(after, queue[n], "negative always")
    IN
    /\ Inp3
    /\ s.said["rest"] # 0
    /\ Happens
    /\ IF wasBest THEN Becomes(n, [told EXCEPT !.node = ForgetNegative(@)])
       ELSE Becomes(n, [node |-> after, queue |-> queue[n]])
    /\ UNCHANGED offers

NegativeDue(n) ==
    LET told == Tell(node[n], queue[n], "negative") IN
    /\ Inp3
    /\ IF FullFor(n, "negative") THEN Happens ELSE UNCHANGED events
    /\ Becomes(n, [told EXCEPT !.node = ForgetNegative(@)])
    /\ UNCHANGED offers

PositiveDue(n) ==
    /\ Inp3
    /\ IF FullFor(n, "positive") THEN Happens ELSE UNCHANGED events
    /\ Becomes(n, Tell(node[n], queue[n], "positive"))
    /\ UNCHANGED offers

\* The refresh is minutes apart, so the link has sent what it had.
RefreshDue(n) ==
    /\ Inp3
    /\ queue[n] = <<>>
    /\ Becomes(n, Tell(node[n], queue[n], "everything"))
    /\ UNCHANGED <<offers, events>>

----
\* NODES.

\* Table::hear_netrom, at the quality the route is worth here; 0 is a
\* withdrawal.
HearQuality(s, v, quality) ==
    IF quality = 0 THEN Withdraw(s, v)
    ELSE IF quality < MinQuality THEN
        IF LeastWithdraws THEN Withdraw(s, v) ELSE [s EXCEPT !.word[v] = 0]
    ELSE IF s.locked THEN [s EXCEPT !.word[v] = quality]
    ELSE [s EXCEPT !.word[v] = quality,
                   !.routes[v] = [quality |-> quality,
                                  count |-> IF @.locked THEN 0 ELSE Obsolescence,
                                  locked |-> @.locked]]

RestOffers(n) ==
    /\ Nodes
    /\ Happens
    /\ \E quality \in (0..MaxQuality) \ {offers[n]} : offers' = [offers EXCEPT ![n] = quality]
    /\ UNCHANGED <<node, queue>>

RestBroadcasts(n) ==
    /\ Nodes
    /\ node' = [node EXCEPT ![n] = HearQuality(@, "rest", offers[n])]
    /\ UNCHANGED <<queue, offers, events>>

Aged(s) ==
    [s EXCEPT !.routes = [v \in Via |->
        LET r == s.routes[v] IN
        IF r.locked \/ r.quality = 0 THEN r
        ELSE IF r.count = 1 THEN NoRoute
        ELSE [r EXCEPT !.count = @ - 1]]]

\* What a node's broadcast has for the destination: the way it uses and
\* its quality, or nothing.
Entry(s) ==
    LET hop == Inp3Hop(s)
        way == IF hop # NoHop
               THEN [via |-> hop.via,
                     quality |-> IF hop.time < MaxQuality THEN MaxQuality - hop.time ELSE 0]
               ELSE IF Held(s.routes) # {}
               THEN [via |-> Best(s.routes), quality |-> s.routes[Best(s.routes)].quality]
               ELSE [via |-> "none", quality |-> 0]
    IN IF way.quality < MinQuality THEN [via |-> "none", quality |-> 0] ELSE way

\* A way through the node that hears it is a loop, and withdraws.
Broadcasts(n) ==
    LET p == Other(n)
        aged == Aged(node[n])
        entry == Entry(aged)
        quality == IF entry.via = "peer" THEN 0 ELSE entry.quality - 1
    IN
    /\ Nodes
    /\ \E heard \in BOOLEAN :
        node' = [node EXCEPT ![n] = aged,
                             ![p] = IF heard /\ entry.via # "none"
                                    THEN HearQuality(@, "peer", quality)
                                    ELSE @]
    /\ UNCHANGED <<queue, offers, events>>

\* A frame from the destination comes in through v: Table::learn.
Learns(n, v) ==
    LET s == node[n]
        r == s.routes[v]
        added == [quality |-> MaxQuality, count |-> Obsolescence, locked |-> FALSE]
    IN
    /\ Nodes
    /\ Happens
    /\ node' = [node EXCEPT ![n] =
            IF r.quality > 0 /\ LearnOnlyAdds
            THEN [s EXCEPT !.routes[v].count = IF r.locked THEN 0 ELSE Obsolescence]
            ELSE IF s.locked THEN s
            ELSE IF r.quality > 0 THEN [s EXCEPT !.routes[v] = added]
            ELSE [s EXCEPT !.routes[v] = added, !.word[v] = MaxQuality]]
    /\ UNCHANGED <<queue, offers>>

----
\* Configured routes to the destination, a neighbor on each of two ports.

Lock(n, v) ==
    LET s == node[n]
        kept == [w \in Via |-> IF LockForgetsLearned /\ ~s.routes[w].locked THEN NoRoute
                               ELSE s.routes[w]]
    IN
    /\ Locks
    /\ ~s.routes[v].locked
    /\ Happens
    /\ node' = [node EXCEPT ![n].locked = TRUE,
                            ![n].routes = [kept EXCEPT ![v] =
                                [quality |-> MinQuality, count |-> 0, locked |-> TRUE]]]
    /\ UNCHANGED <<queue, offers>>

Unlock(n, v) ==
    LET s == node[n] IN
    /\ Locks
    /\ s.routes[v].locked
    /\ Happens
    /\ node' = [node EXCEPT ![n].routes[v] = NoRoute,
                            ![n].locked = KeepsOtherLock
                                /\ \E w \in Via \ {v} : s.routes[w].locked]
    /\ UNCHANGED <<queue, offers>>

----
Next ==
    \E n \in Node :
        \/ GivesUp(n) \/ Links(n) \/ Measures(n) \/ TransportChanges(n)
        \/ HearsRif(n) \/ RestSays(n) \/ RestLost(n)
        \/ NegativeDue(n) \/ PositiveDue(n) \/ RefreshDue(n)
        \/ RestOffers(n) \/ RestBroadcasts(n) \/ Broadcasts(n)
        \/ \E v \in Via : Learns(n, v) \/ Lock(n, v) \/ Unlock(n, v)

Fairness ==
    \A n \in Node :
        /\ WF_vars(Links(n))
        /\ WF_vars(Measures(n))
        /\ WF_vars(HearsRif(n))
        /\ WF_vars(NegativeDue(n))
        /\ WF_vars(PositiveDue(n))
        /\ WF_vars(RefreshDue(n))
        /\ WF_vars(RestBroadcasts(n))
        /\ WF_vars(Broadcasts(n))

Spec == Init /\ [][Next]_vars /\ Fairness

----
Offer(s, v) == s.said[v] + (IF v = "peer" THEN s.transport ELSE 0)

Offered(s) ==
    {time \in 1..Limit : \E v \in Via :
        s.said[v] \in 1..(Horizon - 1) /\ time = Offer(s, v)}

InUse ==
    \A n \in Node :
        LET s == node[n]
            left == {k \in 1..Len(s.inp3_routes) : s.inp3_routes[k].time < Horizon}
            times == {s.inp3_routes[k].time : k \in left}
        IN
        /\ \A k \in left :
            LET route == s.inp3_routes[k] IN
            /\ s.said[route.via] \in 1..(Horizon - 1)
            /\ route.time = Offer(s, route.via)
            /\ route.time <= Limit
        /\ Inp3Hop(s).time = IF times = {} THEN 0 ELSE Min(times)

Supported ==
    \A n \in Node, v \in Via :
        LET r == node[n].routes[v] IN r.locked \/ r.quality <= node[n].word[v]

Locked ==
    \A n \in Node : node[n].locked = (\E v \in Via : node[n].routes[v].locked)

\* The one RIF a step adds is at the end of the queue; the node had its
\* routes in this order when it was told.
NoneBack ==
    [][\A n \in Node :
        LET q == queue'[n] IN
        Len(q) > Len(queue[n]) /\ q[Len(q)] < Horizon => node[n].inp3_routes[1].via # "peer"]_vars

\* What the other node should have heard, 0 for no route.
ForPeer(s) ==
    LET hop == Inp3Hop(s) IN
    IF hop = NoHop \/ hop.via = "peer" \/ hop.time > PeerLimit THEN 0 ELSE hop.time

Agree ==
    /\ \A n \in Node :
        LET heard == node[Other(n)].said["peer"] IN
        /\ ForPeer(node[n]) = IF heard = Horizon THEN 0 ELSE heard
        /\ Inp3Hop(node[n]).time =
                IF Offered(node[n]) = {} THEN 0 ELSE Min(Offered(node[n]))
    /\ ~\A n \in Node : Inp3Hop(node[n]).via = "peer"

Settles == <>[]Agree

Fades ==
    <>[]((\A n \in Node : offers[n] = 0 /\ ~node[n].locked)
            => \A n \in Node, v \in Via : node[n].routes[v].quality = 0)

====
