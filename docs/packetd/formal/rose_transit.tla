---- MODULE rose_transit ----
\* Calls switched through one ROSE node: how they are set up, routed
\* among alternatives, cleared and lost.  A switched call is two calls,
\* the one this node answered from the caller's neighbor and the one it
\* placed to the next, each the other's user.  Matches rose.rs in
\* packetd and the call machine it drives; the design is
\* rose-x25-interfaces.md, "A switched call".  What passes between the
\* two calls once both are up (data, interrupts, resets, RNR, and the
\* clear that follows data still held) is in rose_transit_data.tla:
\* neither needs the other's state, and the two together would multiply.
\*
\* The neighbors are Sides, each with N channels.  A neighbor may send
\* any packet on any channel while its link is up, so nothing is assumed
\* of it.  A link may go down and come back, and a neighbor may restart
\* its interface, which clears every call on it.
\*
\* A channel is in one of the design's states.  Ready is a free channel,
\* Asking is Awaiting Call Accepted, Held is Deferred Call Acceptance,
\* Up is Data Transfer with Awaiting Reset Confirmation, and Clearing is
\* Awaiting Clear Confirmation.
\*
\* A call placed for a caller has the alternatives the routes name after
\* the neighbor asked, of which any subset may be left.  The next is one
\* whose link is up with a channel free; the ones passed over are not
\* tried again.  A neighbor marked out of order is one with no link to be
\* had, since the mark goes when its link comes up, so here it is a
\* neighbor that is down.  A route is any neighbor but the caller's own.
\*
\* Two CALL REQUESTs that cross on one channel are settled by address.
\* Below is the neighbors whose address sorts above this node's: there
\* this node's call stands and the neighbor's is discarded.  From any
\* other neighbor the call that arrives is taken, and the one placed goes
\* to another channel, that neighbor's own first among them, or its caller
\* is cleared.
\*
\* Every call has an identity, the calling address, callsigns and random
\* number together.  One that arrives with the identity of a call
\* placed from here that is not over has looped, and is refused.
\*
\* T1 and T3 may run out at any time, which allows more than the clocks
\* do.  A confirmation later than T3 is one a neighbor may send on any
\* channel.  A call T1 clears stays joined to its caller until its own
\* clear is over, and only then is the caller told.
\*
\* When a neighbor's calls are lost they are taken one at a time, and
\* nothing else happens before the last (losing).
\*
\* A link may be unable to carry the CALL REQUEST of a call placed on it.
\* The neighbor then never hears of the call, and the call goes the way of
\* one lost before it is accepted, but its caller is told another cause.
\* The model lets this happen to any call not yet accepted.
\*
\* Left out are calls to and from this node, which only make a channel
\* busy; the option confirms-collisions, which concerns one channel and
\* is in rose_call.tla; and the count of clears confirmed in a row.
\*
\* To check: tlc -deadlock -config rose_transit.cfg rose_transit

EXTENDS Naturals, FiniteSets

CONSTANTS
    Sides,          \* the neighbors
    N,              \* channels per neighbor
    Below,          \* the neighbors whose address sorts above this node's
    Ids,            \* the identities calls have
    MaxEvents,      \* bound on what the neighbors and the links start
    Retry,          \* whether a refusal by the network tries an alternative
    RetryOnLoss,    \* whether a call lost before acceptance tries one
    RefusesLoops,   \* whether a call that has looped is refused
    TellsPartner    \* whether the end of one call clears the other

ASSUME Cardinality(Sides) >= 2 /\ N >= 1 /\ MaxEvents >= 1
ASSUME Below \subseteq Sides /\ Ids \subseteq Nat \ {0}
ASSUME {Retry, RetryOnLoss, RefusesLoops, TellsPartner} \subseteq BOOLEAN

Chan == 1..N
Key == [side: Sides, ch: Chan]
\* Not a Key: channel 0 carries no call.
NoKey == [side |-> CHOOSE s \in Sides : TRUE, ch |-> 0]
States == {"Ready", "Asking", "Held", "Up", "Clearing"}
Causes == {"None", "NotObtainable", "OutOfOrder", "NetworkCongestion",
           "LocalProcedure", "RemoteProcedure", "IncompatibleDestination",
           "Other"}
