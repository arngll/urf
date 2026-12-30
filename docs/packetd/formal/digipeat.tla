---- MODULE digipeat ----
\* AX.25 digipeat routing decision model.
\*
\* Models route_ax25 (src/switch.rs) for a single AX.25 frame arriving
\* at the switch.  The frame has a destination, a digipeater path
\* (each entry has an ID and an H-bit), and arrives on an input port.
\*
\* The switch owns multiple ports, each with a set of station IDs.
\* The routing decision: consume consecutive hops that match our IDs
\* (setting H-bits), then either deliver locally or retransmit.
\*
\* A port repeats a frame only when the first hop next in line is one it
\* holds itself, and answers only at an address that is answered on that
\* port (packet-switch.md, "AX.25").  Once it has begun, it marks the
\* hops of this station that follow, whichever port holds them.
\*
\* Every port is on a switch, and the frame a port repeats leaves as its
\* switch says: by the port the next station was heard on or is bound
\* to, or by every port of the switch when the station is not known.
\* The model has the switch's answer, not its table: the ports of the
\* input port's switch that carry traffic (joined), and the port where
\* the switch has the frame's next station (known_at).  A port the
\* spanning tree has blocked is not one of joined.  The code does this
\* in Handle::leaves_by and Handle::switched_toward.
\*
\* The properties are AX.25 2.2's repeater rules (3.12.4, 3.12.5) and
\* the switch's routing decision, each stated against the frame as it
\* was heard rather than against the actions.  Fault seeds one bug
\* for each; the digipeat_*.cfg configurations are held to TLC
\* finding it.
\*
\* A ROSE switch also takes a user's link by digipeater path (W2VY,
\* "The ROSE X.25 Packet Switch", Addressing and applications): when
\* the next unrepeated hop is one of its own or the ROSE node's address,
\* and the field after it is all digits, an optional four-digit DNIC and
\* then a network address, it answers the link as the destination and
\* places a ROSE call to that address, rather than repeating the frame
\* toward a field that names no station.  The node's address need not be
\* one the station repeats as: where it is not, a frame whose next hop is
\* that address, with no address after it, is not repeated.  The code
\* does this in route_ax25 (Handle::user_access, answer_user).
\*
\* A FlexNet node takes a frame whose next unrepeated hop is one of the
\* node's addresses on the port that heard it (flexnet.md, "Connections
\* through a node"), and sends it on by its own table instead of
\* repeating it.  Its claim is tried last: a link the frame belongs to,
\* a listener at the hop and a ROSE user's call come first.  The one
\* such frame the node leaves is the one that ends here: every hop still
\* ahead is the node's and the station answers at the destination.
\* Those hops are then marked repeated, whatever the port's digipeat
\* setting, and the frame is delivered.  The code does this in
\* Handle::claimed, Handle::passing and Handle::repeat.
\*
\* To check: tlc -deadlock -config digipeat.cfg digipeat

EXTENDS Integers, Sequences, FiniteSets, TLC

CONSTANTS
    Ports,          \* The ports (each has its own IDs)
    PathLens,       \* Lengths of the digipeater path
    Ids,            \* The station IDs across all ports
    Digits,         \* The IDs whose address fields are all digits
    NumAliases,
    MaxN,
    MaxDigis,
    PreemptModes,
    Endpoints,
    Flexnet,        \* The input port may have a FlexNet node
    Fault           \* The seeded bug, or "None"

