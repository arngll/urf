---- MODULE rose_restart ----
\* The restart of the link between two ROSE neighbors, and the role each
\* end has when it is over.  Matches rose/neighbor.rs in packetd's
\* protocol crate and the part of rose.rs that drives it; the design is
\* rose-x25-interfaces.md, "Calls", and the Linux end is entry R18 of
\* linux-ax25-errata.md.
\*
\* X.25 gives the two ends of a link different roles, the DTE and the
\* DCE, and fixes them in advance.  The role says which end of the range
\* a new call's channel is taken from, and whose call stands when two
\* CALL REQUESTs cross on one channel: the DTE's.  Two ROSE neighbors are
\* equals, so the restart gives them their roles.  The end that asks is
\* the DTE and the end that answers is the DCE.  When both ask at once
\* neither rule says which is which, and something else must: here the
\* end with the lower address is the DTE, unless the option
\* dce_when_restarts_cross says the neighbor is always the DCE then.
\*
\* An end cannot tell that the requests crossed when the neighbor's
\* request arrives.  Its own request may never have been taken: a Linux
\* end drops every packet from a station it has no entry for
\* (rose_route_frame), and makes the entry when a route is added.  The
\* neighbor then asked and was answered, and is the DTE.  What shows
\* that the neighbor had this end's request is its RESTART
\* CONFIRMATION.  So the neighbor's request makes this end the DCE, and
\* a confirmation that arrives after it, while this end's own request
\* was still unanswered, shows the crossing and settles the role.
\*
\* The link delivers what it is given in order and loses nothing while
\* it lasts.  It may start over, which loses everything on its way in
\* both directions.  A packetd end sees that and begins again: its calls
\* on the link are lost and it asks for a restart, as X.25 4.6 has the
\* packet layer told of a recovery that may have lost data.  A Linux end
\* sees it when the link failed and not when it was only reset, so it
\* may do either.
\*
\* T0 may run out at any time while it runs, which allows more than the
\* clock does: a request and its answer may both be later than T0, so
\* that the request is on its way twice.
\*
\* A Linux end follows net/rose/rose_link.c.  It is the DCE whenever the
\* last RESTART REQUEST it had to do with was the neighbor's and the DTE
\* whenever it was its own, and a confirmation changes nothing.  After
\* two requests cross it is the DCE, whatever its address.  When two
\* CALL REQUESTs cross it always gives up its own call (entry R9), which
\* this model takes no account of: CollisionsAgree is checked between
\* two packetd ends only.
\*
\* Each end has one channel here, so two calls placed at once always
\* cross.  A call placed before the link is restarted waits and goes out
\* behind the restart.  A RESTART REQUEST on a link already restarted
\* clears the calls of the end that receives it.
\*
\* Fault is a rule a packetd end breaks, each with a configuration that
\* shows what the rule is for.  CrossedAtTheRequest takes the neighbor's
\* request for a crossing whenever its own is out.  NeverCrossed has no
\* rule for a crossing, so the neighbor's request always decides.
\* T0Forgets leaves T0 running after the neighbor's request and takes
\* its running out for the end of the wait.  StartsOverUnseen keeps what
\* it knew when the link starts over.
\*
\* Left out are a RESTART REQUEST with any cause but DTE originated,
\* which neither kind of end sends; what becomes of a call that is given
\* up or cleared, which is in rose_call.tla and rose_transit.tla; and
\* the choice among channels.  Also left out is a Linux end whose entry
\* for the neighbor is made anew under a link that stays up, as when a
\* route is deleted and added back.  If that happens between the two
\* requests of a crossing, the new entry takes the confirmation of a
\* request it never sent, and both ends are the DTE until the next
\* restart.  Nothing this end can see tells it so.  The last thing left
\* out is a packet that outlives the link it was sent on: one that the
\* link gives twice when it starts over, or one that was still waiting to
\* be sent.  A RESTART REQUEST or CONFIRMATION of the old link is then
\* read as one of the new, and the roles can come out the same
\* (urf-knn.68.655).
\*
\* To check: tlc -deadlock -config rose_restart.cfg rose_restart

EXTENDS Naturals, Sequences