Kinds == {"CallRequest", "CallAccepted", "ClearRequest", "ClearConfirmation"}
Happenings == {"Nothing", "CallRequest", "CallAccepted", "NetworkRefusal",
               "ClearRequest", "ClearConfirmation", "Unfit", "Lost", "TooLong", "T1", "T3"}

VARIABLES
    calls,      \* what is on each channel
    up,         \* whether each neighbor's link is up
    losing,     \* the channels whose loss is still to be handled
    sent,       \* the packets this step sent: a ghost
    did,        \* what this step handled, and on which channel: a ghost
    events

vars == <<calls, up, losing, sent, did, events>>

\* `other` is the call this one is joined to, `alts` the alternatives
\* left, and `id` the identity of a call placed from here, 0 for any other.
OnChannel == [st: States, other: Key \cup {NoKey}, alts: SUBSET Sides, id: Ids \cup {0}]
Free == [st |-> "Ready", other |-> NoKey, alts |-> {}, id |-> 0]

TypeOK ==
    /\ calls \in [Key -> OnChannel]
    /\ up \in [Sides -> BOOLEAN]
    /\ losing \subseteq Key
    /\ sent \subseteq [on: Key, kind: Kinds, cause: Causes]
    /\ did \in [what: Happenings, on: Key \cup {NoKey}]
    /\ events \in 0..MaxEvents

KeyOf(s, ch) == [side |-> s, ch |-> ch]
Joined(c, k) == c[k].other # NoKey
To(k, kind) == [on |-> k, kind |-> kind, cause |-> "None"]
ClearTo(k, cause) == [on |-> k, kind |-> "ClearRequest", cause |-> cause]

