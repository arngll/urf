\* SPDX-License-Identifier: ISC
---- MODULE end_cause ----
\* What a client is told when its circuit ends, for each thing that can end
\* it beneath the client.
\*
\* Matches packetd/src/api/rings.rs (Ended::cause), packetd/src/api/circuit.rs
\* (Task::ended), and what each layer reports as a circuit ends:
\* packetd/src/link_thread.rs for an AX.25 link, packetd/src/router.rs for a
\* NET/ROM circuit and packetd/src/loopback.rs for a call between two
\* programs of the station.  The contract is packet-api.md: "Ending a
\* Circuit", "Object Lifetimes", the table of Local reasons, the notes on
\* AX.25, and "Guarantees".  circuit_lifecycle.tla has the order of the
\* events of one circuit; this module has only the cause.
\*
\* Protocol says what the users have in common.  With "ax25" they share one
\* link: a text circuit, circuits under PIDs of their own, and a network
\* layer (Stays), which keeps the link up and never asks for its end.  With
\* "netrom" each user has a circuit of its own over a link that all share.
\* With "loopback" each user's far end is another program of the station,
\* which has everything the provider takes.  ROSE is not here.  Its cause is
\* the one in the CLEAR REQUEST or the CLEAR INDICATION, which says nothing
\* of what was acknowledged.
\*
\* A user's writes are counted, not told apart, since every layer keeps them
\* in order.  They pass from the client into the session's queue (written),
\* into the link or the circuit (taken), onto the air (sent), and are done
\* once the far end has acknowledged them (acked).  A link that starts over
\* gives up what a text circuit had on the air, and tells it of a reset
\* (lost).  What a circuit under a PID or a network layer had on the air is
\* sent again, unless the link was let go with DISC first, and then it is
\* lost and told of as a text circuit's is.  link_users.tla has how the
\* users of a link join it and leave it.
\*
\* What ends a circuit is one of:
\*
\*   far        the far end sent DISC, or a DISCONNECT REQUEST, or, on the
\*              loopback, the other program ended the call
\*   nolink     the far end sent DM to a link that is up
\*   reset      the far end reset a NET/ROM circuit
\*   reject     the link was given up after an FRMR
\*   done       our own disconnect finished
\*   silent     the far end was asked N2 times and did not answer
\*   down       the port or the link beneath failed, with no other route
\*   idle       the provider ended it, idle for as long as its option allows
\*   stopping   the provider is stopping
\*
\* The client learns of the end later than the end happens (Tell), and may
\* write in between, and again before it has read Closed if it has asked for
\* the circuit's status, which gives the cause too.
\*
\* Properties:
\*
\*   Truthful  a cause that says everything was acknowledged is given only
\*             when it was.  SHUTDOWN says that of all but what a reset has
\*             told the client it lost.
\*   Blames    a cause that names something the far end did is given only
\*             when the far end did it, one that says it did not answer only
\*             when it was asked and could have been heard, and a Local
\*             reason only for what the provider or the port did.
\*   Precise   a client that asked to disconnect is told SHUTDOWN if the
\*             far end had acknowledged everything and then ended the
\*             circuit, or answered; and a client that did not ask is told
\*             DM_ALL_ACKNOWLEDGED and not RESET if nothing was owed.
\*   Kept      a cause told is not changed.
\*
\* Where packet-api.md is silent the model follows the code: a circuit
\* whose disconnect has begun when the provider is told to stop ends as
\* STOPPING; one that the far end ends while the provider is stopping, or
\* while an idle circuit is being disconnected, is told what the far end
\* did.
\*
\* Each constant named for a rule is TRUE where the rule is kept, and a
\* configuration with it FALSE shows a fault that was in the code:
\*
\*   CountsUntaken  what is still in the session's queue is owed (.499)
\*   PerUser        a user is answered for its own writes, and not for what
\*                  another on the link is owed (.499)
\*   AsksOwed       every ending of a circuit whose client asked for it asks
\*                  what is owed, a DISC as well as a DM (.464, .493)
\*   EndsWithLink   a circuit with no other route ends as its link does
\*                  (.463)
\*   KnowsOurs      a disconnect that the provider began for a port that
\*                  failed is not reported as the far end's (.515)
\*   KeepsCause     the cause is worked out once
\*
\* The numbers are those of issues under urf-knn.68.

