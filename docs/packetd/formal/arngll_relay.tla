\* SPDX-License-Identifier: ISC
---- MODULE arngll_relay ----
\* One ARNGLL send through a relay that asks for an Ack: which station sends the
\* frame on, which one acknowledges it, and what the source and the relay may
\* conclude from an Ack.
\*
\* Matches packetd/protocol/src/arngll/relay.rs (relay, generate_ack, Awaiting),
\* route_arngll and relay_arngll in packetd/src/switch.rs, and
\* packetd/src/arngll.rs (send, relay).  arngll_ack.tla has the time that a try
\* waits, so a try here may be given up at any time.
\*
\* A frame names one relay station and has a direction bit, which is clear on
\* the way to the relay and set once the relay has sent it on.  All the stations
\* share a channel: the source may hear the relay, the relay may hear its own
\* transmission, another station that relays for others hears everything (a
\* bystander), and the station the frame is for may hear the source as well as
\* the relay.
\*
\* The relay sends the frame on with the Ack bit as the source set it, and sends
\* no Ack of its own.  The station the frame is for acknowledges what the relay
\* sent.  The relay awaits that Ack and tries again without it, as it would for a
\* frame of its own, and repeats the Ack when it comes.  The specification has
\* neither the relay's retry nor the repeated Ack, and does not forbid them.
\*
\* An Ack names its sender and has the checksum of the octets that it answers.
\* The relay changes nothing but the direction bit, so the source knows what the
\* relay will send, and awaits the station's Ack of that.  Each of the relay's
\* tries has the same octets, secured or not.  Each of the source's tries is sealed
\* again on a secured port, with another counter.
\*
\* Properties:
\*
\*   Arrives      a send is reported delivered only if the station it was for
\*                has the frame.
\*   HopTold      a relay that stops because of an Ack is right that the
\*                station has the frame.
\*   RelayedOnce  a try is taken to be sent on at most once.
\*   Once         the station the frame is for hands it to its client at most
\*                once.
\*
\* Once does not hold where the source goes again.  Its second try is a new frame
\* to the relay and to the station, and is sent on again and handed over again
\* (.543).  Where only the relay goes again, Once holds if the frame is Secured:
\* the station knows the counter, acknowledges the frame again and does not hand
\* it over.  An unsecured frame has nothing by which the station could know it.
\*
\* Another frame of the source's to the same station may be on its way through the
\* relay at the same time (OtherSentOn), and is acknowledged too.
\*
\* Left out: security, but for a frame that is known by its counter, of which
\* arngll_relayed.tla has the rest; and the bound on the frames that wait for an
\* Ack, beyond which a frame goes once.
\*
\* Each constant named for a rule is TRUE where the rule is kept, and a
\* configuration with it FALSE shows the property that fails:
\*
\*   RelayIsSilent    the relay does not acknowledge the frame on its way to it
\*                    (.542)
\*   OwnName          a station acknowledges in its own name (.542)
\*   AwaitsRelayed    the source takes no Ack of the octets that it sent itself
\*                    (.542)
\*   NamesStation     the source and the relay take an Ack only from the station
\*                    the frame is for
\*   NamesFrame       the source takes only an Ack that has the checksum of its
\*                    own frame
\*   OnlyFromRelay    the station takes a frame that names a relay only from the
\*                    relay (.543)
\*   ChecksDirection  a frame that has been relayed is not relayed again
\*   ChecksName       only the relay that the frame names sends it on
\*
\* AwaitsRelayed and NamesStation each protect the source from a relay that
\* breaks RelayIsSilent, so the configurations for that turn off more than one.
\*
\* The numbers are those of issues under urf-knn.68.

EXTENDS Integers

CONSTANTS
    MaxTries,       \* the source's
    RelayTries,     \* the relay's, for each try that it hears
    HearsStation,   \* the source can hear the station's own Ack, and not only
                    \* the relay's repetition of it
    Secured,
    RelayIsSilent,
    OwnName,
    AwaitsRelayed,
    NamesStation,
    NamesFrame,
    OnlyFromRelay,
    ChecksDirection,
    ChecksName

Tries == 1 .. MaxTries

ASSUME /\ {MaxTries, RelayTries} \subseteq Nat \ {0}
       /\ {HearsStation, Secured, RelayIsSilent, OwnName, AwaitsRelayed,
           NamesStation, NamesFrame, OnlyFromRelay, ChecksDirection,
           ChecksName} \subseteq BOOLEAN

VARIABLES
    send,       \* "waiting", "delivered" or "failed"
    tries,
    onward,     \* times that some station took each try to send it on
    hop,        \* the relay's hop, for each try of the source's
    relayed,    \* transmissions on that hop
    took,       \* tries that the station has handed over
    handed,     \* times the station handed the frame to its client
    otherSent,  \* the source's other frame has been sent on
    acks,       \* every Ack that the station has sent
    repeated    \* every Ack that the relay has sent
                \* Any Ack may be heard late or never.

vars == <<send, tries, onward, hop, relayed, took, handed, otherSent, acks,
          repeated>>

\* What a checksum is of: a try as the source sent it, the same try as the relay
\* sends it on, or the other frame.
SentAs(t) == [of |-> "source", try |-> t]
RelayedAs(t) == [of |-> "relay", try |-> t]
Other == [of |-> "other", try |-> 0]

Sums ==
    {SentAs(t) : t \in Tries}
    \cup {RelayedAs(t) : t \in Tries}
    \cup {Other}
Ack == [sum : Sums, name : {"relay", "station"}]

\* The count of stations that send a try on stops at one more than is right.
Most == 2

