---- MODULE netrom_routing ----
\* The routes two NET/ROM nodes hold to a few destinations, and what each
\* has told the other of them, by NODES broadcasts and by INP3's RIFs.
\*
\* Matches packetd/protocol/src/netrom/routing.rs (Table: heard_nodes,
\* learn, lock, unlock, age, nodes_for, heard_rif, transport_changed,
\* next_rif, interlink, interlink_lost, link_lost) and what
\* packetd/src/router.rs does with it (fire_nodes, fire_inp3,
\* own_probe_reflected, on_tapped, link_lost).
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
\* NODES broadcast is a UI frame, which the other node hears or does not.
\*
\* A node is not always the only user of its end of the link.  A text
\* circuit, a circuit under another PID or ROSE may keep it up (Shared).
\* To give up the interlink and to have the link start over are then two
\* things.  The first alone leaves the other node with every route it was
\* told, and once this node is back on the link it has forgotten what it
\* told, so it has nothing to withdraw.  Hence the second goes with the
\* first (ResetsShared).
\*
\* What a node has to tell the other is the difference between what it last
\* told it and what it has for it now (Due).  A RIF is made only when the
\* link's queue has room for it, from the difference at that moment, and
\* what it says is then down as told.  Here a RIF has one RIP.  With more
\* destinations than the queue has room for, a telling takes several RIFs
\* and other things happen between them.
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
\* have stopped.
\*
\* Properties:
\*
\*   - InUse: every INP3 route a node holds that is not lost is what the
\*     latest word of its neighbor makes it now, and is within the node's
\*     limit; the node uses the fastest of them.
\*   - Supported: a learned NET/ROM route is worth no more than the
\*     latest word of its neighbor made it.  It may be worth less: the
\*     loss of the link takes a third from it.
\*   - Locked: the destination is locked exactly while a configured
\*     route to it remains.
\*   - KnowsTold: while the link is up, what a node has down as told is what
\*     the other heard last, or what is on its way to it.
\*   - NoneBack: no route is told to the neighbor it goes through.
\*   - Settles: in the end what a node last heard of the other is the
\*     route the other has for it, under the name the other has for the
\*     destination, or that it has none; a node uses the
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
\*     at the next refresh.  The INP3 specification has no refresh; LinBPQ
\*     has one.
\*   - When the route in use is lost and another is left, the other node is
\*     told the time of the one that is left, which is worse, and not first
\*     that there is none.  The INP3 specification calls both negative
\*     information, and has a node offer the best route it has.
\*   - A node tells the other nothing until its own RTT message has come
\*     back, but takes what it hears from the time it is taken for an INP3
\*     neighbor.  The INP3 specification has it do neither.
\*   - Bad news goes ahead of the frames that wait for the link, and the
\*     link is made again if it has not taken a RIF that carries some
\*     within a limit.  GivesUp stands for this too, and for an RTT message
\*     that nothing came back for.
\*   - A change of time alone is told without a name here.  The code
\*     repeats the destination's first alias with it.
\*
\* With two nodes the model cannot show a reset of one link that causes
\* the reset of another: the routes lost with the link to one neighbor are
\* bad news for a second, whose link may be reset for want of taking it in
\* time, which is bad news for the first.  How the limit is counted keeps
\* this from going on; docs/packetd/design/ax25-netrom-architecture.md,
\* "INP3", says how.
\*
\* Left out: options, and more than one name for a destination, both of
\* which are told as a changed name is; the other neighbors a node tells,
\* since nothing they are told comes back but as a word of "rest"; the limit
\* of three routes, of which there are two here; eviction from a full table
\* and `packetctl`'s forget, which take a route away as its loss does; the
\* timers that say how soon each kind of news is told, of which only the
\* order is kept; the provisional transport time before the first
\* measurement; the derated quality of a neighbor itself, which the next
\* broadcast restores; and normalization.
\*
\* A constant named for a rule is TRUE where the rule is kept.  With one
\* of them FALSE the model has a fault, and a configuration shows the
\* property that fails.

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Dests,              \* the destinations; NODES has only one of them
    MaxName,            \* "rest" calls a destination by a name in 1..MaxName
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
    WithdrawsTold,      \* urf-knn.68.456: what is told and gone is withdrawn
    TellsWithRoom,      \* urf-knn.68.503: a RIF is made when there is room
    LearnOnlyAdds,      \* urf-knn.68.461: a frame changes no quality
    LeastWithdraws,     \* urf-knn.68.466: too low a quality withdraws
    KeepsOtherLock,     \* urf-knn.68.458: the other configured route locks
    TellsRestart,       \* urf-knn.68.500: the router hears of a restart
    LockForgetsLearned, \* urf-knn.68.501: a configured route stands alone
    Shared,             \* another user keeps the link up
    ResetsShared        \* urf-knn.68.535: such a link starts over when given up