EXTENDS Integers

CONSTANTS
    Protocol,       \* "ax25", "netrom" or "loopback"
    Users,
    Text,           \* users that lose what is on the air when a link starts over
    Stays,          \* users that never ask to disconnect
    MaxWrite,       \* writes of each user
    Routes,         \* links a NET/ROM circuit has a way over, one after another
    CountsUntaken,
    PerUser,
    AsksOwed,
    EndsWithLink,
    KnowsOurs,
    KeepsCause

ASSUME /\ Protocol \in {"ax25", "netrom", "loopback"}
       /\ Text \subseteq Users
       /\ Stays \subseteq Users
       /\ {MaxWrite, Routes} \subseteq Nat \ {0}
       /\ {CountsUntaken, PerUser, AsksOwed, EndsWithLink, KnowsOurs, KeepsCause}
              \subseteq BOOLEAN

Events == {"far", "nolink", "reset", "reject", "done", "silent", "down", "idle", "stopping"}

Causes == {"DISCONNECTED", "DM_ALL_ACKNOWLEDGED", "RESET", "FRAME_REJECT", "TIMED_OUT",
           "SHUTDOWN", "SHUTDOWN_UNACKNOWLEDGED", "PORT_DOWN", "IDLE", "STOPPING"}

VARIABLES
    written, taken, sent, acked, lost,
    asked,      \* the client asked to disconnect
    why,        \* the event that ended the circuit, or "none"
    owing,      \* at the end, whether the user's link owed any of its users
    told,       \* the cause the client was given, or "none"
    did,        \* what the far end, the port or the provider did to this user
    routes,     \* links left
    begun,      \* why the provider is disconnecting: "none", "down", "idle"
    stopping

counts == <<written, taken, sent, acked, lost>>
ends == <<why, owing, did>>
provider == <<routes, begun, stopping>>
vars == <<counts, asked, ends, told, provider>>

TypeOK ==
    /\ \A f \in {written, taken, sent, acked, lost} : f \in [Users -> 0 .. MaxWrite]
    /\ asked \in [Users -> BOOLEAN]
    /\ why \in [Users -> Events \cup {"none"}]
    /\ owing \in [Users -> BOOLEAN]
    /\ told \in [Users -> Causes \cup {"none"}]
    /\ did \in [Users -> SUBSET Events]
    /\ routes \in 0 .. Routes
    /\ begun \in {"none", "down", "idle"}
    /\ stopping \in BOOLEAN

Init ==
    /\ written = [u \in Users |-> 0]
    /\ taken = [u \in Users |-> 0]
    /\ sent = [u \in Users |-> 0]
    /\ acked = [u \in Users |-> 0]
    /\ lost = [u \in Users |-> 0]
    /\ asked = [u \in Users |-> FALSE]
    /\ why = [u \in Users |-> "none"]
    /\ owing = [u \in Users |-> FALSE]
    /\ told = [u \in Users |-> "none"]
    /\ did = [u \in Users |-> {}]
    /\ routes = Routes
    /\ begun = "none"
    /\ stopping = FALSE

Up(u) == why[u] = "none"
Live == {u \in Users : Up(u)}

\* Of what the link has taken: the writes on the air, or waiting for the
\* window, that a user is still owed an acknowledgment for.
Unacknowledged(u) == taken[u] - acked[u] - lost[u]

\* Everything the link or the circuit has taken from the client, and
\* everything the client had written before it asked, is done.
Drained(u) == written[u] = taken[u] /\ Unacknowledged(u) = 0

----
\* The client.

\* A client may write until it has asked to disconnect.  It goes on after
\* the end, since it has not read Closed yet.
Write(u) ==
    /\ written[u] < MaxWrite
    /\ ~asked[u]
    /\ written' = [written EXCEPT ![u] = @ + 1]
    /\ UNCHANGED <<taken, sent, acked, lost, asked, ends, told, provider>>

