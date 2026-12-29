---- MODULE flexnet_routes ----
\* How FlexNet nodes come to agree on the way to one destination.  The
\* rules are in docs/packetd/design/flexnet.md, "Choosing and announcing
\* routes"; they are FluxNet's, read from its source.
\*
\* Nodes are joined by links, each a reliable queue either way (the link
\* itself, and whose turn it is to send, are flexnet_link.tla's).  One
\* node is the destination.  It announces nothing of itself: a neighbor
\* knows it by the link it has to it, at the cost it measured, which is 1
\* here.  Every other node keeps, for each neighbor, the cost that
\* neighbor last announced, and uses the cheapest.
\*
\* A node announces to a neighbor its own cost and one more, which stands
\* for the cost of the link and the surcharge.  It announces nothing to
\* the neighbor its own route goes through, and a cost over the ceiling
\* is no route.  What it sends depends on what it last sent there:
\*
\*   - A route it can no longer offer is withdrawn, with a cost of 0.
\*   - A cost that has gone up is sent.
\*   - A route not sent before, or a cost that has gone down, is sent
\*     only when it is better by a quarter than what that neighbor
\*     offers us, or than what we last sent it if it offers nothing, and
\*     only while the node is not holding down.
\*
\* A node holds down when its own cost goes up or its route is lost, so
\* that bad news goes ahead of good.  In FlexNet the hold lasts a time
\* that depends on the cost.  Here it may end at any moment, so what is
\* checked holds however long it lasts.
\*
\* A link may go down, and its two nodes then forget what they heard and
\* said on it.  One may come back up, and its nodes begin again there.
\*
\* What is checked, for states that are quiet, which is when nothing is
\* on its way and no node has anything to send even with its hold ended:
\* every route a node has leads to the destination (RoutesLeadThere), and
\* every node joined to the destination has a route (JoinedHaveRoutes).
\* No cost is ever over the ceiling (TypeOK).  At every moment, a call
\* that a node places by its table goes to a neighbor whose link is up
\* and that offers a route, and only while the node is not holding down
\* (CallsGoToANeighbor).  And liveness, given that
\* each node goes on sending and reading and that holds end: the nodes
\* come to rest (Settles).  A route to a destination that is gone is
\* counted up to the ceiling and then dropped.
\*
\* The model leaves out the eighth that a node adds to the figure it
\* sends.  With it, the sender holds its sum against the neighbor's
\* ceiling and the neighbor holds the figure, an eighth larger, against
\* its own.  A route whose sum is within an eighth of the ceiling is
\* then announced and not kept, so JoinedHaveRoutes is true of the code
\* only where costs stay under eight ninths of the ceiling.  The tests
\* that join tables as this model does keep their costs far below it.
\*
\* Fault seeds bugs.  "KeepsWithdrawn": a node says nothing when it can
\* no longer offer a route it sent.  "HidesBadNews": a node says nothing
\* when the cost it sent has gone up.  "CallsWhileHeld": a node places a
\* call by its table though it is holding down.
\*
\* To check:
\*   tlc -deadlock -config flexnet_routes.cfg flexnet_routes

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Nodes,      \* every node, the destination among them
    Dest,       \* the destination
    Links,      \* the links there are, each a set of two nodes
    Ceiling,    \* the largest cost that is still a route
    Drops,      \* how many times a link goes down
    Restores,   \* how many times a link comes back up
    Fault       \* the seeded bug, or "None"

ASSUME Dest \in Nodes
ASSUME \A l \in Links : l \subseteq Nodes /\ Cardinality(l) = 2
ASSUME Ceiling \in Nat /\ Ceiling >= 2
ASSUME Drops \in Nat /\ Restores \in Nat
ASSUME Fault \in {"None", "KeepsWithdrawn", "HidesBadNews", "CallsWhileHeld"}

Routers == Nodes \ {Dest}
Costs == 0..Ceiling

VARIABLES
    up,         \* the links that are up
    heard,      \* heard[n][p]: the cost p last announced to n, 0 for none
    told,       \* told[n][p]: the cost n last announced to p, 0 for none
    wire,       \* wire[n][p]: what n has sent p and p has not read
    hold,       \* the node is holding down
    dropped,    \* links that have gone down, in all
    restored    \* links that have come back, in all

vars == <<up, heard, told, wire, hold, dropped, restored>>

TypeOK ==
    /\ up \subseteq Links
    /\ heard \in [Routers -> [Nodes -> Costs]]
    /\ told \in [Routers -> [Routers -> Costs]]
    /\ wire \in [Routers -> [Routers -> Seq(Costs)]]
    /\ hold \in [Routers -> BOOLEAN]
    /\ dropped \in 0..Drops
    /\ restored \in 0..Restores

Direct(n, links) == IF {n, Dest} \in links THEN 1 ELSE 0

Init ==
    /\ up = Links
    /\ heard = [n \in Routers |->
                    [p \in Nodes |-> IF p = Dest THEN Direct(n, Links) ELSE 0]]
    /\ told = [n \in Routers |-> [p \in Routers |-> 0]]
    /\ wire = [n \in Routers |-> [p \in Routers |-> <<>>]]
    /\ hold = [n \in Routers |-> FALSE]
    /\ dropped = 0
    /\ restored = 0

\* ---- A node's own route ----

Offered(h) == {p \in Nodes : h[p] > 0}

BestOf(h) ==
    IF Offered(h) = {} THEN 0
    ELSE CHOOSE c \in Costs :
            /\ \E p \in Offered(h) : h[p] = c
            /\ \A p \in Offered(h) : h[p] >= c

ViaOf(h) == CHOOSE p \in Offered(h) : h[p] = BestOf(h)

Best(n) == BestOf(heard[n])
Via(n) == ViaOf(heard[n])

Worse(before, after) == before > 0 /\ (after = 0 \/ after > before)

\* The neighbor a call that n places by its table goes to: a set of one,
\* or of none when the table does not route the call.
CallGoesTo(n) ==
    IF Best(n) = 0 \/ (hold[n] /\ Fault /= "CallsWhileHeld") THEN {}
    ELSE {Via(n)}

\* ---- What a node announces ----

Raw(n, p) ==
    IF Best(n) = 0 \/ Via(n) = p \/ Best(n) + 1 > Ceiling THEN 0
    ELSE Best(n) + 1

BetterByAQuarter(raw, than) == (5 * raw) \div 4 < than

\* What n has to send p, given whether it is holding down: a cost, or
\* Nothing.
Nothing == -1

Wants(n, p, holding) ==
    LET raw == Raw(n, p)
        prev == told[n][p]
        theirs == heard[n][p]
        improves == IF theirs > 0 THEN BetterByAQuarter(raw, theirs)
                    ELSE prev = 0 \/ BetterByAQuarter(raw, prev)
    IN
    CASE raw = 0 /\ prev = 0 -> Nothing
      [] raw = 0 /\ prev > 0 ->
            IF Fault = "KeepsWithdrawn" THEN Nothing ELSE 0
      [] raw > 0 /\ prev = 0 ->
            IF ~holding /\ improves THEN raw ELSE Nothing
      [] raw > 0 /\ prev > 0 /\ raw > prev ->
            IF Fault = "HidesBadNews" THEN Nothing ELSE raw
      [] raw > 0 /\ prev > 0 /\ raw = prev -> Nothing
      [] OTHER ->
            IF ~holding /\ improves THEN raw ELSE Nothing

Joined(n, p) == n \in Routers /\ p \in Routers /\ {n, p} \in up

Tell(n, p) ==
    /\ Joined(n, p)
    /\ Wants(n, p, hold[n]) /= Nothing
    /\ wire' = [wire EXCEPT ![n][p] = Append(@, Wants(n, p, hold[n]))]
    /\ told' = [told EXCEPT ![n][p] = Wants(n, p, hold[n])]
    /\ UNCHANGED <<up, heard, hold, dropped, restored>>

Hear(p, n) ==
    /\ Joined(n, p)
    /\ wire[n][p] /= <<>>
    /\ LET after == [heard[p] EXCEPT ![n] = Head(wire[n][p])]
       IN /\ heard' = [heard EXCEPT ![p] = after]
          /\ hold' = [hold EXCEPT ![p] =
                         @ \/ Worse(BestOf(heard[p]), BestOf(after))]
    /\ wire' = [wire EXCEPT ![n][p] = Tail(@)]
    /\ UNCHANGED <<up, told, dropped, restored>>