ASSUME /\ {Horizon, Limit, PeerLimit, MaxTransport, Cap, MaxQuality, MinQuality,
           Obsolescence} \subseteq Nat \ {0}
       /\ {Slack, Events, MaxName} \subseteq Nat
       /\ Dests # {} /\ IsFiniteSet(Dests)
       /\ PeerLimit <= Limit
       /\ Limit < Horizon
       /\ MinQuality < MaxQuality
       /\ {Inp3, Nodes, Locks, LimitWithdraws, MoveIsLimited, WithdrawsTold,
           TellsWithRoom, LearnOnlyAdds, LeastWithdraws, KeepsOtherLock,
           TellsRestart, LockForgetsLearned, Shared, ResetsShared} \subseteq BOOLEAN

Node == {"a", "b"}
Via == {"peer", "rest"}
Other(n) == IF n = "a" THEN "b" ELSE "a"
Min(s) == CHOOSE x \in s : \A y \in s : x <= y
Max(s) == CHOOSE x \in s : \A y \in s : x >= y

\* The destination that NODES and the configured routes are about.
Listed == CHOOSE d \in Dests : TRUE

VARIABLES
    node,    \* what each node keeps
    queue,   \* the RIFs each node has given its link to the other
    offers,  \* the quality "rest" has the destination at, for each node
    events

vars == <<node, queue, offers, events>>

NoRoute == [quality |-> 0, count |-> 0, locked |-> FALSE]

\* up: the node has the link.  inp3: the other is an INP3 neighbor.
\* measured: the node has its own RTT message back.  inp3_routes: the
\* fastest first.  told: the time the other was last told, 0 for none, and
\* told_name the name with it.  name: what "rest" calls the destination.
\* walk: the destinations that a refresh has still to repeat.  said, word
\* and heard_name are not in the code: the latest time and quality each
\* neighbor gave and the name the other gave, 0 for none.
NodeState ==
    [up : BOOLEAN, inp3 : BOOLEAN, measured : BOOLEAN,
     transport : 1..MaxTransport,
     inp3_routes : [Dests -> UNION {[1..k -> [via : Via, time : 1..Limit]] : k \in 0..2}],
     told : [Dests -> 0..PeerLimit],
     told_name : [Dests -> 0..MaxName],
     name : [Dests -> 0..MaxName],
     heard_name : [Dests -> 0..MaxName],
     walk : SUBSET Dests,
     said : [Dests -> [Via -> 0..Horizon]],
     routes : [Via -> [quality : 0..MaxQuality, count : 0..Obsolescence, locked : BOOLEAN]],
     locked : BOOLEAN,
     word : [Via -> 0..MaxQuality]]

TypeOK ==
    /\ node \in [Node -> NodeState]
    /\ \A n \in Node :
        /\ Len(queue[n]) <= Cap
        /\ \A k \in 1..Len(queue[n]) :
            queue[n][k] \in [dest : Dests, time : 1..Horizon, name : 0..MaxName]
    /\ offers \in [Node -> 0..MaxQuality]
    /\ events \in 0..Events

None == [d \in Dests |-> 0]

