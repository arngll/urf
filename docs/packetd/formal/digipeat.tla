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
\* The properties are AX.25 2.2's repeater rules (3.12.4, 3.12.5) and
\* the switch's routing decision, each stated against the frame as it
\* was heard rather than against the actions.  Fault seeds one bug
\* for each; the digipeat_*.cfg configurations are held to TLC
\* finding it.
\*
\* A ROSE switch also takes a user's link by digipeater path (W2VY,
\* "The ROSE X.25 Packet Switch", Addressing and applications): when
\* the next unrepeated hop is one of its own and the field after it is
\* all digits, an optional four-digit DNIC and then a network address,
\* it answers the link as the destination and places a ROSE call to
\* that address, rather than repeating the frame toward a field that
\* names no station.  The code does this in route_ax25
\* (Handle::user_access, answer_user; ukza-831.96.75.2 to .5).
\*
\* To check: tlc -deadlock -config digipeat.cfg digipeat

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    NumPorts,       \* Number of ports (each has its own IDs)
    PathLen,        \* Length of the digipeater path
    NumIds,         \* Total station IDs across all ports
    Digits,         \* The IDs whose address fields are all digits
    Fault           \* The seeded bug, or "None"

Faults == {"None", "ClearsH", "RepeatsAnyHop", "RepeatsPastAHop",
           "RewritesTheHop", "ConsumesAfterDeciding", "StopsEarly",
           "DeliversIncomplete", "SendsWhenForUs", "FirstHopPort",
           "IgnoresTheSetting", "NoUserAccess", "TakesOthersHop"}

ASSUME NumPorts >= 1
ASSUME PathLen >= 0
ASSUME NumIds >= 1
ASSUME Digits \subseteq 1..NumIds
ASSUME Fault \in Faults

\* Port IDs: 1..NumPorts.  Station IDs: 1..NumIds.  0 is neither.
Ports == 1..NumPorts
Ids == 1..NumIds
NoPort == 0
NoHop == 0

Hop == [id: Ids, h: BOOLEAN]

\* A port's digipeat setting: which frames it repeats.
Settings == {"off", "ui-only", "on"}

\* ================================================================
\* Variables
\* ================================================================

VARIABLES
    heard,          \* The path as the frame arrived: never changes
    path,           \* The path as it stands: a sequence of Hop
    dst,            \* Destination station ID
    id_to_port,     \* Function: Ids -> Ports (only "our" IDs matter)
    our_ids,        \* Set of IDs we own (domain of id_to_port)
    input_port,     \* Port the frame arrived on
    digipeat_to,    \* The input port's digipeat-to, or NoPort
    digipeat,       \* The input port's digipeat setting
    ui,             \* The frame is a UI frame
    answered,       \* A listener or a held link answers at dst
    rose,           \* This station is a ROSE switch
    last_hop,       \* The last hop consumed, or NoHop
    done,           \* Routing decision complete
    delivered,      \* Frame delivered to local link
    sent_on,        \* The port the frame was retransmitted on, or NoPort
    taken           \* The frame was taken as a ROSE user's link

\* The frame as heard and the station hearing it: no action changes them.
given == <<heard, dst, id_to_port, our_ids, input_port, digipeat_to,
           digipeat, ui, answered, rose>>

vars == <<given, path, last_hop, done, delivered, sent_on, taken>>

\* ================================================================
\* Helpers
\* ================================================================

\* Index of first unrepeated hop, or 0 if all repeated.
FirstUnrepeated ==
    LET unrep == {i \in 1..Len(path) : ~path[i].h}
    IN IF unrep = {} THEN 0 ELSE CHOOSE i \in unrep : \A j \in unrep : i <= j

\* All hops have H-bit set.
PathComplete == \A i \in 1..Len(path) : path[i].h

\* The switch answers at dst: one of our station IDs, or, as route_ax25
\* also asks, an address a listener answers at or one a link this
\* station holds from the source answers as.
Answers == dst \in our_ids \/ answered

