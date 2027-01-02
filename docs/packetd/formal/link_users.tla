\* SPDX-License-Identifier: ISC
---- MODULE link_users ----
\* The users of one AX.25 link: how each joins it, writes on it, and leaves
\* it, and what a link that starts over does to each of them.
\*
\* Matches packetd/src/link_thread.rs (serve, close_if_sent,
\* give_up_on_the_leaving, abort, drop_user, disconnect_if_sent, link_came_up)
\* and its queue of writes (Queued).  end_cause.tla has the cause that each user
\* is told, and ax25_connected.tla the frames beneath.
\*
\* A user has one place on the link: that of the text circuit, that of a
\* circuit under a PID, or that of a network layer.  One user after another
\* may have the same place.  The link stays up while any place is taken.
\* One that a neighbor placed and that was accepted for a network layer
\* (ForLayers) also stays up until a network layer has joined it, though a
\* text circuit comes and goes before that.  Who placed the link makes no
\* other difference.
\*
\* A user's writes are counted, not told apart.  They wait in the link's
\* queue (waiting), go on the air (air), and are done once the peer has
\* acknowledged them (acked).  A frame on the air cannot be taken back, so
\* what a user that has gone had there still has to be acknowledged (stale).
\*
\* A place may be taken while its last user is still on the link: a network
\* layer that has asked to leave is given a new end, and a call from the peer
\* is accepted as a text circuit while the earlier one is there.  The new
\* user has counts of its own.  The one that was there is closed, and what it
\* wrote is still owed to the peer: it goes before anything that the new
\* user writes (owed, and owedAir once it is on the air), and it is nobody's
\* when it is acknowledged.  The link gives up on it when the peer has taken
\* none of it for N2 polls.
\*
\* A link starts over at the peer's SABM(E) or after an FRMR.  What a text
\* circuit had on the air is then lost, and what the others had there goes
\* again.  After an FRMR that found the peer busy the link is let go with
\* DISC and asked for again, and then what everyone had on the air is lost.
\*
\* ROSE is the exception among the network layers.  On a link that starts
\* over it is given a new end, and nothing written by the old one goes on
\* the new link, whether it was on the air or still waiting, and neither
\* does what a user before it in its place still had owed.  With the
\* neighbor's option calls_survive_link_reset (CallsSurvive) ROSE is treated
\* as the other layers are, except on a link that was let go.
\*
\* To leave the link and to give it up are two things.  A user that leaves
\* says nothing of the link, and neither does a client that aborts its
\* circuit.  A network layer gives the link up because it no longer works:
\* the peer does not take what it is sent, or does not answer.  What the
\* layer and its peer hold of each other is void then, and the peer learns
\* of it only from the link (urf-knn.68.535).
\*
\* Properties:
\*
\*   Counts   every write of a user is waiting, on the air, acknowledged or
\*            lost, and is counted for no other user.
\*   Told     a user has been told of a reset since it last lost anything.
\*   Empty    nothing waits in the queue for a user that has gone.
\*   Fresh    a user that comes to a place has counted nothing yet.
\*   Apart    a text circuit does not join a link that a network layer uses.
\*   Leaves   a user that asks to leave is closed in the end, whoever stays.
\*   Ends     a link that has had the user it is for, and that nobody is
\*            left on, comes down in the end.
\*   Renewed  no link stays as it was once a network layer has given it up.
\*   NothingAgain  nothing waits to go for ROSE on a link that has just
\*            started over.
\*
\* The code goes by itself, and not by AX.25, in all but the last: the
\* standard has one user on a link.
\*
\* Left out: the order of the writes in the queue; what the peer sends, and
\* how each kind of user is given it; the options; and a link whose user
\* never comes, which kill_timeout ends.  An acknowledgment
\* that never comes ends the whole link (LinkFails).
\*
\* Each constant named for a rule is TRUE where the rule is kept, and a
\* configuration with it FALSE shows the property that fails:
\*
\*   NamesUser    a write names the user, and not only its place (.526)
\*   DropsQueued  what a user had waiting goes with it (.433)
\*   TellsAll     each user that lost anything is told (.431)
\*   ClosesAll    a network layer that has asked to leave is closed as any
\*                other user is, and does not wait for the link's end
\*   RenewsShared a link that a network layer gives up while others use it
\*                starts over (.535)
\*   OwnRecord    a user that takes a place has a record of its own, and not
\*                that of the user before it (.689)
\*
\* The numbers are those of issues under urf-knn.68.