HoldEnds(n) ==
    /\ hold[n]
    /\ hold' = [hold EXCEPT ![n] = FALSE]
    /\ UNCHANGED <<up, heard, told, wire, dropped, restored>>

\* What a node has heard once the link to p is gone.
Without(n, p) == [heard[n] EXCEPT ![p] = 0]

Drop(link) ==
    /\ link \in up
    /\ dropped < Drops
    /\ up' = up \ {link}
    /\ dropped' = dropped + 1
    /\ heard' = [n \in Routers |->
                    IF n \in link
                    THEN [p \in Nodes |-> IF p \in link THEN 0 ELSE heard[n][p]]
                    ELSE heard[n]]
    /\ told' = [n \in Routers |-> [p \in Routers |->
                    IF {n, p} = link THEN 0 ELSE told[n][p]]]
    /\ wire' = [n \in Routers |-> [p \in Routers |->
                    IF {n, p} = link THEN <<>> ELSE wire[n][p]]]
    /\ hold' = [n \in Routers |->
                    IF n \in link
                    THEN hold[n] \/ Worse(Best(n), BestOf(heard'[n]))
                    ELSE hold[n]]
    /\ UNCHANGED restored

Restore(link) ==
    /\ link \in Links \ up
    /\ restored < Restores
    /\ up' = up \cup {link}
    /\ restored' = restored + 1
    /\ heard' = [n \in Routers |->
                    IF n \in link /\ Dest \in link
                    THEN [heard[n] EXCEPT ![Dest] = 1]
                    ELSE heard[n]]
    /\ UNCHANGED <<told, wire, hold, dropped>>