\* The frame is ours to take here.
ForUs == Answers /\ PathComplete

\* The input port repeats a frame of this kind.
Repeats == digipeat = "on" \/ (digipeat = "ui-only" /\ ui)

\* The field after hop i is a network address.
AddressFollows(i) == i < Len(path) /\ path[i + 1].id \in Digits

\* A ROSE switch whose own hop is next, with an address after it: the
\* frame is a user's call into the network.
UserAccess ==
    /\ rose
    /\ FirstUnrepeated # 0
    /\ path[FirstUnrepeated].id \in our_ids
    /\ AddressFollows(FirstUnrepeated)

\* The hops this station repeated: set now, clear as heard.
Repeated == {i \in 1..Len(path) : path[i].h /\ ~heard[i].h}

\* The station that transmits the frame: the last hop repeated.
LastRepeated == CHOOSE i \in Repeated : \A j \in Repeated : j <= i

\* The port a frame repeated through `hop` leaves by.
RepeatsTo(hop) ==
    IF digipeat_to # NoPort THEN digipeat_to ELSE id_to_port[hop]

\* Hop i is set in this step.
NewlySet(i) == ~path[i].h /\ path'[i].h

\* ================================================================
\* Init
\* ================================================================

\* Non-deterministic: any path, any dst, any port mapping.
\* The model checker explores all combinations.
Init ==
    /\ heard \in [1..PathLen -> Hop]
    /\ path = heard
    /\ dst \in Ids
    /\ id_to_port \in [Ids -> Ports]
    /\ our_ids \in SUBSET Ids
    /\ our_ids # {}
    /\ input_port \in Ports
    /\ digipeat_to \in Ports \cup {NoPort}
    /\ digipeat \in Settings
    /\ ui \in BOOLEAN
    /\ answered \in BOOLEAN
    /\ rose \in BOOLEAN
    /\ last_hop = NoHop
    /\ done = FALSE
    /\ delivered = FALSE
    /\ sent_on = NoPort
    /\ taken = FALSE

\* ================================================================
\* Actions
\* ================================================================

\* The hops ConsumeHop may take next: the first unrepeated one, when
\* the input port repeats the frame.
NextHops ==
    CASE Fault = "RepeatsPastAHop" ->
           {i \in 1..Len(path) : ~path[i].h /\ path[i].id \in our_ids}
      [] FirstUnrepeated = 0 -> {}
      [] Repeats \/ Fault = "IgnoresTheSetting" -> {FirstUnrepeated}
      [] OTHER -> {}

\* The switch takes the frame as a ROSE user's link, when it keeps the
\* rule; TakesOthersHop takes it whosever the next hop is.
Answering ==
    IF Fault = "TakesOthersHop"
    THEN rose /\ FirstUnrepeated # 0 /\ AddressFollows(FirstUnrepeated)
    ELSE UserAccess /\ Fault # "NoUserAccess"

\* Consume the next unrepeated hop if it's ours.
\* This is one Addressed::digipeat call of Handle::repeat's.
ConsumeHop ==
    /\ ~done \/ Fault = "ConsumesAfterDeciding"
    /\ ~Answering
    /\ \E i \in NextHops :
          /\ path[i].id \in our_ids \/ Fault = "RepeatsAnyHop"
          /\ path' = CASE Fault = "ClearsH" /\ i > 1 ->
                            [path EXCEPT ![i].h = TRUE, ![1].h = FALSE]
                       [] Fault = "RewritesTheHop" ->
                            [path EXCEPT ![i] = [id |-> dst, h |-> TRUE]]
                       [] OTHER -> [path EXCEPT ![i].h = TRUE]
          /\ last_hop' = IF Fault = "FirstHopPort" /\ last_hop # NoHop
                         THEN last_hop
                         ELSE path[i].id
    /\ UNCHANGED <<given, done, delivered, sent_on, taken>>