EXTENDS Integers

CONSTANTS
    Text,           \* the place of the text circuit
    Pids,           \* the places of circuits under PIDs
    Layers,         \* the places of network layers
    Rose,           \* those of them that are ROSE's
    CallsSurvive,   \* ROSE's calls survive a link that starts over
    MaxWrite,       \* writes of each user
    MaxJoins,       \* users that have each place, one after another
    MaxRestarts,
    NamesUser,
    DropsQueued,
    TellsAll,
    ClosesAll,
    RenewsShared,
    OwnRecord,
    ForLayers       \* the link was accepted for a network layer

Places == {Text} \cup Pids \cup Layers

ASSUME /\ {MaxWrite, MaxJoins} \subseteq Nat \ {0}
       /\ MaxRestarts \in Nat
       /\ Rose \subseteq Layers
       /\ {NamesUser, DropsQueued, TellsAll, ClosesAll,
           RenewsShared, OwnRecord, ForLayers, CallsSurvive} \subseteq BOOLEAN

VARIABLES
    user,       \* "none", "on", or "leaving" once it has asked to leave
    joins,      \* users that have had the place
    taken,      \* the user's writes that the link took
    waiting,
    air,
    acked,
    lost,
    known,      \* lost writes that the user was told of by a reset
    stale,      \* writes on the air of users that have gone
    owed,       \* writes that wait, of users whose place another took
    owedAir,    \* the same, on the air
    link,       \* "up", "closing" once DISC is sent, or "down"
    restarts,
    failed      \* a network layer gave up the link, which is as it was

writes == <<taken, waiting, air, acked, lost, known, stale, owed, owedAir>>
vars == <<user, joins, writes, link, restarts, failed>>

Zero == [p \in Places |-> 0]

TypeOK ==
    /\ user \in [Places -> {"none", "on", "leaving"}]
    /\ joins \in [Places -> 0 .. MaxJoins]
    /\ taken \in [Places -> 0 .. MaxWrite]
    /\ waiting \in [Places -> 0 .. MaxJoins * MaxWrite]
    /\ air \in [Places -> 0 .. MaxJoins * MaxWrite]
    /\ acked \in [Places -> 0 .. MaxJoins * MaxWrite]
    /\ lost \in [Places -> 0 .. MaxJoins * MaxWrite]
    /\ known \in [Places -> 0 .. MaxJoins * MaxWrite]
    /\ stale \in [Places -> 0 .. MaxJoins * MaxWrite]
    /\ owed \in [Places -> 0 .. MaxJoins * MaxWrite]
    /\ owedAir \in [Places -> 0 .. MaxJoins * MaxWrite]
    /\ link \in {"up", "closing", "down"}
    /\ restarts \in 0 .. MaxRestarts
    /\ failed \in BOOLEAN

Init ==
    /\ user = [p \in Places |-> "none"]
    /\ joins = Zero
    /\ taken = Zero
    /\ waiting = Zero
    /\ air = Zero
    /\ acked = Zero
    /\ lost = Zero
    /\ known = Zero
    /\ stale = Zero
    /\ owed = Zero
    /\ owedAir = Zero
    /\ link = "up"
    /\ restarts = 0
    /\ failed = FALSE