Init ==
    /\ node = [n \in Node |->
                [up |-> TRUE, inp3 |-> FALSE, measured |-> FALSE, transport |-> 1,
                 inp3_routes |-> [d \in Dests |-> <<>>], told |-> None, told_name |-> None,
                 name |-> None, heard_name |-> None, walk |-> {},
                 said |-> [d \in Dests |-> [v \in Via |-> 0]],
                 routes |-> [v \in Via |-> NoRoute], locked |-> FALSE,
                 word |-> [v \in Via |-> 0]]]
    /\ queue = [n \in Node |-> <<>>]
    /\ offers = [n \in Node |-> 0]
    /\ events = 0

----
\* The INP3 routes of one node to one destination.

Through(rs, v) == {k \in 1..Len(rs) : rs[k].via = v}

InOrder(rs) == IF Len(rs) = 2 /\ rs[2].time < rs[1].time THEN <<rs[2], rs[1]>> ELSE rs

Lose(rs, v) == SelectSeq(rs, LAMBDA r : r.via # v)

Take(rs, v, time) ==
    LET route == [via |-> v, time |-> time] IN
    InOrder(IF Through(rs, v) = {} THEN Append(rs, route)
            ELSE [k \in 1..Len(rs) |-> IF rs[k].via = v THEN route ELSE rs[k]])

HearTime(rs, v, time, limited) ==
    IF time >= Horizon THEN Lose(rs, v)
    ELSE IF time <= Limit THEN Take(rs, v, time)
    ELSE IF limited THEN Lose(rs, v)
    ELSE rs

\* The learned and configured NET/ROM routes of one node.
Held(routes) == {v \in Via : routes[v].quality > 0}

Best(routes) == CHOOSE v \in Held(routes) : \A w \in Held(routes) :
                    routes[w].quality <= routes[v].quality

NoHop == [via |-> "none", time |-> 0]

Inp3Hop(s, d) == IF s.inp3_routes[d] = <<>> THEN NoHop ELSE s.inp3_routes[d][1]

Withdraw(s, v) ==
    [s EXCEPT !.routes[v] = IF @.locked THEN @ ELSE NoRoute, !.word[v] = 0]

TwoThirds(quality) == IF quality <= 1 THEN quality ELSE (2 * quality) \div 3

\* Router::link_lost.  What the other node was told goes with the interlink.
Lost(s) ==
    [s EXCEPT !.up = FALSE, !.inp3 = FALSE, !.measured = FALSE,
              !.told = None, !.told_name = None, !.heard_name = None, !.walk = {},
              !.said = [d \in Dests |-> [@[d] EXCEPT !["peer"] = 0]],
              !.inp3_routes = [d \in Dests |-> Lose(@[d], "peer")],
              !.routes["peer"].quality = IF s.routes["peer"].locked THEN @ ELSE TwoThirds(@)]

----
\* What a node has to tell the other.

\* The time it has for the other, 0 for no route: none if the way there is
\* through the other, or is slower than the other takes.
ForPeer(s, d) ==
    LET hop == Inp3Hop(s, d) IN
    IF hop = NoHop \/ hop.via = "peer" \/ hop.time > PeerLimit THEN 0 ELSE hop.time

HasForPeer(s) == {d \in Dests : ForPeer(s, d) # 0}
Told(s) == {d \in Dests : s.told[d] # 0}

Worse(s) ==
    {d \in Told(s) : IF ForPeer(s, d) = 0 THEN WithdrawsTold ELSE ForPeer(s, d) - s.told[d] > Slack}
News(s) ==
    {d \in HasForPeer(s) : s.told[d] = 0 \/ s.told_name[d] # s.name[d]}
Better(s) ==
    {d \in Told(s) \cap HasForPeer(s) : s.told[d] - ForPeer(s, d) > Slack}

\* The first kind of news of which there is any, bad news before all other.
Due(s) ==
    IF ~s.measured THEN {}
    ELSE IF Worse(s) # {} THEN Worse(s)
    ELSE IF News(s) # {} THEN News(s)
    ELSE IF Better(s) # {} THEN Better(s)
    ELSE s.walk \cap HasForPeer(s)

\* A name goes with the first word of a destination, when it has changed and
\* in a refresh.
Rip(s, d) ==
    LET time == ForPeer(s, d)
        named == s.told[d] = 0 \/ s.told_name[d] # s.name[d] \/ d \in s.walk
    IN [dest |-> d, time |-> IF time = 0 THEN Horizon ELSE time,
        name |-> IF time # 0 /\ named THEN s.name[d] ELSE 0]

Telling(s, d) ==
    LET time == ForPeer(s, d)
    IN [s EXCEPT !.told[d] = time,
                 !.told_name[d] = IF time = 0 THEN 0 ELSE s.name[d],
                 !.walk = @ \ {d}]

Becomes(n, s, q) ==
    /\ node' = [node EXCEPT ![n] = s]
    /\ queue' = [queue EXCEPT ![n] = q]

Happens == events < Events /\ events' = events + 1

----
\* The link.

StartedOver(s) == [Lost(s) EXCEPT !.up = TRUE]

\* A link that another user keeps up is not down for the other end, which
\* hears of this only if the link starts over.
GivesUp(n) ==
    LET p == Other(n)
        startsOver == Shared /\ ResetsShared /\ node[p].up
    IN
    /\ node[n].up
    /\ Happens
    /\ node' = [node EXCEPT ![n] = Lost(@),
                            ![p] = IF startsOver THEN StartedOver(@) ELSE @]
    /\ queue' = [queue EXCEPT ![n] = <<>>, ![p] = IF startsOver THEN <<>> ELSE @]
    /\ UNCHANGED offers

\* The other end takes the link, or, if it still has the old one, has
\* that start over.  A link that another user kept up is taken as it is.
Links(n) ==
    LET p == Other(n)
        startsOver == node[p].up /\ ~Shared
    IN
    /\ ~node[n].up
    /\ node' = [node EXCEPT ![n].up = TRUE,
                            ![p] = IF startsOver /\ TellsRestart
                                   THEN StartedOver(@)
                                   ELSE [@ EXCEPT !.up = TRUE]]
    /\ queue' = [queue EXCEPT ![p] = IF startsOver /\ TellsRestart THEN <<>> ELSE @]
    /\ UNCHANGED <<offers, events>>

BothUp == \A n \in Node : node[n].up

\* The node's RTT message comes back.  The other end has seen it, so it
\* takes this node for an INP3 neighbor if it had not.
Measures(n) ==
    /\ Inp3
    /\ BothUp
    /\ ~node[n].measured
    /\ node' = [node EXCEPT ![n].measured = TRUE, ![n].inp3 = TRUE, ![Other(n)].inp3 = TRUE]
    /\ UNCHANGED <<queue, offers, events>>

TransportChanges(n) ==
    LET s == node[n] IN
    /\ Inp3
    /\ s.measured
    /\ Happens
    /\ \E t \in (1..MaxTransport) \ {s.transport} :
        LET moved(rs) ==
                LET at == Through(rs, "peer")
                    time == rs[Min(at)].time - s.transport + t
                IN IF at = {} THEN rs
                   ELSE IF ~MoveIsLimited /\ time <= Horizon THEN Take(rs, "peer", time)
                   ELSE HearTime(rs, "peer", time, TRUE)
        IN node' = [node EXCEPT ![n].transport = t,
                                ![n].inp3_routes = [d \in Dests |-> moved(@[d])]]
    /\ UNCHANGED <<queue, offers>>

----
\* INP3.

\* A RIF before the other is taken for an INP3 neighbor is not read.
HearsRif(n) ==
    LET p == Other(n)
        s == node[n]
        rip == Head(queue[p])
        d == rip.dest
        none == rip.time = Horizon
        heard == [s EXCEPT !.said[d]["peer"] = rip.time,
                           !.heard_name[d] = IF none THEN 0 ELSE IF rip.name = 0 THEN @ ELSE rip.name,
                           !.inp3_routes[d] = HearTime(@, "peer",
                                IF none THEN Horizon ELSE rip.time + s.transport,
                                LimitWithdraws)]
    IN
    /\ BothUp
    /\ queue[p] # <<>>
    /\ queue' = [queue EXCEPT ![p] = Tail(@)]
    /\ node' = [node EXCEPT ![n] = IF ~s.inp3 THEN s
                                   ELSE IF none /\ d = Listed THEN Withdraw(heard, "peer")
                                   ELSE heard]
    /\ UNCHANGED <<offers, events>>

RestSays(n) ==
    /\ Inp3
    /\ Happens
    /\ \E d \in Dests : \E time \in (1..Horizon) \ {node[n].said[d]["rest"]} :
        LET heard == [node[n] EXCEPT !.said[d]["rest"] = time,
                                     !.inp3_routes[d] = HearTime(@, "rest", time, LimitWithdraws)]
        IN node' = [node EXCEPT ![n] = IF time = Horizon /\ d = Listed
                                       THEN Withdraw(heard, "rest") ELSE heard]
    /\ UNCHANGED <<queue, offers>>