\* The channels of neighbor t a call could go to now (next_leg).
FreeOn(c, t) == IF up[t] THEN {k \in Key : k.side = t /\ c[k].st = "Ready"} ELSE {}
Open(c, from) == {t \in from : FreeOn(c, t) # {}}

Init ==
    /\ calls = [k \in Key |-> Free]
    /\ up = [s \in Sides |-> TRUE]
    /\ losing = {}
    /\ sent = {}
    /\ did = [what |-> "Nothing", on |-> NoKey]
    /\ events = 0

\* --- what becomes of the two calls ------------------------------------
\*
\* Each of these gives the possible outcomes of one thing: the calls after
\* it and the packets it sent.

Outcome(c, p) == [calls |-> c, sent |-> p]

ToClear == [st |-> "Clearing", other |-> NoKey, alts |-> {}, id |-> 0]

\* The call on k is over and leaves `left` on its channel; the call it was
\* joined to is cleared for `cause`, unless its own clear is out.
EndsAs(c, k, left, cause) ==
    LET o == c[k].other
        alone == [c EXCEPT ![k] = left]
    IN IF o = NoKey \/ ~TellsPartner
         THEN Outcome(IF o = NoKey THEN alone ELSE [alone EXCEPT ![o].other = NoKey], {})
       ELSE Outcome([alone EXCEPT ![o] = ToClear],
                    IF c[o].st = "Clearing" THEN {} ELSE {ClearTo(o, cause)})

\* A packet that does not fit the state of k, with no call or with one:
\* CLEAR REQUEST there, and the other call cleared as well.
Fault(c, k) ==
    LET over == EndsAs(c, k, ToClear, "RemoteProcedure")
    IN Outcome(over.calls, over.sent \cup {ClearTo(k, "LocalProcedure")})

\* The call asked for on k is asked for again of a neighbor among `from`
\* with a channel free, and k is free: every way that can go
\* (redirect_to_next).
MovedAmong(c, k, from) ==
    {Outcome([c EXCEPT ![k] = Free,
                       ![to] = [st |-> "Asking", other |-> c[k].other,
                                alts |-> rest, id |-> c[k].id],
                       ![c[k].other].other = to],
             {To(to, "CallRequest")}) :
        <<to, rest>> \in {<<to, rest>> \in
                            (UNION {FreeOn(c, t) : t \in from}) \X (SUBSET c[k].alts) :
                          to.side \notin rest}}

\* A CALL REQUEST with identity i on the free channel k: refused for a
\* loop; refused because no route reaches the address, or none can take
\* the call; or switched (on_call_request, switch_call).
NewCall(c, k, i) ==
    LET refused(cause) == Outcome([c EXCEPT ![k] = ToClear], {ClearTo(k, cause)})
        beyond == Sides \ {k.side}
    IN IF RefusesLoops /\ \E j \in Key : c[j].id = i
         THEN {refused("NotObtainable")}
       ELSE {refused(cause) : cause \in {"NotObtainable", "OutOfOrder", "NetworkCongestion"}}
            \cup
            {Outcome([c EXCEPT ![k] = [st |-> "Held", other |-> to, alts |-> {}, id |-> 0],
                               ![to] = [st |-> "Asking", other |-> k, alts |-> rest, id |-> i]],
                     {To(to, "CallRequest")}) :
                <<to, rest>> \in {<<to, rest>> \in
                                    (UNION {FreeOn(c, t) : t \in beyond}) \X (SUBSET beyond) :
                                  to.side \notin rest}}

\* The neighbor calls on the channel of a call placed to it
\* (on_call_collision).
Collision(c, k, i) ==
    LET from == c[k].alts \cup {k.side}
        settled == IF Open(c, from) # {}
                     THEN MovedAmong(c, k, from)
                     ELSE {EndsAs(c, k, Free, "NetworkCongestion")}
    IN IF k.side \in Below
         THEN {Outcome(c, {})}
       ELSE UNION {{Outcome(new.calls, first.sent \cup new.sent) :
                       new \in NewCall(first.calls, k, i)} : first \in settled}

\* --- the table, for a call request, its answers and its clears --------

OnCallRequest(c, k, i) ==
    CASE c[k].st = "Ready" -> NewCall(c, k, i)
      [] c[k].st = "Asking" -> Collision(c, k, i)
      [] c[k].st \in {"Held", "Up"} -> {Fault(c, k)}
      [] c[k].st = "Clearing" -> {Outcome(c, {})}

OnCallAccepted(c, k) ==
    CASE c[k].st = "Asking" ->
           {Outcome([c EXCEPT ![k] = [@ EXCEPT !.st = "Up", !.alts = {}],
                              ![c[k].other].st = "Up"],
                    {To(c[k].other, "CallAccepted")})}
      [] c[k].st \in {"Ready", "Held", "Up"} -> {Fault(c, k)}
      [] c[k].st = "Clearing" -> {Outcome(c, {})}

Confirmed(k, outcome) ==
    Outcome(outcome.calls, outcome.sent \cup {To(k, "ClearConfirmation")})

\* This node's clear is over: confirmed, crossed, or T3 ran out.  A call
\* T1 cleared tells its caller now.
ClearIsOver(c, k) == EndsAs(c, k, Free, "RemoteProcedure")

\* A CLEAR REQUEST for a cause that is not the network's.
OnClearRequest(c, k) ==
    IF c[k].st = "Clearing"
      THEN {ClearIsOver(c, k)}
      ELSE {Confirmed(k, EndsAs(c, k, Free, "Other"))}

\* A CLEAR REQUEST not obtainable or out of order on the channel of a
\* call not yet accepted (cause_to_pass_on).
OnNetworkRefusal(c, k) ==
    IF Retry /\ Open(c, c[k].alts) # {}
      THEN {Confirmed(k, moved) : moved \in MovedAmong(c, k, c[k].alts)}
      ELSE {Confirmed(k, EndsAs(c, k, Free, "OutOfOrder"))}

OnClearConfirmation(c, k) ==
    IF c[k].st = "Clearing" THEN {ClearIsOver(c, k)} ELSE {Fault(c, k)}

\* Any other packet: DATA, a reset, a type this node does not know.  In
\* Data Transfer it is taken or resets the call, and ends nothing.
OnUnfit(c, k) ==
    IF c[k].st \in {"Up", "Clearing"} THEN {Outcome(c, {})} ELSE {Fault(c, k)}

\* The call on k is over here with nothing said to its neighbor.
LostFor(c, k, cause) ==
    IF c[k].st = "Asking" /\ RetryOnLoss /\ Open(c, c[k].alts) # {}
      THEN MovedAmong(c, k, c[k].alts)
      ELSE {EndsAs(c, k, Free, cause)}

\* The call on k is lost with its neighbor's link or its interface
\* (call_lost).
OnLoss(c, k) == LostFor(c, k, "OutOfOrder")

\* The CALL REQUEST on k is longer than the link carries
\* (give_up_what_links_cannot_carry).
OnTooLong(c, k) == LostFor(c, k, "IncompatibleDestination")

\* --- the steps --------------------------------------------------------

Becomes(outcomes, what, k) ==
    /\ \E outcome \in outcomes : calls' = outcome.calls /\ sent' = outcome.sent
    /\ did' = [what |-> what, on |-> k]

Receives(k) ==
    \/ \E i \in Ids : Becomes(OnCallRequest(calls, k, i), "CallRequest", k)
    \/ Becomes(OnCallAccepted(calls, k), "CallAccepted", k)
    \/ Becomes(OnClearRequest(calls, k), "ClearRequest", k)
    \/ /\ calls[k].st = "Asking"
       /\ Becomes(OnNetworkRefusal(calls, k), "NetworkRefusal", k)
    \/ Becomes(OnClearConfirmation(calls, k), "ClearConfirmation", k)
    \/ Becomes(OnUnfit(calls, k), "Unfit", k)

Quiet ==
    /\ sent' = {}
    /\ did' = [what |-> "Nothing", on |-> NoKey]

CallsLost(s) ==
    /\ losing' = {k \in Key : k.side = s /\ calls[k].st # "Ready"}
    /\ UNCHANGED calls
    /\ Quiet

TooLong(k) ==
    /\ up[k.side]
    /\ calls[k].st = "Asking"
    /\ Becomes(OnTooLong(calls, k), "TooLong", k)
    /\ UNCHANGED <<up, losing>>

LinkDown(s) == up[s] /\ up' = [up EXCEPT ![s] = FALSE] /\ CallsLost(s)
NeighborRestart(s) == up[s] /\ UNCHANGED up /\ CallsLost(s)
LinkUp(s) == ~up[s] /\ up' = [up EXCEPT ![s] = TRUE] /\ UNCHANGED <<calls, losing>> /\ Quiet

Starts ==
    /\ losing = {}
    /\ events < MaxEvents
    /\ events' = events + 1
    /\ \/ \E k \in Key : up[k.side] /\ Receives(k) /\ UNCHANGED <<up, losing>>
       \/ \E k \in Key : TooLong(k)
       \/ \E s \in Sides : LinkDown(s) \/ NeighborRestart(s) \/ LinkUp(s)

Loses ==
    \E k \in losing :
        /\ Becomes(OnLoss(calls, k), "Lost", k)
        /\ losing' = losing \ {k}
        /\ UNCHANGED <<up, events>>

T1Expires(k) ==
    /\ losing = {}
    /\ calls[k].st = "Asking"
    /\ calls' = [calls EXCEPT ![k] = [@ EXCEPT !.st = "Clearing", !.alts = {}]]
    /\ sent' = {ClearTo(k, "Other")}
    /\ did' = [what |-> "T1", on |-> k]
    /\ UNCHANGED <<up, losing, events>>

T3Expires(k) ==
    /\ losing = {}
    /\ calls[k].st = "Clearing"
    /\ Becomes({ClearIsOver(calls, k)}, "T3", k)
    /\ UNCHANGED <<up, losing, events>>

Next ==
    \/ Starts
    \/ Loses
    \/ \E k \in Key : T1Expires(k) \/ T3Expires(k)

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(Loses)
    /\ \A k \in Key : WF_vars(T1Expires(k)) /\ WF_vars(T3Expires(k))

\* --- what is checked --------------------------------------------------

\* Two calls are joined both ways, on two different neighbors, and in
\* states that belong together.  The last pair is a call T1 cleared and
\* the caller not yet told.
JoinedStates == {{"Asking", "Held"}, {"Up"}, {"Clearing", "Held"}}
Symmetric ==
    \A k \in Key : Joined(calls, k) =>
        LET o == calls[k].other IN
        /\ calls[o].other = k
        /\ o.side # k.side
        /\ {calls[k].st, calls[o].st} \in JoinedStates

\* A call that is not over has the other half of it.
NoHalfAlone ==
    \A k \in Key : calls[k].st \in {"Asking", "Held", "Up"} => Joined(calls, k)

\* Only a call asked for and not accepted has alternatives, and they name
\* neither of its two neighbors.
AlternativesWhileAsking ==
    \A k \in Key : calls[k].alts # {} =>
        /\ calls[k].st = "Asking"
        /\ calls[k].alts \cap {k.side, calls[k].other.side} = {}

\* One call is not placed from here twice.
PlacedOnce ==
    \A j, k \in Key : j # k /\ calls[j].id # 0 => calls[j].id # calls[k].id

\* A neighbor whose link is down has nothing on its channels.
DownIsEmpty ==
    losing = {} => \A k \in Key : ~up[k.side] => calls[k] = Free

\* A CLEAR REQUEST goes when a channel begins to wait for its
\* confirmation, and at no other time.
OneClearEach ==
    [][\A k \in Key :
        (\E p \in sent' : p.on = k /\ p.kind = "ClearRequest")
            <=> (calls[k].st # "Clearing" /\ calls'[k].st = "Clearing")]_vars

\* A CLEAR CONFIRMATION answers the CLEAR REQUEST taken in the same step,
\* on the same channel.
ConfirmsOnlyAClear ==
    [][\A p \in sent' : p.kind = "ClearConfirmation" =>
        did'.on = p.on /\ did'.what \in {"ClearRequest", "NetworkRefusal"}]_vars

\* The caller is told its call is accepted when, and only when, the call
\* placed for it is.
AcceptedTogether ==
    [][\A p \in sent' : p.kind = "CallAccepted" =>
        /\ calls[p.on].st = "Held" /\ calls'[p.on].st = "Up"
        /\ calls[p.on].other = did'.on /\ calls'[did'.on].st = "Up"]_vars

\* A packet that fits no state clears both halves, the one it came on
\* for a local procedure error and the other for a remote one.
FaultClearsBoth ==
    [][\A p \in sent' :
        (p.cause = "LocalProcedure" /\ Joined(calls, p.on)) =>
            LET o == calls[p.on].other IN
            calls[o].st = "Clearing" \/ ClearTo(o, "RemoteProcedure") \in sent']_vars

\* A refusal by the network reaches the caller only when no alternative
\* is left that could take the call, and then as out of order.
NetClearOnlyWhenNoAlternative ==
    [][\A k \in Key :
        (did' = [what |-> "NetworkRefusal", on |-> k] /\ ~Joined(calls', calls[k].other)) =>
            /\ Open(calls, calls[k].alts) = {}
            /\ ClearTo(calls[k].other, "OutOfOrder") \in sent']_vars

\* A call lost before it is accepted, or whose request its link cannot
\* carry, is given up only when no alternative left to it could take it.
LossTriesAnAlternative ==
    [][\A k \in Key :
        (/\ did' \in [what: {"Lost", "TooLong"}, on: {k}]
         /\ calls[k].st = "Asking"
         /\ ~Joined(calls', calls[k].other))
            => Open(calls, calls[k].alts) = {}]_vars

\* A call request on the channel of a call not yet accepted leaves that
\* call there, or moves it while there is a channel for it.
CollisionKeepsTheCall ==
    [][\A k \in Key :
        (did' = [what |-> "CallRequest", on |-> k] /\ calls[k].st = "Asking") =>
            \/ Joined(calls', calls[k].other)
            \/ Open(calls, calls[k].alts \cup {k.side}) = {}]_vars

\* A call asked for is accepted, refused or given up, and a channel that
\* waits for a confirmation is freed, whatever the neighbors do.
AskingEnds == \A k \in Key : [](calls[k].st = "Asking" => <>(calls[k].st # "Asking"))
ClearingEnds == \A k \in Key : [](calls[k].st = "Clearing" => <>(calls[k].st # "Clearing"))

====