Users == {p \in Places : user[p] # "none"}
Used == \E p \in IF ForLayers THEN Layers ELSE Places : joins[p] > 0

----
\* The users.

\* A place that is taken is refused, and so is a text circuit where a
\* network layer is.  The counts are the new user's own.
Join(p) ==
    /\ link = "up"
    /\ user[p] = "none"
    /\ joins[p] < MaxJoins
    /\ p = Text => Users \cap Layers = {}
    /\ user' = [user EXCEPT ![p] = "on"]
    /\ joins' = [joins EXCEPT ![p] = @ + 1]
    /\ taken' = [taken EXCEPT ![p] = 0]
    /\ acked' = [acked EXCEPT ![p] = 0]
    /\ lost' = [lost EXCEPT ![p] = 0]
    /\ known' = [known EXCEPT ![p] = 0]
    /\ UNCHANGED <<waiting, air, stale, owed, owedAir, link, restarts, failed>>

Write(p) ==
    /\ link = "up"
    /\ user[p] = "on"
    /\ taken[p] < MaxWrite
    /\ taken' = [taken EXCEPT ![p] = @ + 1]
    /\ waiting' = [waiting EXCEPT ![p] = @ + 1]
    /\ UNCHANGED <<user, joins, air, acked, lost, known, stale, owed, owedAir,
                   link, restarts, failed>>

\* A place is taken while its last user is still on the link.  A network
\* layer that is leaving is given a new end, by a frame of its protocol or a
\* call of its own, and a call from the peer is accepted as a text circuit
\* whatever the earlier one was doing.  What the earlier user wrote is owed.
\* Without OwnRecord the new user is given the earlier one's record.
Takes(p) ==
    /\ link = "up"
    /\ \/ p = Text /\ user[p] # "none"
       \/ p \in Layers /\ user[p] = "leaving"
    /\ joins[p] < MaxJoins
    /\ user' = [user EXCEPT ![p] = "on"]
    /\ joins' = [joins EXCEPT ![p] = @ + 1]
    /\ IF OwnRecord
       THEN /\ taken' = [taken EXCEPT ![p] = 0]
            /\ acked' = [acked EXCEPT ![p] = 0]
            /\ lost' = [lost EXCEPT ![p] = 0]
            /\ known' = [known EXCEPT ![p] = 0]
            /\ owed' = [owed EXCEPT ![p] = @ + waiting[p]]
            /\ owedAir' = [owedAir EXCEPT ![p] = @ + air[p]]
            /\ waiting' = [waiting EXCEPT ![p] = 0]
            /\ air' = [air EXCEPT ![p] = 0]
       ELSE UNCHANGED <<taken, acked, lost, known, owed, owedAir, waiting, air>>
    /\ UNCHANGED <<stale, link, restarts, failed>>

Ask(p) ==
    /\ user[p] = "on"
    /\ user' = [user EXCEPT ![p] = "leaving"]
    /\ UNCHANGED <<joins, writes, link, restarts, failed>>

\* The user goes.  What is owed for those before it in its place stays
\* owed, unless the user is a network layer that gives the link up.
Goes(p, givesUp) ==
    /\ user' = [user EXCEPT ![p] = "none"]
    /\ waiting' = [waiting EXCEPT ![p] = IF DropsQueued THEN 0 ELSE @]
    /\ stale' = [stale EXCEPT ![p] = @ + air[p] + (IF givesUp THEN owedAir[p] ELSE 0)]
    /\ air' = [air EXCEPT ![p] = 0]
    /\ owed' = [owed EXCEPT ![p] = IF givesUp THEN 0 ELSE @]
    /\ owedAir' = [owedAir EXCEPT ![p] = IF givesUp THEN 0 ELSE @]
    /\ UNCHANGED <<joins, taken, acked, lost, known, restarts>>

\* The user goes, and the link stays.
Close(p) == Goes(p, FALSE) /\ UNCHANGED <<link, failed>>

\* The peer has taken nothing for N2 polls of what a user before this one
\* in the place had written.  What waits of it is dropped.
GivenUp(p) ==
    /\ link = "up"
    /\ owed[p] + owedAir[p] > 0
    /\ owed' = [owed EXCEPT ![p] = 0]
    /\ stale' = [stale EXCEPT ![p] = @ + owedAir[p]]
    /\ owedAir' = [owedAir EXCEPT ![p] = 0]
    /\ UNCHANGED <<user, joins, taken, waiting, air, acked, lost, known, link, restarts, failed>>

\* All that the user wrote is acknowledged, and others stay, or the link
\* still waits for the user it is for.  The last to leave is closed with the
\* link.
ClosesAlone(p) ==
    /\ link = "up"
    /\ user[p] = "leaving"
    /\ waiting[p] = 0
    /\ air[p] = 0
    /\ Users # {p} \/ ~Used
    /\ p \in Layers => ClosesAll
    /\ Close(p)

\* A client aborts its circuit, or a user has asked to leave and the peer has
\* taken nothing of its writes for N2 polls.
Abort(p) ==
    /\ link = "up"
    /\ user[p] # "none"
    /\ p \in Layers => user[p] = "leaving"
    /\ Close(p)

----
\* The link.

\* What is owed for the user before goes first.
Send(p) ==
    /\ link = "up"
    /\ IF owed[p] > 0
       THEN /\ owed' = [owed EXCEPT ![p] = @ - 1]
            /\ owedAir' = [owedAir EXCEPT ![p] = @ + 1]
            /\ UNCHANGED <<waiting, air>>
       ELSE /\ waiting[p] > 0
            /\ waiting' = [waiting EXCEPT ![p] = @ - 1]
            /\ air' = [air EXCEPT ![p] = @ + 1]
            /\ UNCHANGED <<owed, owedAir>>
    /\ UNCHANGED <<user, joins, taken, acked, lost, known, stale, link, restarts, failed>>

\* What was sent first is acknowledged first.
Acknowledge(p) ==
    /\ link = "up"
    /\ IF stale[p] > 0
       THEN /\ stale' = [stale EXCEPT ![p] = @ - 1]
            /\ acked' = [acked EXCEPT ![p] = IF NamesUser \/ user[p] = "none" THEN @ ELSE @ + 1]
            /\ UNCHANGED <<air, owedAir>>
       ELSE IF owedAir[p] > 0
       THEN /\ owedAir' = [owedAir EXCEPT ![p] = @ - 1]
            /\ acked' = [acked EXCEPT ![p] = IF NamesUser \/ user[p] = "none" THEN @ ELSE @ + 1]
            /\ UNCHANGED <<air, stale>>
       ELSE /\ air[p] > 0
            /\ air' = [air EXCEPT ![p] = @ - 1]
            /\ acked' = [acked EXCEPT ![p] = @ + 1]
            /\ UNCHANGED <<stale, owedAir>>
    /\ UNCHANGED <<user, joins, taken, waiting, owed, lost, known, link, restarts, failed>>

\* letGo: DISC was sent and the link asked for again.  gone: the users that
\* go as it starts over.  A place of ROSE's is as if a new user had it: the
\* counts are its own, and nothing of the old one's is left.  What is owed
\* for a user before the one in a place follows the rule of the place, and
\* is dropped with a network layer that goes.
Restarts(letGo, gone) ==
    LET loses(p) == p = Text \/ letGo
        fresh(p) == p \in Rose \ gone /\ (letGo \/ ~CallsSurvive)
        onAir(p) == IF p \in gone THEN 0 ELSE air[p]
        \* What another user of the place had on the air.
        again(p) == IF NamesUser THEN 0 ELSE stale[p]
        hears(p) == p = Text \/ TellsAll
        queued(p) == IF p \in gone /\ DropsQueued THEN 0 ELSE waiting[p]
        lostNow == [p \in Places |-> lost[p] + (IF loses(p) THEN onAir(p) ELSE 0)]
        owedNow(p) == IF fresh(p) \/ p \in gone THEN 0
                      ELSE IF loses(p) THEN owed[p]
                      ELSE owed[p] + owedAir[p]
    IN
    /\ link = "up"
    /\ restarts < MaxRestarts
    /\ restarts' = restarts + 1
    /\ user' = [p \in Places |-> IF p \in gone THEN "none" ELSE user[p]]
    /\ waiting' = [p \in Places |->
                    IF fresh(p) THEN 0
                    ELSE IF loses(p) THEN queued(p)
                    ELSE queued(p) + onAir(p) + again(p)]
    /\ lost' = [p \in Places |-> IF fresh(p) THEN 0 ELSE lostNow[p]]
    /\ known' = [p \in Places |->
                    IF fresh(p) THEN 0
                    ELSE IF loses(p) /\ hears(p) THEN lostNow[p] ELSE known[p]]
    /\ taken' = [p \in Places |-> IF fresh(p) THEN 0 ELSE taken[p]]
    /\ acked' = [p \in Places |-> IF fresh(p) THEN 0 ELSE acked[p]]
    /\ air' = Zero
    /\ stale' = Zero
    /\ owed' = [p \in Places |-> owedNow(p)]
    /\ owedAir' = Zero
    /\ failed' = FALSE
    /\ UNCHANGED <<joins, link>>

