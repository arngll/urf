\* SPDX-License-Identifier: ISC
---- MODULE arngll_relay ----
\* One ARNGLL send through a relay: which station sends the frame on, which
\* stations acknowledge it, and what the sender may conclude from an Ack.
\*
\* Matches packetd/protocol/src/arngll/relay.rs (relay, acknowledger,
\* generate_ack), route_arngll and relay_and_acknowledge in
\* packetd/src/switch.rs, and packetd/src/arngll.rs (send).  arngll_ack.tla has
\* the time that a try waits, so a try here may be given up at any time.
\*
\* A frame names one relay station and has a direction bit, which is clear on
\* the way to the relay and set once the relay has sent it on.  The two are
\* different octets, so an Ack of one is not an Ack of the other.  All the
\* stations share a channel: the relay may hear its own transmission, another
\* station that relays for others hears everything (a bystander), and the
\* station the frame is for may hear the sender as well as the relay.
\*
\* Properties:
\*
\*   Told         a sender that takes an Ack for the answer of one station is
\*                right that that station has the frame.
\*   RelayedOnce  a try is sent on at most once.
\*   Once         the station the frame is for hands it to its client at most
\*                once.
\*   Arrives      a send is reported delivered only if the station it was for
\*                has the frame.
\*
\* The model follows the specification where it says that an Ack has "the
\* address of the sender of the acknowledgement": the relay acknowledges in its
\* own name, and the sender awaits the relay's Ack.  packetd acknowledges in
\* another station's name on both hops (.542), which is OwnName FALSE.
\*
\* The specification does not say who tries again when the relay's transmission
\* is lost.  packetd's relay sends the frame on once and awaits nothing, and
\* that is what the model does.  Arrives therefore does not hold in either
\* reading, since an Ack answers for one hop.  Nor does it say what the station
\* does with a frame that is still on its way to the relay.  packetd leaves it to
\* the relay and takes only what the relay sends on (.543).  Once then holds for
\* one try.  It does not hold for more, because a frame has no number by which the
\* station could tell a second try from a second frame.
\*
\* Left out: security, which has the relay open and seal the frame again; and
\* the relay's Ack and the station's colliding, which loses both.
\*
\* Each constant named for a rule is TRUE where the rule is kept, and a
\* configuration with it FALSE shows the property that fails:
\*
\*   OwnName          a station acknowledges in its own name (.542)
\*   NamesStation     the sender takes an Ack only from the station it awaits
\*   OnlyFromRelay    the station takes a frame that names a relay only from the
\*                    relay (.543)
\*   ChecksDirection  a frame that has been relayed is not relayed again
\*   ChecksName       only the relay that the frame names sends it on
\*
\* The numbers are those of issues under urf-knn.68.

EXTENDS Integers

CONSTANTS
    MaxTries,
    HearsDirect,    \* the station the frame is for can hear the sender
    OwnName,
    NamesStation,
    OnlyFromRelay,
    ChecksDirection,
    ChecksName

Tries == 1 .. MaxTries

ASSUME /\ MaxTries \in Nat \ {0}
       /\ {HearsDirect, OwnName, NamesStation, OnlyFromRelay,
           ChecksDirection, ChecksName} \subseteq BOOLEAN

VARIABLES
    send,       \* "waiting", "delivered" or "failed"
    tries,
    relayHas,   \* the relay has heard the frame
    due,        \* copies of each try that some station has still to send on
    relayed,    \* copies of each try that were sent on
    handed,     \* times the station handed the frame to its client
    acks        \* every Ack sent, any of which may be heard late or never

vars == <<send, tries, relayHas, due, relayed, handed, acks>>

Ack == [try : Tries, way : {"in", "out"}, name : {"relay", "station"}]

\* The count of copies stops at one more than is right.
Most == 2

TypeOK ==
    /\ send \in {"waiting", "delivered", "failed"}
    /\ tries \in 0 .. MaxTries
    /\ relayHas \in BOOLEAN
    /\ due \in [Tries -> 0 .. Most]
    /\ relayed \in [Tries -> 0 .. Most]
    /\ handed \in 0 .. 2 * MaxTries * Most
    /\ acks \subseteq Ack

Init ==
    /\ send = "waiting"
    /\ tries = 0
    /\ relayHas = FALSE
    /\ due = [t \in Tries |-> 0]
    /\ relayed = [t \in Tries |-> 0]
    /\ handed = 0
    /\ acks = {}

One(b) == IF b THEN 1 ELSE 0

\* The names that the two stations acknowledge in.  Without OwnName the
\* station's name is on the Ack of a frame on its way to the relay, whoever
\* sends it, and the relay's name is on the Ack of a relayed one.
RelaysAck(t) ==
    [try |-> t, way |-> "in", name |-> IF OwnName THEN "relay" ELSE "station"]
StationsAck(t, way) ==
    [try |-> t, way |-> way,
     name |-> IF OwnName \/ way = "in" THEN "station" ELSE "relay"]

----
\* The sender puts a try on the air, and each of the others hears it or not.
Transmit ==
    /\ send = "waiting"
    /\ tries < MaxTries
    /\ tries' = tries + 1
    /\ \E relay, bystander, station \in BOOLEAN :
        /\ station => HearsDirect /\ ~OnlyFromRelay
        /\ bystander => ~ChecksName
        /\ relayHas' = (relayHas \/ relay)
        /\ due' = [due EXCEPT ![tries + 1] = One(relay) + One(bystander)]
        /\ handed' = handed + One(station)
        /\ acks' = acks
            \cup (IF relay THEN {RelaysAck(tries + 1)} ELSE {})
            \cup (IF station THEN {StationsAck(tries + 1, "in")} ELSE {})
    /\ UNCHANGED <<send, relayed>>

\* A frame is sent on, with the direction bit set.  The relay may hear itself.
Relay(t) ==
    /\ due[t] > 0
    /\ relayed[t] < Most
    /\ relayed' = [relayed EXCEPT ![t] = @ + 1]
    /\ \E station, echo \in BOOLEAN :
        /\ echo => ~ChecksDirection
        /\ due' = [due EXCEPT ![t] = @ - 1 + One(echo)]
        /\ handed' = handed + One(station)
        /\ acks' = acks \cup (IF station THEN {StationsAck(t, "out")} ELSE {})
    /\ UNCHANGED <<send, tries, relayHas>>

\* The station whose Ack the sender awaits, and that it then says has the
\* frame.
Awaited == IF OwnName THEN "relay" ELSE "station"

\* Only an Ack of the frame as the sender sent it has the checksum the sender
\* awaits.
AckHeard(a) ==
    /\ send = "waiting"
    /\ a.try = tries
    /\ a.way = "in"
    /\ NamesStation => a.name = Awaited
    /\ send' = "delivered"
    /\ UNCHANGED <<tries, relayHas, due, relayed, handed, acks>>

GiveUp ==
    /\ send = "waiting"
    /\ tries = MaxTries
    /\ send' = "failed"
    /\ UNCHANGED <<tries, relayHas, due, relayed, handed, acks>>

Next ==
    \/ Transmit
    \/ \E t \in Tries : Relay(t)
    \/ \E a \in acks : AckHeard(a)
    \/ GiveUp

Spec == Init /\ [][Next]_vars

----
Told ==
    send = "delivered" => IF Awaited = "relay" THEN relayHas ELSE handed > 0

RelayedOnce == \A t \in Tries : relayed[t] <= 1

Once == handed <= 1

Arrives == send = "delivered" => handed > 0

====