RestNames(n) ==
    /\ Inp3
    /\ Happens
    /\ \E d \in Dests : \E name \in (1..MaxName) \ {node[n].name[d]} :
        /\ node[n].said[d]["rest"] \in 1..(Horizon - 1)
        /\ node' = [node EXCEPT ![n].name[d] = name]
    /\ UNCHANGED <<queue, offers>>

\* The link to "rest" goes.
RestLost(n) ==
    LET s == node[n]
        after == [s EXCEPT !.said = [d \in Dests |-> [@[d] EXCEPT !["rest"] = 0]],
                           !.inp3_routes = [d \in Dests |-> Lose(@[d], "rest")],
                           !.routes["rest"].quality = IF s.routes["rest"].locked THEN @
                                                      ELSE TwoThirds(@)]
    IN
    /\ Inp3
    /\ \E d \in Dests : s.said[d]["rest"] # 0
    /\ Happens
    /\ node' = [node EXCEPT ![n] = after]
    /\ UNCHANGED <<queue, offers>>

\* The next RIF.  With TellsWithRoom FALSE it is made whether or not the
\* queue has room, and is dropped if it has none.
Tells(n) ==
    LET s == node[n]
        room == Len(queue[n]) < Cap
    IN
    /\ Inp3
    /\ TellsWithRoom => room
    /\ \E d \in Due(s) :
        Becomes(n, Telling(s, d), IF room THEN Append(queue[n], Rip(s, d)) ELSE queue[n])
    /\ UNCHANGED <<offers, events>>