StartsOver(letGo) == Restarts(letGo, {})

\* A network layer finds that the link no longer works.  Alone on it, it has
\* DISC sent at once.
GivesUp(p) ==
    /\ link = "up"
    /\ p \in Layers
    /\ user[p] # "none"
    /\ \/ /\ Users = {p}
          /\ Goes(p, TRUE)
          /\ link' = "closing"
          /\ UNCHANGED failed
       \/ /\ Users # {p}
          /\ RenewsShared
          /\ \E letGo \in BOOLEAN : Restarts(letGo, {p})
       \/ /\ Users # {p}
          /\ ~RenewsShared
          /\ Goes(p, TRUE)
          /\ failed' = TRUE
          /\ UNCHANGED link

\* Nobody stays, and the peer has acknowledged everything.
Disconnects ==
    /\ link = "up"
    /\ Used
    /\ \A p \in Places :
        /\ user[p] # "on"
        /\ waiting[p] = 0 /\ air[p] = 0 /\ stale[p] = 0
        /\ owed[p] = 0 /\ owedAir[p] = 0
    /\ link' = "closing"
    /\ failed' = FALSE
    /\ UNCHANGED <<user, joins, writes, restarts>>

Over ==
    /\ link' = "down"
    /\ user' = [p \in Places |-> "none"]
    /\ waiting' = Zero
    /\ air' = Zero
    /\ stale' = Zero
    /\ owed' = Zero
    /\ owedAir' = Zero
    /\ failed' = FALSE
    /\ UNCHANGED <<joins, taken, acked, lost, known, restarts>>