CONSTANTS
    LowIs,          \* what runs at the lower address: "packetd" or "linux"
    HighIs,         \* and at the higher
    LowOption,      \* whether the lower end has dce_when_restarts_cross set
    HighOption,     \* and the higher
    Fault,          \* a rule packetd's end breaks, or "None"
    MaxAsks,        \* bound on the RESTART REQUESTs an end sends
    MaxLosses       \* bound on the times the link starts over

Ends == {"low", "high"}
Faults == {"None", "CrossedAtTheRequest", "NeverCrossed", "T0Forgets", "StartsOverUnseen"}

ASSUME {LowIs, HighIs} \subseteq {"packetd", "linux"}
ASSUME {LowOption, HighOption} \subseteq BOOLEAN
ASSUME Fault \in Faults /\ MaxAsks >= 1 /\ MaxLosses >= 0

Other(e) == IF e = "low" THEN "high" ELSE "low"
Is(e) == IF e = "low" THEN LowIs ELSE HighIs
HasOption(e) == IF e = "low" THEN LowOption ELSE HighOption

\* The role a packetd end takes when the requests crossed
\* (role_when_restarts_cross).
WhenCrossed(e) == IF HasOption(e) \/ e = "low" THEN "DTE" ELSE "DCE"

Packets == {"RestartRequest", "RestartConfirmation", "CallRequest"}

VARIABLES
    restarted,  \* whether each end takes the link as restarted
    role,       \* each end's role
    asked,      \* whether an end's own RESTART REQUEST is unanswered
    t0,         \* whether an end's T0 runs
    waiting,    \* whether an end's call waits for the restart
    call,       \* whose call an end has on the channel
    decided,    \* what an end did when two CALL REQUESTs crossed: a ghost
    wire,       \* the packets on their way to each end, oldest first
    asks,
    losses

vars == <<restarted, role, asked, t0, waiting, call, decided, wire, asks, losses>>

TypeOK ==
    /\ restarted \in [Ends -> BOOLEAN]
    /\ role \in [Ends -> {"DTE", "DCE"}]
    /\ asked \in [Ends -> BOOLEAN]
    /\ t0 \in [Ends -> BOOLEAN]
    /\ waiting \in [Ends -> BOOLEAN]
    /\ call \in [Ends -> {"none", "mine", "theirs"}]
    /\ decided \in [Ends -> {"none", "kept", "gave"}]
    /\ wire \in [Ends -> Seq(Packets)]
    /\ asks \in [Ends -> 0..MaxAsks]
    /\ losses \in 0..MaxLosses

Init ==
    /\ restarted = [e \in Ends |-> FALSE]
    /\ role = [e \in Ends |-> "DTE"]
    /\ asked = [e \in Ends |-> FALSE]
    /\ t0 = [e \in Ends |-> FALSE]
    /\ waiting = [e \in Ends |-> FALSE]
    /\ call = [e \in Ends |-> "none"]
    /\ decided = [e \in Ends |-> "none"]
    /\ wire = [e \in Ends |-> <<>>]
    /\ asks = [e \in Ends |-> 0]
    /\ losses = 0

\* End e sends `packets`, in that order.
Sends(e, packets) == wire' = [wire EXCEPT ![Other(e)] = @ \o packets,
                                         ![e] = Tail(@)]
SendsUnasked(e, packets) == wire' = [wire EXCEPT ![Other(e)] = @ \o packets]

\* What waited for the restart goes out behind it.
Flushed(e) == IF waiting[e] THEN <<"CallRequest">> ELSE <<>>

\* --- asking ------------------------------------------------------------

\* End e sends a RESTART REQUEST, which makes it the DTE (ask, and
\* rose_transmit_restart_request with what follows each call of it).
Request(e) ==
    /\ asks[e] < MaxAsks
    /\ asks' = [asks EXCEPT ![e] = @ + 1]
    /\ role' = [role EXCEPT ![e] = "DTE"]
    /\ asked' = [asked EXCEPT ![e] = TRUE]
    /\ t0' = [t0 EXCEPT ![e] = TRUE]
    /\ SendsUnasked(e, <<"RestartRequest">>)

\* The link is to be used and is not restarted: ask, unless a request is
\* out (ask_unless_asked).
Ask(e) ==
    /\ ~restarted[e] /\ ~asked[e]
    /\ Request(e)
    /\ UNCHANGED <<restarted, waiting, call, decided, losses>>