\* The next unrepeated hop is NOT ours (or no unrepeated hops), or
\* the input port does not repeat the frame, or the switch answers it.
\* Finalize: decide retransmit vs deliver.
CannotConsumeMore ==
    \/ ~Repeats
    \/ FirstUnrepeated = 0
    \/ FirstUnrepeated > 0 /\ path[FirstUnrepeated].id \notin our_ids
    \/ Answering

Finalize ==
    /\ ~done
    /\ CannotConsumeMore \/ Fault \in {"StopsEarly", "ConsumesAfterDeciding"}
    /\ done' = TRUE
    /\ delivered' = IF Fault = "DeliversIncomplete" THEN Answers ELSE ForUs
    /\ sent_on' = IF /\ last_hop # NoHop
                     /\ ~ForUs \/ Fault = "SendsWhenForUs"
                     /\ ~Answering
                  THEN RepeatsTo(last_hop)
                  ELSE NoPort
    /\ taken' = Answering
    /\ UNCHANGED <<given, path, last_hop>>

Next == ConsumeHop \/ Finalize

\* ================================================================
\* Safety invariants
\* ================================================================

\* Once decided, every hop of ours next in line was repeated when the
\* input port repeats the frame: a frame is not sent on, or taken,
\* with one of our hops still ahead of it.
ConsumesTheWholeRun ==
    done => CannotConsumeMore

\* A hop is repeated only when the input port's setting repeats a
\* frame of this kind.
RepeatedAsThePortAllows ==
    Repeated # {} => Repeats

\* A frame is delivered exactly when it is for us and every hop has
\* repeated it.
DeliveredExactly ==
    done => (delivered <=> ForUs)

\* A frame is retransmitted exactly when this station repeated a hop of
\* it, so it goes out with more H bits than it arrived with, and it is
\* neither for us here nor taken as a user's link.
RetransmittedExactly ==
    done => ((sent_on # NoPort) <=> (Repeated # {} /\ ~ForUs /\ ~taken))

\* A ROSE switch takes a frame as a user's link exactly when its own hop
\* is next with an address after it, whatever the input port's digipeat
\* setting.
TakenExactly ==
    done => (taken <=> UserAccess)

\* A retransmission leaves by the input port's digipeat-to, else by the
\* port of the last hop repeated, the station that transmits it.
SentByTheLastHop ==
    sent_on # NoPort => sent_on = RepeatsTo(path[LastRepeated].id)

SafetyInvariant ==
    /\ ConsumesTheWholeRun
    /\ RepeatedAsThePortAllows
    /\ DeliveredExactly
    /\ RetransmittedExactly
    /\ SentByTheLastHop
    /\ TakenExactly

\* ================================================================
\* Action properties
\* ================================================================

\* H-bits are monotonic: once set, never cleared.
HBitsAreNeverCleared ==
    [][\A i \in 1..Len(path) : path[i].h => path'[i].h]_vars

\* 3.12.4: a station repeats only a hop addressed to it.
OnlyOurHopsAreRepeated ==
    [][\A i \in 1..Len(path) : NewlySet(i) => path[i].id \in our_ids]_vars

\* 3.12.4: a hop is repeated only when every hop before it has been.
HopsAreRepeatedInOrder ==
    [][\A i \in 1..Len(path) : NewlySet(i) => \A j \in 1..i - 1 : path[j].h]_vars

\* 3.12.5: a repeater changes nothing in the addresses but H bits.
OnlyHBitsChange ==
    [][/\ Len(path') = Len(path)
       /\ \A i \in 1..Len(path) : path'[i].id = path[i].id]_vars

\* Once done, the decision is final.
DecisionIsFinal ==
    [][done => UNCHANGED vars]_vars

\* W2VY: a ROSE switch never repeats its own hop toward an address; it
\* answers the link instead.
HopsBeforeAnAddressAreNotRepeated ==
    [][\A i \in 1..Len(path) : NewlySet(i) => ~(rose /\ AddressFollows(i))]_vars

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