\* The refresh is minutes apart, so the link has sent what it had.
RefreshDue(n) ==
    LET s == node[n] IN
    /\ Inp3
    /\ s.measured
    /\ queue[n] = <<>>
    /\ Due(s) = {}
    /\ HasForPeer(s) # {}
    /\ node' = [node EXCEPT ![n].walk = HasForPeer(s)]
    /\ UNCHANGED <<queue, offers, events>>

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
    LET hop == Inp3Hop(s, Listed)
        way == IF hop # NoHop
               THEN [via |-> hop.via,
                     quality |-> IF hop.time < MaxQuality THEN MaxQuality - hop.time ELSE 0]
               ELSE IF Held(s.routes) # {}
               THEN [via |-> Best(s.routes), quality |-> s.routes[Best(s.routes)].quality]
               ELSE [via |-> "none", quality |-> 0]
    IN IF way.quality < MinQuality THEN [via |-> "none", quality |-> 0] ELSE way

\* The node's interval passes: Table::age.  A port broadcasts at an
\* interval of its own, so a node may broadcast many times between two
\* agings, or age many times between two broadcasts.
Ages(n) ==
    /\ Nodes
    /\ node' = [node EXCEPT ![n] = Aged(@)]
    /\ UNCHANGED <<queue, offers, events>>