Faults == {"None", "ClearsH", "RepeatsAnyHop", "RepeatsPastAHop",
           "RewritesTheHop", "ConsumesAfterDeciding", "StopsEarly",
           "DeliversIncomplete", "SendsWhenForUs", "RepeatsForAnotherPort",
           "IgnoresTheSetting", "NoUserAccess", "TakesOthersHop",
           "InsertsWhenFull", "FloodInserts", "MarksEveryCount",
           "RepeatsDuplicates", "Forgets", "RepeatsConnectedByAlias",
           "AliasIgnoresTheSetting", "AliasBeforeExact",
           "AliasPastUserAccess", "PassesAnyCount", "AnswersForAnotherPort",
           "PreemptsAnAlias", "AliasBeforePreempt", "PreemptsUnasked",
           "PreemptsAnyOfOurs", "DropsTheRest", "RepeatsAnEndpointsHop",
           "UserAccessFirst", "RingsAnyFrame", "LinkPastItsHop",
           "RepeatsTheNodesHop", "TakesOnlyARepeatingHop",
           "FlexnetFirst", "FlexnetTakesWhatEndsHere",
           "RepeatsTheFlexnetHop", "IgnoresWhereItWasHeard",
           "SendsOnABlockedPort"}

ASSUME Ports # {}
ASSUME PathLens \subseteq Nat
ASSUME Ids # {}
ASSUME Digits \subseteq Ids
ASSUME NumAliases >= 0
ASSUME MaxN >= 1
ASSUME \A k \in PathLens : k <= MaxDigis
ASSUME PreemptModes \subseteq {"off", "mark", "drop"} /\ "off" \in PreemptModes
ASSUME Endpoints \in BOOLEAN
ASSUME Flexnet \in BOOLEAN
ASSUME Fault \in Faults

\* Ports and station IDs are model values.  0 is neither.
NoPort == 0
NoHop == 0

Aliases == 1..NumAliases
NNs == [alias: Aliases, n: 1..MaxN, left: 0..MaxN]
NNCode(r) == ((r.alias - 1) * MaxN + r.n - 1) * (MaxN + 1) + r.left + 1
NN == [c \in {NNCode(r) : r \in NNs} |-> CHOOSE r \in NNs : NNCode(r) = c]
FillIn == {NNCode([alias |-> a, n |-> 1, left |-> 1]) : a \in Aliases \cap {1}}
Addrs == Ids \cup DOMAIN NN

Hop == [id: Addrs, h: BOOLEAN]

Symmetry == {p @@ i : p \in Permutations(Ports), i \in Permutations(Ids \ Digits)}

\* A port's digipeat setting: which frames it repeats.
Settings == {"off", "ui-only", "on"}

AliasSettings == {[kind |-> "none", hops |-> 0]}
                 \cup [kind: {"trace", "flood"}, hops: 1..MaxN]

\* ================================================================
\* Variables
\* ================================================================

VARIABLES
    heard,          \* The path as the frame arrived: never changes
    path,           \* The path as it stands: a sequence of Hop
    dst,            \* Destination station ID
    our_ids,        \* The IDs our ports repeat as
    here,           \* Those of them the input port holds
    input_port,     \* Port the frame arrived on
    joined,         \* The ports of the input port's switch that carry
                    \* traffic
    known_at,       \* The port where that switch has the frame's next
                    \* station, heard or bound, or NoPort
    digipeat,       \* The input port's digipeat setting
    ui,             \* The frame is a UI frame
    answered,       \* On the input port a network layer's address,
                    \* a listener or a held link answers at dst
    node,           \* The ROSE node's address, or NoHop when this
                    \* station is no ROSE switch
    flex,           \* The FlexNet node's addresses on the input port,
                    \* or {} when the port has no node
    done,           \* Routing decision complete
    delivered,      \* Frame delivered to local link
    sent_on,        \* The ports the frame was retransmitted on
    taken,          \* The frame was taken as a ROSE user's link
    through,        \* The frame was taken by the FlexNet node
    local,
    n_n,
    n_n_at,
    recent,
    preempt,
    preempt_at,
    listening,
    request,
    circuit_at,
    rung,
    linked

\* The frame as heard and the station hearing it: no action changes them.
given == <<heard, dst, our_ids, here, input_port, joined, known_at,
           digipeat, ui, answered, node, flex, local, n_n, preempt,
           listening, request, circuit_at>>

decided == <<given, path, done, delivered, sent_on, taken, through,
             n_n_at, preempt_at, rung, linked>>

vars == <<decided, recent>>