Ask(u) ==
    /\ Up(u)
    /\ u \notin Stays
    /\ ~asked[u]
    /\ asked' = [asked EXCEPT ![u] = TRUE]
    /\ UNCHANGED <<counts, ends, told, provider>>

----
\* The writes.

\* The link takes a write when it has sent the one before.
Take(u) ==
    /\ Up(u)
    /\ taken[u] < written[u]
    /\ taken[u] = sent[u]
    /\ taken' = [taken EXCEPT ![u] = @ + 1]
    /\ IF Protocol = "loopback"
       THEN /\ sent' = [sent EXCEPT ![u] = @ + 1]
            /\ acked' = [acked EXCEPT ![u] = @ + 1]
       ELSE UNCHANGED <<sent, acked>>
    /\ UNCHANGED <<written, lost, asked, ends, told, provider>>

Send(u) ==
    /\ Up(u)
    /\ sent[u] < taken[u]
    /\ sent' = [sent EXCEPT ![u] = @ + 1]
    /\ UNCHANGED <<written, taken, acked, lost, asked, ends, told, provider>>

Acknowledge(u) ==
    /\ Up(u)
    /\ acked[u] + lost[u] < sent[u]
    /\ acked' = [acked EXCEPT ![u] = @ + 1]
    /\ UNCHANGED <<written, taken, sent, lost, asked, ends, told, provider>>

\* The far end, or an FRMR, starts the link over.  letGo: DISC was sent and
\* the link asked for again.
StartsOver(letGo) ==
    LET loses(u) == u \in Text \/ letGo IN
    /\ Protocol = "ax25"
    /\ lost' = [u \in Users |->
                    IF Up(u) /\ loses(u) THEN sent[u] - acked[u] ELSE lost[u]]
    /\ sent' = [u \in Users |->
                    IF Up(u) /\ ~loses(u) THEN acked[u] + lost[u] ELSE sent[u]]
    /\ UNCHANGED <<written, taken, acked, asked, ends, told, provider>>

----
\* The ends.

\* Each user in `us` ends with the event `e`; `d` is what was done to it.
End(us, e, d) ==
    /\ us # {}
    /\ us \subseteq Live
    /\ why' = [u \in Users |-> IF u \in us THEN e ELSE why[u]]
    /\ did' = [u \in Users |-> IF u \in us THEN did[u] \cup {d} ELSE did[u]]
    /\ owing' = [u \in Users |->
                    IF u \in us THEN \E v \in Live : Unacknowledged(v) > 0 ELSE owing[u]]
    /\ UNCHANGED <<counts, asked, told, provider>>

\* The users that something the far end does ends: all that share the link,
\* or the one whose circuit or program it is.
Shared == IF Protocol = "ax25" THEN {Live} ELSE {{u} : u \in Live}

FarEnds == \E us \in Shared : End(us, "far", "far")

FarHasNoLink == Protocol = "ax25" /\ End(Live, "nolink", "nolink")

FarResets == Protocol = "netrom" /\ \E u \in Live : End({u}, "reset", "reset")

GivenUpAfterReject == Protocol = "ax25" /\ End(Live, "reject", "reject")

\* What an end of ours is reported as.  `e` is how the disconnect went.
Ours(e) ==
    IF stopping THEN "stopping"
    ELSE IF begun = "down" THEN IF KnowsOurs THEN "down" ELSE "far"
    ELSE IF begun = "idle" THEN "idle"
    ELSE e

\* A disconnect has begun for each of `us`: the client's own once all it
\* wrote is acknowledged, or the provider's.  The provider waits for what
\* was written only if the port has not failed.
Disconnecting(us) ==
    \/ begun = "down"
    \/ /\ stopping \/ begun = "idle" \/ \A u \in us : asked[u]
       /\ \A u \in us : Drained(u)

Finishes ==
    /\ Protocol # "loopback"
    /\ \E us \in Shared :
        /\ Disconnecting(us)
        /\ End(us, Ours("done"), "done")