Next ==
    \/ \E n, p \in Routers : Tell(n, p) \/ Hear(p, n)
    \/ \E n \in Routers : HoldEnds(n)
    \/ \E link \in Links : Drop(link) \/ Restore(link)

Fairness ==
    /\ \A n, p \in Routers : WF_vars(Tell(n, p)) /\ WF_vars(Hear(p, n))
    /\ \A n \in Routers : WF_vars(HoldEnds(n))

Spec == Init /\ [][Next]_vars /\ Fairness

\* ---- What is checked ----

Quiet ==
    \A n, p \in Routers :
        /\ wire[n][p] = <<>>
        /\ Joined(n, p) => Wants(n, p, FALSE) = Nothing

RECURSIVE Leads(_, _)
Leads(n, hops) ==
    IF n = Dest THEN TRUE
    ELSE IF hops = 0 \/ Best(n) = 0 THEN FALSE
    ELSE Leads(Via(n), hops - 1)

RECURSIVE Around(_, _)
Around(reached, hops) ==
    IF hops = 0 THEN reached
    ELSE Around(reached \cup {n \in Nodes : \E m \in reached : {n, m} \in up},
                hops - 1)

JoinedToDest == Around({Dest}, Cardinality(Nodes))

RoutesLeadThere ==
    Quiet => \A n \in Routers : Best(n) > 0 => Leads(n, Cardinality(Nodes))

JoinedHaveRoutes ==
    Quiet => \A n \in Routers : n \in JoinedToDest => Best(n) > 0

CallsGoToANeighbor ==
    \A n \in Routers : \A p \in CallGoesTo(n) :
        /\ ~hold[n]
        /\ {n, p} \in up
        /\ heard[n][p] \in 1..Ceiling

Settles == <>[]Quiet

====