\* ================================================================
\* Helpers
\* ================================================================

\* The station has one port.  That port holds every ID of the station,
\* nothing has blocked it, and a frame it repeats can only leave by it,
\* so a configuration of one port varies none of the three.
OnePort == Cardinality(Ports) = 1

\* Index of first unrepeated hop, or 0 if all repeated.
FirstUnrepeated ==
    LET unrep == {i \in 1..Len(path) : ~path[i].h}
    IN IF unrep = {} THEN 0 ELSE CHOOSE i \in unrep : \A j \in unrep : i <= j

\* All hops have H-bit set.
PathComplete == \A i \in 1..Len(path) : path[i].h

\* The switch answers at dst on the input port: one of the IDs the port
\* holds, or, as route_ax25 also asks, a network layer's address there,
\* an address a listener answers at or one a link this station holds
\* from the source answers as.  An ID that only another port holds is
\* not answered here.
Answers == dst \in here \/ answered

\* The frame is ours to take here.
ForUs == Answers /\ PathComplete

\* The path is done and the destination is one of the FlexNet node's
\* addresses on the input port: the frame has arrived, whether or not
\* anything answers there, and is not sent on.
AtTheNode == PathComplete /\ dst \in flex

\* The first hop next in line as the frame was heard is one the input
\* port holds, or one of its FlexNet node's: the port may begin to
\* repeat the frame.
FirstHeard ==
    LET unrep == {i \in 1..Len(heard) : ~heard[i].h}
    IN IF unrep = {} THEN 0 ELSE CHOOSE i \in unrep : \A j \in unrep : i <= j

Held == FirstHeard # 0 /\ heard[FirstHeard].id \in here \cup flex

\* The input port repeats a frame of this kind.
Repeats == digipeat = "on" \/ (digipeat = "ui-only" /\ ui)

\* The field after hop i is a network address.
AddressFollows(i) == i < Len(path) /\ path[i + 1].id \in Digits

\* The hops a user calls a ROSE address through.
AccessHops == IF node = NoHop THEN {} ELSE our_ids \cup {node}

\* One of a ROSE switch's access hops is next, with an address after it:
\* the frame is a user's call into the network.
UserAccess ==
    /\ FirstUnrepeated # 0
    /\ path[FirstUnrepeated].id \in AccessHops
    /\ AddressFollows(FirstUnrepeated)

NextHop == IF FirstUnrepeated = 0 THEN NoHop ELSE path[FirstUnrepeated].id

LinkClaims == ~ui /\ NextHop # NoHop /\ NextHop = circuit_at

EndpointClaims == request /\ NextHop \in listening

\* The next unrepeated hop is one of the FlexNet node's addresses.
FlexNext == FirstUnrepeated # 0 /\ path[FirstUnrepeated].id \in flex

\* Every hop still ahead is the node's and the station answers at the
\* destination: the frame goes no farther than here.
EndsHere ==
    /\ \A i \in FirstUnrepeated..Len(path) : path[i].id \in flex
    /\ Answers

\* The FlexNet node takes the frame to send it on.
FlexClaims == FlexNext /\ ~EndsHere

\* The hops this station repeated: set now, clear as heard.
Repeated == {i \in 1..Len(heard) : path[i].h /\ ~heard[i].h}

\* The ports a frame that this station repeated leaves by, as the
\* switch of the input port says.
LeavesBy ==
    CASE input_port \notin joined -> {}
      [] known_at = NoPort -> joined
      [] OTHER -> joined \cap {known_at}