\* A user of a link that others stay on is closed without a DISC.  On the
\* loopback the provider ends the call as soon as it has passed on all that
\* the client wrote.
FinishesAlone(u) ==
    /\ Protocol # "netrom"
    /\ Up(u)
    /\ asked[u]
    /\ Drained(u)
    /\ Protocol = "loopback" \/ Live # {u}
    /\ End({u}, IF stopping THEN "stopping" ELSE "done", "done")

\* N2 tries go unanswered: polls for what was sent, or the disconnect.
GivenUp ==
    /\ Protocol # "loopback"
    /\ \E us \in Shared :
        /\ \/ Disconnecting(us)
           \/ \E u \in us : acked[u] + lost[u] < sent[u]
        /\ End(us, Ours("silent"), "silent")

\* A client that has asked, and of whose writes the far end acknowledges
\* nothing, is given up although others stay on the link.
GivenUpAlone(u) ==
    /\ Protocol = "ax25"
    /\ Up(u)
    /\ asked[u]
    /\ Unacknowledged(u) > 0
    /\ Live # {u}
    /\ End({u}, IF stopping THEN "stopping" ELSE "silent", "silent")

\* The port fails under a link, or a neighbor's link ends.
LinkGoes ==
    /\ Protocol # "loopback"
    /\ routes > 0
    /\ routes' = routes - 1
    /\ IF Protocol = "netrom" /\ (routes > 1 \/ ~EndsWithLink)
       THEN UNCHANGED ends
       ELSE /\ Live # {}
            /\ why' = [u \in Users |-> IF Up(u) THEN "down" ELSE why[u]]
            /\ did' = [u \in Users |-> IF Up(u) THEN did[u] \cup {"down"} ELSE did[u]]
            /\ UNCHANGED owing
    /\ UNCHANGED <<counts, asked, told, begun, stopping>>

\* The fault of .463: the circuit whose link has gone runs out its tries.
GivenUpWithNoLink ==
    /\ ~EndsWithLink
    /\ routes = 0
    /\ \E u \in Live :
        /\ why' = [why EXCEPT ![u] = "silent"]
        /\ did' = [did EXCEPT ![u] = @ \cup {"down"}]
    /\ UNCHANGED <<counts, asked, owing, told, provider>>

\* A modem that comes back has forgotten its links: the provider
\* disconnects those that were on it.
PortReturns ==
    /\ Protocol = "ax25"
    /\ begun = "none"
    /\ begun' = "down"
    /\ UNCHANGED <<counts, asked, ends, told, routes, stopping>>

GoesIdle ==
    /\ begun = "none"
    /\ \A u \in Live : ~asked[u] /\ Drained(u)
    /\ Protocol # "loopback"
    /\ begun' = "idle"
    /\ UNCHANGED <<counts, asked, ends, told, routes, stopping>>

LoopbackIdle ==
    /\ Protocol = "loopback"
    /\ \E u \in Live : End({u}, "idle", "idle")

Stop ==
    /\ ~stopping
    /\ stopping' = TRUE
    /\ UNCHANGED <<counts, asked, ends, told, routes, begun>>

StopsAtOnce == stopping /\ \E us \in Shared : End(us, "stopping", "stopping")

----
\* The rule.

\* What the client has written and has not been told is acknowledged.  The
\* client's own count is compared with the acknowledgments, so a write is
\* owed wherever it is waiting.
Owed(u) ==
    LET counted == IF CountsUntaken THEN written[u] > acked[u] ELSE Unacknowledged(u) > 0
    IN IF PerUser THEN counted ELSE counted \/ owing[u]