Disconnected == link = "closing" /\ Over

\* The peer disconnects, or does not answer, or the port fails.
LinkFails == link = "up" /\ Over

Next ==
    \/ \E p \in Places :
        \/ Join(p) \/ Takes(p) \/ Write(p) \/ Ask(p) \/ ClosesAlone(p) \/ Abort(p)
        \/ GivesUp(p) \/ GivenUp(p) \/ Send(p) \/ Acknowledge(p)
    \/ \E letGo \in BOOLEAN : StartsOver(letGo)
    \/ Disconnects \/ Disconnected \/ LinkFails

Fairness ==
    /\ \A p \in Places :
        /\ WF_vars(ClosesAlone(p))
        /\ WF_vars(Send(p))
        /\ WF_vars(Acknowledge(p))
    /\ WF_vars(Disconnects)
    /\ WF_vars(Disconnected)

Spec == Init /\ [][Next]_vars /\ Fairness

----
Counts ==
    \A p \in Users : taken[p] = waiting[p] + air[p] + acked[p] + lost[p]

Told == \A p \in Users : known[p] = lost[p]

Empty == \A p \in Places : user[p] = "none" => waiting[p] = 0

Fresh ==
    [][\A p \in Places : joins'[p] > joins[p] => taken'[p] = 0 /\ acked'[p] = 0]_vars

Apart ==
    [][user[Text] = "none" /\ user'[Text] = "on" => \A p \in Layers : user[p] = "none"]_vars

Leaves == \A p \in Places : user[p] = "leaving" ~> user[p] # "leaving"

Renewed == ~failed

NothingAgain ==
    [][restarts' > restarts => \A p \in Rose : waiting'[p] = 0 /\ owed'[p] = 0]_vars

Ends == (link = "up" /\ Used /\ Users = {}) ~> (link # "up" \/ Users # {})

====