TypeOK ==
    /\ send \in {"waiting", "delivered", "failed"}
    /\ tries \in 0 .. MaxTries
    /\ onward \in [Tries -> 0 .. Most]
    /\ hop \in [Tries -> {"idle", "waiting", "delivered", "failed"}]
    /\ relayed \in [Tries -> 0 .. RelayTries]
    /\ took \subseteq Tries
    /\ handed \in 0 .. MaxTries * (RelayTries + 1)
    /\ otherSent \in BOOLEAN
    /\ acks \subseteq Ack
    /\ repeated \subseteq Ack

Init ==
    /\ send = "waiting"
    /\ tries = 0
    /\ onward = [t \in Tries |-> 0]
    /\ hop = [t \in Tries |-> "idle"]
    /\ relayed = [t \in Tries |-> 0]
    /\ took = {}
    /\ handed = 0
    /\ otherSent = FALSE
    /\ acks = {}
    /\ repeated = {}

One(b) == IF b THEN 1 ELSE 0

\* The station takes try t, or only acknowledges it because it knows the counter.
Takes(t, hears) ==
    /\ took' = took \cup (IF hears THEN {t} ELSE {})
    /\ handed' = handed + One(hears /\ ~(Secured /\ t \in took))

StationsAck(sum) == [sum |-> sum, name |-> "station"]
RelaysAck(sum) ==
    [sum |-> sum, name |-> IF OwnName THEN "relay" ELSE "station"]

----
\* The source puts a try on the air, and each of the others hears it or not.
Transmit ==
    /\ send = "waiting"
    /\ tries < MaxTries
    /\ tries' = tries + 1
    /\ \E relay, bystander, station \in BOOLEAN :
        /\ station => ~OnlyFromRelay
        /\ bystander => ~ChecksName
        /\ onward' = [onward EXCEPT ![tries + 1] = One(relay) + One(bystander)]
        /\ hop' = [hop EXCEPT ![tries + 1] =
                    IF relay \/ bystander THEN "waiting" ELSE "idle"]
        /\ Takes(tries + 1, station)
        /\ acks' = acks \cup
            (IF station THEN {StationsAck(SentAs(tries + 1))} ELSE {})
        /\ repeated' = repeated \cup
            (IF relay /\ ~RelayIsSilent THEN {RelaysAck(SentAs(tries + 1))}
             ELSE {})
    /\ UNCHANGED <<send, relayed, otherSent>>

\* The relay puts a frame on the air with the direction bit set, for the first
\* time or again.  The station hears it or not, and the relay may hear itself.
Relay(t) ==
    /\ hop[t] = "waiting"
    /\ relayed[t] < RelayTries
    /\ relayed' = [relayed EXCEPT ![t] = @ + 1]
    /\ \E station, echo \in BOOLEAN :
        /\ echo => ~ChecksDirection /\ onward[t] < Most
        /\ onward' = [onward EXCEPT ![t] = @ + One(echo)]
        /\ Takes(t, station)
        /\ acks' = acks \cup
            (IF station THEN {StationsAck(RelayedAs(t))} ELSE {})
    /\ UNCHANGED <<send, tries, hop, otherSent, repeated>>

\* The relay sends the source's other frame on, which the station takes and
\* acknowledges.
OtherSentOn ==
    /\ ~otherSent
    /\ otherSent' = TRUE
    /\ acks' = acks \cup {StationsAck(Other)}
    /\ UNCHANGED <<send, tries, onward, hop, relayed, took, handed, repeated>>

\* The relay hears the Ack of what it sent, and repeats it.
RelayHearsAck(t, a) ==
    /\ hop[t] = "waiting"
    /\ relayed[t] > 0
    /\ a.sum = RelayedAs(t)
    /\ NamesStation => a.name = "station"
    /\ hop' = [hop EXCEPT ![t] = "delivered"]
    /\ repeated' = repeated \cup {a}
    /\ UNCHANGED <<send, tries, onward, relayed, took, handed, otherSent, acks>>

AckHeard(a) ==
    /\ send = "waiting"
    /\ tries > 0
    /\ \/ a.sum = RelayedAs(tries)
       \/ ~AwaitsRelayed /\ a.sum = SentAs(tries)
       \/ ~NamesFrame
    /\ NamesStation => a.name = "station"
    /\ send' = "delivered"
    /\ UNCHANGED <<tries, onward, hop, relayed, took, handed, otherSent, acks,
                   repeated>>

GiveUp ==
    /\ send = "waiting"
    /\ tries = MaxTries
    /\ send' = "failed"
    /\ UNCHANGED <<tries, onward, hop, relayed, took, handed, otherSent, acks,
                   repeated>>

\* The relay drops the frame, and nobody is told.
RelayGivesUp(t) ==
    /\ hop[t] = "waiting"
    /\ relayed[t] = RelayTries
    /\ hop' = [hop EXCEPT ![t] = "failed"]
    /\ UNCHANGED <<send, tries, onward, relayed, took, handed, otherSent, acks,
                   repeated>>

Next ==
    \/ Transmit
    \/ \E t \in Tries :
        \/ Relay(t)
        \/ RelayGivesUp(t)
        \/ \E a \in acks : RelayHearsAck(t, a)
    \/ OtherSentOn
    \/ \E a \in repeated \cup (IF HearsStation THEN acks ELSE {}) : AckHeard(a)
    \/ GiveUp

Spec == Init /\ [][Next]_vars

----
Arrives == send = "delivered" => handed > 0

HopTold == \A t \in Tries : hop[t] = "delivered" => handed > 0

RelayedOnce == \A t \in Tries : onward[t] <= 1

Once == handed <= 1

\* Not a rule.  It fails where the source can learn that its frame arrived.
NeverTold == send # "delivered"

====