\* T0 runs out.  The request goes again, unless the link is restarted.
\* T0 runs on a restarted link only under T0Forgets, where its running
\* out is taken for the end of the wait for an answer.
T0Expires(e) ==
    /\ t0[e]
    /\ IF restarted[e]
       THEN /\ t0' = [t0 EXCEPT ![e] = FALSE]
            /\ asked' = [asked EXCEPT ![e] = FALSE]
            /\ UNCHANGED <<role, wire, asks>>
       ELSE Request(e)
    /\ UNCHANGED <<restarted, waiting, call, decided, losses>>

\* --- the neighbor's request --------------------------------------------

\* The role a packetd end takes from the neighbor's request.  As built
\* it is the DCE.  Under CrossedAtTheRequest a request that arrives
\* while its own is out is taken for a crossing at once.
RoleAtRequest(e) ==
    IF Fault = "CrossedAtTheRequest" /\ asked[e] THEN WhenCrossed(e) ELSE "DCE"

\* Whether a packetd end still waits for an answer to its own request
\* after the neighbor's.  As built it does.  The two faults that settle
\* the role at the request, or never, stop waiting.
StillAsked(e) ==
    IF Fault \in {"CrossedAtTheRequest", "NeverCrossed"} THEN FALSE ELSE asked[e]

\* T0 stops at the neighbor's request: nothing is sent again on a link
\* that is restarted.  Under T0Forgets it is left running.
T0AfterRequest(e) == IF Fault = "T0Forgets" THEN t0[e] ELSE FALSE

\* A request on a link already restarted clears the calls on it.
CallsAfterRequest(e) ==
    /\ call' = [call EXCEPT ![e] = IF restarted[e] THEN "none" ELSE @]
    /\ decided' = [decided EXCEPT ![e] = IF restarted[e] THEN "none" ELSE @]

OnRequest(e) ==
    /\ Head(wire[e]) = "RestartRequest"
    /\ restarted' = [restarted EXCEPT ![e] = TRUE]
    /\ IF Is(e) = "packetd"
       THEN /\ role' = [role EXCEPT ![e] = RoleAtRequest(e)]
            /\ asked' = [asked EXCEPT ![e] = StillAsked(e)]
            /\ t0' = [t0 EXCEPT ![e] = T0AfterRequest(e)]
       ELSE /\ role' = [role EXCEPT ![e] = "DCE"]
            /\ asked' = [asked EXCEPT ![e] = FALSE]
            /\ t0' = [t0 EXCEPT ![e] = FALSE]
    /\ CallsAfterRequest(e)
    /\ waiting' = [waiting EXCEPT ![e] = FALSE]
    /\ Sends(e, <<"RestartConfirmation">> \o Flushed(e))
    /\ UNCHANGED <<asks, losses>>

\* --- the neighbor's confirmation ---------------------------------------

\* A confirmation that finds a packetd end restarted and still waiting
\* shows that the requests crossed.  A Linux end takes nothing from it.
RoleAtConfirmation(e) ==
    IF Is(e) = "packetd" /\ restarted[e] /\ asked[e] THEN WhenCrossed(e) ELSE role[e]

OnConfirmation(e) ==
    /\ Head(wire[e]) = "RestartConfirmation"
    /\ restarted' = [restarted EXCEPT ![e] = TRUE]
    /\ role' = [role EXCEPT ![e] = RoleAtConfirmation(e)]
    /\ asked' = [asked EXCEPT ![e] = FALSE]
    /\ t0' = [t0 EXCEPT ![e] = FALSE]
    /\ waiting' = [waiting EXCEPT ![e] = FALSE]
    /\ Sends(e, Flushed(e))
    /\ UNCHANGED <<call, decided, asks, losses>>

\* --- calls -------------------------------------------------------------

\* End e places a call: at once on a restarted link, else when it is.
Place(e) ==
    /\ call[e] = "none"
    /\ call' = [call EXCEPT ![e] = "mine"]
    /\ IF restarted[e]
       THEN SendsUnasked(e, <<"CallRequest">>) /\ UNCHANGED waiting
       ELSE waiting' = [waiting EXCEPT ![e] = TRUE] /\ UNCHANGED wire
    /\ UNCHANGED <<restarted, role, asked, t0, decided, asks, losses>>