Cause(e, wanted, owed) ==
    CASE e = "down" -> "PORT_DOWN"
      [] e = "idle" -> "IDLE"
      [] e = "stopping" -> "STOPPING"
      [] e = "done" -> "SHUTDOWN"
      [] e = "far" /\ wanted /\ (~owed \/ ~AsksOwed) -> "SHUTDOWN"
      [] e = "far" /\ ~(wanted /\ (~owed \/ ~AsksOwed)) -> "DISCONNECTED"
      [] e = "nolink" /\ owed -> "RESET"
      [] e = "nolink" /\ ~owed /\ wanted -> "SHUTDOWN"
      [] e = "nolink" /\ ~owed /\ ~wanted -> "DM_ALL_ACKNOWLEDGED"
      [] e = "reset" -> "RESET"
      [] e = "reject" -> "FRAME_REJECT"
      [] e = "silent" /\ wanted -> "SHUTDOWN_UNACKNOWLEDGED"
      [] e = "silent" /\ ~wanted -> "TIMED_OUT"

\* The client is given the cause, as Closed or in the circuit's status.
Tell(u) ==
    /\ why[u] # "none"
    /\ told[u] = "none" \/ ~KeepsCause
    /\ told' = [told EXCEPT ![u] = Cause(why[u], asked[u], Owed(u))]
    /\ UNCHANGED <<counts, asked, ends, provider>>

Next ==
    \/ \E u \in Users :
        \/ Write(u) \/ Ask(u) \/ Take(u) \/ Send(u) \/ Acknowledge(u)
        \/ FinishesAlone(u) \/ GivenUpAlone(u) \/ Tell(u)
    \/ \E letGo \in BOOLEAN : StartsOver(letGo)
    \/ FarEnds \/ FarHasNoLink \/ FarResets \/ GivenUpAfterReject
    \/ Finishes \/ GivenUp \/ LinkGoes \/ GivenUpWithNoLink
    \/ PortReturns \/ GoesIdle \/ LoopbackIdle \/ Stop \/ StopsAtOnce

Spec == Init /\ [][Next]_vars

----
\* The properties.  They are stated of what happened (did, the counts), and
\* not of the event the layer beneath reported.

\* The counts at the moment the client was told: Tell changes none of them,
\* and only a write that comes later can.  A cause is therefore judged in
\* the step that gives it.
AllAcknowledged(u) == written[u] = acked[u]
AllAccountedFor(u) == written[u] = acked[u] + lost[u]

IsTruthful(u, cause) ==
    /\ cause = "DM_ALL_ACKNOWLEDGED" => AllAcknowledged(u)
    /\ cause = "SHUTDOWN" => AllAccountedFor(u)

Means(u, cause) ==
    CASE cause = "none" -> TRUE
      [] cause = "DISCONNECTED" -> "far" \in did[u]
      [] cause = "DM_ALL_ACKNOWLEDGED" -> "nolink" \in did[u]
      [] cause = "RESET" -> did[u] \cap {"nolink", "reset"} # {}
      [] cause = "FRAME_REJECT" -> "reject" \in did[u]
      [] cause = "TIMED_OUT" -> "silent" \in did[u] /\ ~asked[u]
      [] cause = "SHUTDOWN" -> asked[u] /\ did[u] \cap {"done", "far", "nolink"} # {}
      [] cause = "SHUTDOWN_UNACKNOWLEDGED" -> asked[u] /\ "silent" \in did[u]
      [] cause = "PORT_DOWN" -> "down" \in did[u] \/ begun = "down"
      [] cause = "IDLE" -> "idle" \in did[u] \/ begun = "idle"
      [] cause = "STOPPING" -> stopping

IsPrecise(u, cause) ==
    /\ asked[u] /\ AllAcknowledged(u) /\ why[u] \in {"far", "nolink", "done"}
        => cause = "SHUTDOWN"
    /\ ~asked[u] /\ AllAcknowledged(u) /\ why[u] = "nolink"
        => cause = "DM_ALL_ACKNOWLEDGED"

Truthful ==
    [][\A u \in Users : told'[u] # told[u] => IsTruthful(u, told'[u])]_vars

Blames ==
    [][\A u \in Users : told'[u] # told[u] => Means(u, told'[u])]_vars

Precise ==
    [][\A u \in Users : told'[u] # told[u] => IsPrecise(u, told'[u])]_vars

Kept == [][\A u \in Users : told[u] # "none" => told'[u] = told[u]]_vars

====