Moved(i) == IF Len(path') > Len(path) /\ i >= n_n_at' THEN i + 1 ELSE i

\* Hop i is set in this step.
NewlySet(i) == ~path[i].h /\ path'[Moved(i)].h

IsAlias(i) == path[i].id \in DOMAIN NN

AliasOf(i) == NN[path[i].id]

SettingOf(i) == n_n[AliasOf(i).alias]

Named(i) ==
    LET r == AliasOf(i)
        s == SettingOf(i)
    IN /\ s.kind # "none"
       /\ 1 <= r.left
       /\ r.left <= r.n
       /\ r.n <= s.hops

Countdown(i) ==
    LET r == AliasOf(i)
    IN [id |-> NNCode([r EXCEPT !.left = r.left - 1]), h |-> r.left = 1]

Counted(i) ==
    IF Fault = "MarksEveryCount"
    THEN [Countdown(i) EXCEPT !.h = TRUE]
    ELSE Countdown(i)

Room == Len(path) < MaxDigis

Inserting(i) ==
    \/ SettingOf(i).kind = "trace" /\ (Room \/ Fault = "InsertsWhenFull")
    \/ SettingOf(i).kind = "flood" /\ Room /\ Fault = "FloodInserts"

Passing == n_n_at = 0 /\ n_n_at' # 0

Passed == n_n_at # 0 \/ preempt_at # 0

Preempting == preempt_at = 0 /\ preempt_at' # 0

\* ================================================================
\* Init
\* ================================================================

\* Non-deterministic: any path, any dst, any port mapping.
\* The model checker explores all combinations.
Init ==
    /\ heard \in UNION {[1..k -> Hop] : k \in PathLens}
    /\ path = heard
    /\ dst \in Ids
    /\ our_ids \in SUBSET (Ids \cup FillIn)
    /\ our_ids # {}
    /\ here \in IF OnePort THEN {our_ids} ELSE SUBSET our_ids
    /\ input_port \in Ports
    /\ joined \in IF OnePort THEN {Ports} ELSE SUBSET Ports
    /\ known_at \in IF OnePort THEN {NoPort} ELSE Ports \cup {NoPort}
    /\ digipeat \in Settings
    /\ ui \in BOOLEAN
    /\ request \in IF Endpoints /\ ~ui THEN BOOLEAN ELSE {FALSE}
    /\ listening \in IF Endpoints THEN {{}} \cup {{i} : i \in Ids} ELSE {{}}
    /\ circuit_at \in IF Endpoints THEN Ids \cup {NoHop} ELSE {NoHop}
    /\ rung = FALSE
    /\ linked = FALSE
    /\ answered \in BOOLEAN
    /\ node \in (Ids \ Digits) \cup {NoHop}
    /\ flex \in IF Flexnet THEN SUBSET (Ids \ Digits) ELSE {{}}
    /\ done = FALSE
    /\ delivered = FALSE
    /\ sent_on = {}
    /\ taken = FALSE
    /\ through = FALSE
    /\ preempt \in PreemptModes
    /\ preempt_at = 0
    /\ local \in IF NumAliases = 0 /\ PreemptModes = {"off"} THEN {NoHop}
                 ELSE here \cap Ids
    /\ n_n \in [Aliases -> AliasSettings]
    /\ n_n_at = 0
    /\ recent \in IF NumAliases = 0 THEN {FALSE} ELSE BOOLEAN

\* ================================================================
\* Actions
\* ================================================================

\* The port begins to repeat the frame; RepeatsForAnotherPort begins
\* at a hop that only another port holds.
Begins == Held \/ Fault = "RepeatsForAnotherPort"

\* The hops ConsumeHop may take next: the first unrepeated one, when
\* the input port repeats the frame or the hop is the FlexNet node's.
NextHops ==
    CASE Fault = "RepeatsPastAHop" ->
           {i \in 1..Len(path) : ~path[i].h /\ path[i].id \in our_ids}
      [] FirstUnrepeated = 0 -> {}
      [] Repeats \/ Fault = "IgnoresTheSetting" \/ FlexNext -> {FirstUnrepeated}
      [] OTHER -> {}

\* The switch takes the frame as a ROSE user's link, when it keeps the
\* rule; TakesOthersHop takes it whosever the next hop is, and
\* TakesOnlyARepeatingHop leaves out the node's address where the
\* station does not repeat as it.
Answering ==
    CASE Fault = "TakesOthersHop" ->
           node # NoHop /\ FirstUnrepeated # 0 /\ AddressFollows(FirstUnrepeated)
      [] Fault = "TakesOnlyARepeatingHop" -> UserAccess /\ NextHop \in our_ids
      [] OTHER -> UserAccess /\ Fault # "NoUserAccess"

LinkTakes ==
    IF Fault = "LinkPastItsHop"
    THEN ~ui /\ NextHop # NoHop /\ circuit_at # NoHop
    ELSE LinkClaims

EndpointTakes ==
    IF Fault = "RingsAnyFrame" THEN NextHop \in listening ELSE EndpointClaims

\* The FlexNet node takes the frame, when it keeps the rule;
\* FlexnetTakesWhatEndsHere takes one that goes no farther than here.
FlexTakes ==
    IF Fault = "FlexnetTakesWhatEndsHere" THEN FlexNext ELSE FlexClaims

ClaimedFirst ==
    IF Fault = "RepeatsAnEndpointsHop"
    THEN LinkTakes \/ Answering
    ELSE LinkTakes \/ EndpointTakes \/ Answering

Holds == ClaimedFirst \/ FlexTakes

Rings ==
    EndpointTakes /\ ~LinkTakes /\ ~(Fault = "UserAccessFirst" /\ Answering)

\* Consume the next unrepeated hop if it's ours.
\* This is one Addressed::digipeat call of Handle::repeat's.
ConsumeHop ==
    /\ ~done \/ Fault = "ConsumesAfterDeciding"
    /\ n_n_at = 0
    /\ preempt_at = 0
    /\ IF Fault = "RepeatsTheFlexnetHop" THEN ~ClaimedFirst ELSE ~Holds
    /\ Begins
    /\ \E i \in NextHops :
          /\ \/ path[i].id \in flex
             \/ /\ Repeats \/ Fault \in {"IgnoresTheSetting", "RepeatsPastAHop"}
                /\ \/ path[i].id \in our_ids
                   \/ Fault = "RepeatsAnyHop"
                   \/ Fault = "RepeatsTheNodesHop" /\ path[i].id = node
          /\ path' = CASE Fault = "ClearsH" /\ i > 1 ->
                            [path EXCEPT ![i].h = TRUE, ![1].h = FALSE]
                       [] Fault = "RewritesTheHop" ->
                            [path EXCEPT ![i] = [id |-> dst, h |-> TRUE]]
                       [] OTHER -> [path EXCEPT ![i].h = TRUE]
    /\ UNCHANGED <<given, done, delivered, sent_on, taken, through, n_n_at,
                   recent, preempt_at, rung, linked>>

\* The next unrepeated hop is NOT ours (or no unrepeated hops), or
\* the input port does not repeat the frame, or the switch answers it,
\* or the first hop as heard was not the input port's to begin at.
\* A hop of the FlexNet node's needs no setting.
\* Finalize: decide retransmit vs deliver.
CannotConsumeMore ==
    \/ FirstUnrepeated = 0
    \/ Holds
    \/ ~Held
    \/ /\ FirstUnrepeated > 0
       /\ ~FlexNext
       /\ ~Repeats \/ path[FirstUnrepeated].id \notin our_ids

PortIds ==
    here \ (IF Fault = "PreemptsAnAlias" THEN {} ELSE DOMAIN NN)

PreemptTargets ==
    IF FirstUnrepeated = 0 THEN {}
    ELSE {j \in FirstUnrepeated..Len(path) : path[j].id \in PortIds}

PreemptAt == CHOOSE j \in PreemptTargets : \A k \in PreemptTargets : j <= k

CanPreempt ==
    /\ path = heard /\ CannotConsumeMore
    /\ ui
    /\ Repeats
    /\ ~Holds
    /\ ~recent
    /\ preempt # "off"
    /\ PreemptTargets # {}

Preempted(j) ==
    IF preempt = "mark"
    THEN [k \in 1..Len(path) |->
            CASE k = j -> [id |-> local, h |-> TRUE]
              [] k \in FirstUnrepeated..j - 1 -> [path[k] EXCEPT !.h = TRUE]
              [] OTHER -> path[k]]
    ELSE IF Fault = "DropsTheRest"
         THEN <<[id |-> local, h |-> TRUE]>>
         ELSE <<[id |-> local, h |-> TRUE]>> \o SubSeq(path, j + 1, Len(path))

AliasNext ==
    /\ FirstUnrepeated # 0
    /\ IsAlias(FirstUnrepeated)
    /\ Named(FirstUnrepeated) \/ Fault = "PassesAnyCount"

CanPassAlias ==
    /\ path = heard /\ CannotConsumeMore
    /\ ui
    /\ Repeats
    /\ ~Holds
    /\ ~recent
    /\ ~CanPreempt
    /\ AliasNext

PassAlias ==
    /\ ~done
    /\ n_n_at = 0
    /\ (path = heard /\ CannotConsumeMore) \/ Fault = "AliasBeforeExact"
    /\ ui \/ Fault = "RepeatsConnectedByAlias"
    /\ Repeats \/ Fault = "AliasIgnoresTheSetting"
    /\ ~Holds \/ Fault = "AliasPastUserAccess"
    /\ ~recent \/ Fault = "RepeatsDuplicates"
    /\ preempt_at = 0
    /\ ~CanPreempt \/ Fault = "AliasBeforePreempt"
    /\ AliasNext
    /\ LET at == FirstUnrepeated
       IN /\ path' = IF Inserting(at)
                     THEN SubSeq(path, 1, at - 1)
                          \o <<[id |-> local, h |-> TRUE], Counted(at)>>
                          \o SubSeq(path, at + 1, Len(path))
                     ELSE [path EXCEPT ![at] = Counted(at)]
          /\ n_n_at' = at
    /\ recent' = (Fault # "Forgets" \/ recent)
    /\ UNCHANGED <<given, done, delivered, sent_on, taken, through,
                   preempt_at, rung, linked>>

PassPreempt ==
    /\ ~done
    /\ n_n_at = 0
    /\ preempt_at = 0
    /\ \/ CanPreempt
       \/ /\ Fault = "PreemptsUnasked"
          /\ preempt = "off"
          /\ path = heard /\ CannotConsumeMore /\ ui /\ Repeats
          /\ ~Holds /\ ~recent /\ PreemptTargets # {}
    /\ \E j \in PreemptTargets :
          /\ j = PreemptAt \/ Fault = "PreemptsAnyOfOurs"
          /\ path' = Preempted(j)
          /\ preempt_at' = j
    /\ recent' = TRUE
    /\ UNCHANGED <<given, done, delivered, sent_on, taken, through,
                   n_n_at, rung, linked>>

Expire ==
    /\ recent
    /\ recent' = FALSE
    /\ UNCHANGED decided

Finalize ==
    /\ ~done
    /\ \/ CannotConsumeMore /\ ~CanPassAlias /\ ~CanPreempt
       \/ Passed
       \/ Fault \in {"StopsEarly", "ConsumesAfterDeciding"}
    /\ done' = TRUE
    /\ delivered' = CASE Fault = "DeliversIncomplete" -> Answers
                       [] Fault = "AnswersForAnotherPort" ->
                            PathComplete /\ (Answers \/ dst \in our_ids)
                       [] OTHER -> ForUs
    /\ sent_on' = IF /\ Passed \/ Repeated # {}
                     /\ ~ForUs \/ (Fault = "SendsWhenForUs" /\ ~Passed)
                     /\ ~AtTheNode
                     /\ ~Holds
                  THEN CASE Fault = "IgnoresWhereItWasHeard" -> {input_port}
                         [] Fault = "SendsOnABlockedPort" /\ known_at # NoPort
                              -> {known_at}
                         [] OTHER -> LeavesBy
                  ELSE {}
    /\ taken' = (Answering /\ ~LinkTakes /\ (~EndpointTakes \/ Fault = "UserAccessFirst"))
    /\ through' = /\ FlexTakes /\ ~LinkTakes /\ ~EndpointTakes
                  /\ ~Answering \/ Fault = "FlexnetFirst"
    /\ rung' = Rings
    /\ linked' = LinkTakes
    /\ UNCHANGED <<given, path, n_n_at, recent, preempt_at>>

Next == ConsumeHop \/ PassAlias \/ PassPreempt \/ Expire \/ Finalize

\* ================================================================
\* Safety invariants
\* ================================================================

\* Once decided, every hop of ours next in line was repeated when the
\* input port repeats the frame: a frame is not sent on, or taken,
\* with one of our hops still ahead of it.
ConsumesTheWholeRun ==
    done /\ ~Passed => CannotConsumeMore

\* A hop is repeated only when the input port's setting repeats a
\* frame of this kind, unless it is the FlexNet node's.
RepeatedAsThePortAllows ==
    Passed \/ (\E i \in Repeated : heard[i].id \notin flex) => Repeats

\* A frame is delivered exactly when it is for us and every hop has
\* repeated it.
DeliveredExactly ==
    done => (delivered <=> ForUs)

\* This station repeated a hop of the frame, and it is neither for us
\* here, nor arrived at the FlexNet node, nor taken as a user's link or
\* by the FlexNet node.
Retransmits ==
    /\ Passed \/ Repeated # {}
    /\ ~ForUs /\ ~AtTheNode /\ ~taken /\ ~through /\ ~rung /\ ~linked

\* A frame is retransmitted only then.
RetransmittedExactly ==
    done /\ ~Retransmits => sent_on = {}

\* And then it leaves as the switch of the input port says: by the port
\* its next station is known at, by every port that carries traffic
\* when the station is not known, and by none when the input port or
\* the station's port is blocked.
SentWhereTheSwitchSays ==
    done /\ Retransmits => sent_on = LeavesBy

\* A port begins to repeat only at a hop it holds itself, or one of its
\* FlexNet node's.
BeginsAtItsOwnHop ==
    ~Passed /\ Repeated # {} => Held

\* A ROSE switch takes a frame as a user's link exactly when one of its
\* access hops is next with an address after it, whatever the input
\* port's digipeat setting.
TakenExactly ==
    done => (taken <=> UserAccess /\ ~LinkClaims /\ ~EndpointClaims)

RungExactly ==
    done => (rung <=> EndpointClaims /\ ~LinkClaims)

LinkedExactly ==
    done => (linked <=> LinkClaims)

\* The FlexNet node takes a frame exactly when one of its addresses is
\* next, the frame does not end here, and no earlier claim holds.
ThroughExactly ==
    done => (through <=>
             FlexClaims /\ ~LinkClaims /\ ~EndpointClaims /\ ~UserAccess)

AliasesRepeatOnlyUI ==
    Passed => ui

PathFits ==
    Len(path) <= MaxDigis

SafetyInvariant ==
    /\ ConsumesTheWholeRun
    /\ RepeatedAsThePortAllows
    /\ DeliveredExactly
    /\ RetransmittedExactly
    /\ SentWhereTheSwitchSays
    /\ BeginsAtItsOwnHop
    /\ TakenExactly
    /\ RungExactly
    /\ LinkedExactly
    /\ ThroughExactly
    /\ AliasesRepeatOnlyUI
    /\ PathFits

\* ================================================================
\* Action properties
\* ================================================================

\* H-bits are monotonic: once set, never cleared.
HBitsAreNeverCleared ==
    [][~Preempting => \A i \in 1..Len(path) : path[i].h => path'[Moved(i)].h]_vars

\* 3.12.4: a station repeats only a hop addressed to it.  The ROSE
\* node's address is one only where the station repeats as it; the
\* FlexNet node's addresses are.
OnlyOurHopsAreRepeated ==
    [][~Preempting => \A i \in 1..Len(path) :
         NewlySet(i) => \/ path[i].id \in our_ids \cup flex
                        \/ Passing /\ i = n_n_at']_vars

\* 3.12.4: a hop is repeated only when every hop before it has been.
HopsAreRepeatedInOrder ==
    [][~Preempting => \A i \in 1..Len(path) : NewlySet(i) => \A j \in 1..i - 1 : path[j].h]_vars

\* 3.12.5: a repeater changes nothing in the addresses but H bits.
OnlyHBitsChange ==
    [][~Passing /\ ~Preempting =>
         /\ Len(path') = Len(path)
         /\ \A i \in 1..Len(path) : path'[i].id = path[i].id]_vars

\* Once done, the decision is final.
DecisionIsFinal ==
    [][done => UNCHANGED decided]_vars

\* W2VY: a ROSE switch never repeats its own hop toward an address; it
\* answers the link instead.
HopsBeforeAnAddressAreNotRepeated ==
    [][~Preempting => \A i \in 1..Len(path) :
         NewlySet(i) /\ path[i].id \in our_ids => ~(node # NoHop /\ AddressFollows(i))]_vars

ClaimedHopsAreNotRepeated ==
    [][~Preempting => \A i \in 1..Len(path) :
         NewlySet(i) /\ i = FirstUnrepeated =>
             ~(LinkClaims \/ EndpointClaims \/ FlexClaims)]_vars

\* An alias is passed only when the port that heard the frame could not
\* repeat it by the exact rule: no hop has been repeated, and the next
\* hop is not one that port holds.  A hop that only another port holds
\* does not stop it, because a port begins to repeat a frame only at a
\* hop it holds itself (BeginsAtItsOwnHop).
ExactMatchFirst ==
    [][Passing => path = heard /\ path[n_n_at'].id \notin here]_vars

PassesOnlyItsAliases ==
    [][Passing => IsAlias(n_n_at') /\ Named(n_n_at')]_vars

CountsDownTheNextHop ==
    [][Passing =>
         /\ n_n_at' = FirstUnrepeated
         /\ path'[Moved(n_n_at')] = Countdown(n_n_at')
         /\ \A i \in 1..Len(path) \ {n_n_at'} : path'[Moved(i)] = path[i]]_vars

InsertsOurCallWhenTracing ==
    [][Passing =>
         IF SettingOf(n_n_at').kind = "trace" /\ Room
         THEN /\ Len(path') = Len(path) + 1
              /\ path'[n_n_at'] = [id |-> local, h |-> TRUE]
         ELSE Len(path') = Len(path)]_vars

NoDuplicateIsRepeated ==
    [][Passing => ~recent]_vars

RemembersWhatItRepeats ==
    [][Passing => recent']_vars

PreemptsOnlyWhenItMay ==
    [][Preempting => CanPreempt]_vars

PreemptsBeforeAnAlias ==
    [][Passing => ~CanPreempt]_vars

NeverPreemptsAnNNAlias ==
    [][Preempting => path[preempt_at'].id \notin DOMAIN NN]_vars

PreemptsTheFirstOfOurs ==
    [][Preempting =>
         LET ours == {j \in FirstUnrepeated..Len(path) :
                        path[j].id \in here \ DOMAIN NN}
             j == preempt_at'
         IN /\ j \in ours
            /\ \A k \in ours : j <= k
            /\ IF preempt = "mark"
               THEN /\ Len(path') = Len(path)
                    /\ path'[j] = [id |-> local, h |-> TRUE]
                    /\ \A k \in 1..j - 1 : path'[k].id = path[k].id
                    /\ \A k \in FirstUnrepeated..j - 1 : path'[k].h
                    /\ \A k \in j + 1..Len(path) : path'[k] = path[k]
               ELSE /\ Len(path') = Len(path) - j + 1
                    /\ path'[1] = [id |-> local, h |-> TRUE]
                    /\ \A k \in 2..Len(path') : path'[k] = path[j + k - 1]]_vars

RemembersWhatItPreempts ==
    [][Preempting => recent']_vars

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