\* Whether end e keeps its own call when the neighbor's crosses it: the
\* DTE does.  A Linux end never does.
Keeps(e) == Is(e) = "packetd" /\ role[e] = "DTE"

\* The neighbor's CALL REQUEST.  Before the restart it is dropped.  On a
\* free channel it is taken.  Where this end's own call is, the two have
\* crossed (on_call_collision).
OnCallRequest(e) ==
    /\ Head(wire[e]) = "CallRequest"
    /\ wire' = [wire EXCEPT ![e] = Tail(@)]
    /\ CASE ~restarted[e] -> UNCHANGED <<call, decided>>
         [] restarted[e] /\ call[e] = "none" ->
                call' = [call EXCEPT ![e] = "theirs"] /\ UNCHANGED decided
         [] restarted[e] /\ call[e] = "mine" /\ Keeps(e) ->
                decided' = [decided EXCEPT ![e] = "kept"] /\ UNCHANGED call
         [] restarted[e] /\ call[e] = "mine" /\ ~Keeps(e) ->
                /\ decided' = [decided EXCEPT ![e] = "gave"]
                /\ call' = [call EXCEPT ![e] = "theirs"]
         [] restarted[e] /\ call[e] = "theirs" -> UNCHANGED <<call, decided>>
    /\ UNCHANGED <<restarted, role, asked, t0, waiting, asks, losses>>

\* --- the link ----------------------------------------------------------

\* The link starts over.  Everything on its way is lost, and the ends in
\* `saw` begin again.  A Linux end keeps its role, which its next request
\* or the neighbor's sets again.
SeesItGo(e) == Is(e) = "packetd" /\ Fault # "StartsOverUnseen"

LinkStartsOver(saw) ==
    /\ \A e \in Ends : SeesItGo(e) => e \in saw
    /\ losses < MaxLosses
    /\ losses' = losses + 1
    /\ wire' = [e \in Ends |-> <<>>]
    /\ restarted' = [e \in Ends |-> IF e \in saw THEN FALSE ELSE restarted[e]]
    /\ role' = [e \in Ends |-> IF e \in saw /\ Is(e) = "packetd" THEN "DTE" ELSE role[e]]
    /\ asked' = [e \in Ends |-> IF e \in saw THEN FALSE ELSE asked[e]]
    /\ t0' = [e \in Ends |-> IF e \in saw THEN FALSE ELSE t0[e]]
    /\ waiting' = [e \in Ends |-> IF e \in saw THEN FALSE ELSE waiting[e]]
    /\ call' = [e \in Ends |-> IF e \in saw THEN "none" ELSE call[e]]
    /\ decided' = [e \in Ends |-> IF e \in saw THEN "none" ELSE decided[e]]
    /\ UNCHANGED asks

\* A Linux end with no entry for the neighbor drops what arrives.  One
\* that has neither been restarted nor asked is taken to have none.
DropsUnknown(e) ==
    /\ Is(e) = "linux" /\ ~restarted[e] /\ ~asked[e]
    /\ wire[e] # <<>>
    /\ wire' = [wire EXCEPT ![e] = Tail(@)]
    /\ UNCHANGED <<restarted, role, asked, t0, waiting, call, decided, asks, losses>>

Next ==
    \/ \E e \in Ends :
        \/ Ask(e) \/ T0Expires(e) \/ Place(e) \/ DropsUnknown(e)
        \/ wire[e] # <<>> /\ (OnRequest(e) \/ OnConfirmation(e) \/ OnCallRequest(e))
    \/ \E saw \in SUBSET Ends : LinkStartsOver(saw)

Spec == Init /\ [][Next]_vars

\* --- what must hold ----------------------------------------------------

\* Both ends take the link as restarted and nothing is on its way.
AtRest == \A e \in Ends : restarted[e] /\ wire[e] = <<>>

\* Once the restart is over the two ends have different roles.
RolesDiffer == AtRest => role["low"] # role["high"]

\* When two CALL REQUESTs cross, one end keeps its call and the other
\* gives its own up: never both the same.
CollisionsAgree ==
    decided["low"] = "none" \/ decided["high"] = "none" \/ decided["low"] # decided["high"]

\* T0 runs only while a request is unanswered on a link not yet restarted.
T0OnlyWhileAsking == \A e \in Ends : t0[e] => asked[e] /\ ~restarted[e]

====