\* A way through the node that hears it is a loop, and withdraws.
Broadcasts(n) ==
    LET p == Other(n)
        entry == Entry(node[n])
        quality == IF entry.via = "peer" THEN 0 ELSE entry.quality - 1
    IN
    /\ Nodes
    /\ \E heard \in BOOLEAN :
        node' = [node EXCEPT ![p] = IF heard /\ entry.via # "none"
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
        \/ HearsRif(n) \/ RestSays(n) \/ RestNames(n) \/ RestLost(n)
        \/ Tells(n) \/ RefreshDue(n)
        \/ RestOffers(n) \/ RestBroadcasts(n) \/ Ages(n) \/ Broadcasts(n)
        \/ \E v \in Via : Learns(n, v) \/ Lock(n, v) \/ Unlock(n, v)

Fairness ==
    \A n \in Node :
        /\ WF_vars(Links(n))
        /\ WF_vars(Measures(n))
        /\ WF_vars(HearsRif(n))
        /\ WF_vars(Tells(n))
        /\ WF_vars(RefreshDue(n))
        /\ WF_vars(RestBroadcasts(n))
        /\ WF_vars(Ages(n))
        /\ WF_vars(Broadcasts(n))

Spec == Init /\ [][Next]_vars /\ Fairness

----
Offer(s, d, v) == s.said[d][v] + (IF v = "peer" THEN s.transport ELSE 0)

Offered(s, d) ==
    {time \in 1..Limit : \E v \in Via :
        s.said[d][v] \in 1..(Horizon - 1) /\ time = Offer(s, d, v)}

InUse ==
    \A n \in Node, d \in Dests :
        LET s == node[n]
            routes == s.inp3_routes[d]
            times == {routes[k].time : k \in 1..Len(routes)}
        IN
        /\ \A k \in 1..Len(routes) :
            /\ s.said[d][routes[k].via] \in 1..(Horizon - 1)
            /\ routes[k].time = Offer(s, d, routes[k].via)
            /\ routes[k].time <= Limit
        /\ Inp3Hop(s, d).time = IF times = {} THEN 0 ELSE Min(times)

KnowsTold ==
    \A n \in Node, d \in Dests :
        LET waiting == {k \in 1..Len(queue[n]) : queue[n][k].dest = d}
            last == IF waiting = {} THEN node[Other(n)].said[d]["peer"]
                    ELSE queue[n][Max(waiting)].time
        IN BothUp /\ node[n].measured => node[n].told[d] = IF last = Horizon THEN 0 ELSE last

Supported ==
    \A n \in Node, v \in Via :
        LET r == node[n].routes[v] IN r.locked \/ r.quality <= node[n].word[v]

Locked ==
    \A n \in Node : node[n].locked = (\E v \in Via : node[n].routes[v].locked)

\* The one RIF a step adds is at the end of the queue; the node had its
\* routes in this order when it was told.
NoneBack ==
    [][\A n \in Node :
        LET q == queue'[n]
            rip == q[Len(q)]
        IN Len(q) > Len(queue[n]) /\ rip.time < Horizon
               => Inp3Hop(node[n], rip.dest).via # "peer"]_vars

Agree ==
    \A d \in Dests :
        /\ \A n \in Node :
            LET other == node[Other(n)]
                heard == other.said[d]["peer"]
            IN
            /\ ForPeer(node[n], d) = IF heard = Horizon THEN 0 ELSE heard
            /\ d \in HasForPeer(node[n]) => other.heard_name[d] = node[n].name[d]
            /\ Inp3Hop(node[n], d).time =
                    IF Offered(node[n], d) = {} THEN 0 ELSE Min(Offered(node[n], d))
        /\ ~\A n \in Node : Inp3Hop(node[n], d).via = "peer"

Settles == <>[]Agree

Fades ==
    <>[]((\A n \in Node : offers[n] = 0 /\ ~node[n].locked)
            => \A n \in Node, v \in Via : node[n].routes[v].quality = 0)

====
