\* SPDX-License-Identifier: ISC
---- MODULE arngll_ack ----
\* An ARNGLL send that asks for an acknowledgment: its tries, the time each
\* one waits, and the Ack that ends it.
\*
\* Matches packetd/src/arngll.rs (send, elapse_clear), packetd/src/acks.rs
\* (Awaited), packetd/src/busy.rs (Clock), packetd/protocol/src/arngll/retry.rs
\* and the acknowledgment that take_arngll sends in
\* packetd/src/switch.rs.  arngll_relay.tla has the path through a relay, and
\* arngll_counter.tla the frame counters of a secured port.
\*
\* One station sends to another on one channel, and several sends may be under
\* way at once.  A frame waits at the modem of the station that sends it (out
\* for the sender's frames, answers for the other station's Acks) until the
\* channel is clear, and is then on the air for as long as it takes.  A third
\* station's carrier may take the channel in between.
\*
\* An Ack has no room for anything but the address of the station that sends it
\* and the checksum of the frame it answers.  The model writes the checksum as
\* the octets it was made from.  A secured frame is sealed anew for each try,
\* so no two tries have the same octets; an unsecured one goes again as it was.
\*
\* Time passes in ticks.  The first frame at a modem waits at most Delay ticks
\* of clear channel, however often the channel is taken in between.  Several Acks
\* may wait at the other station's modem, one behind another, and Timeout has to
\* be longer than all of them wait together.  How long a real frame waits
\* depends on the modem's settings, and the specification leaves the timing open
\* ("Exact timing requirements are TBD").
\*
\* Properties:
\*
\*   Delivered     a send is reported delivered only if the other station took
\*                 a frame of that send.
\*   WholeTimeout  a try is given up only after the channel was clear for the
\*                 whole timeout, and a send fails only at its last try.
\*   NoneComing    a try is not given up while its frame is still to go out or
\*                 its Ack is still to come.
\*   Once          the other station's client is handed a send at most once.
\*   OnePerAck     no more sends are reported delivered than Acks were heard.
\*   Ends          every send is reported delivered or failed in the end.
\*
\* The specification asks for a retry mechanism and gives neither the number
\* of tries nor the timeout, so WholeTimeout, NoneComing and Ends are the rules
\* of ax25-netrom-architecture.md.  It says nothing of a frame that is heard
\* twice either.  The other station here does as packetd does, which is to
\* acknowledge and hand over every frame it hears.  Once therefore holds only
\* where no Ack is lost.
\*
\* Left out: two frames of different octets with the same checksum, which
\* 16 bits allow; frames that collide, which are lost as any other may be; a
\* send that asks for no acknowledgment, which goes once; and a frame that the
\* station acknowledges and has no client for.
\*
\* Each constant named for a rule is TRUE where the rule is kept, and a
\* configuration with it FALSE shows the property that fails:
\*
\*   ClockStops   the timeout does not run while the channel is busy or the
\*                modem has a frame of the sender's (.531)
\*   NamesFrame   an Ack ends only a send whose try has the Ack's checksum
\*   OneSender    an Ack ends one send, the one whose try has awaited it
\*                longest (.550)
\*
\* The others say what the channel does and what is sent.  With LosesAcks TRUE
\* a frame is handed over twice (.543), with SameOctets TRUE and Sealed FALSE
\* one send is taken for another, and with CarrierEnds FALSE a send waits for
\* ever.  An Ack has nothing in it that tells two sends of the same octets
\* apart, so OneSender only keeps one Ack from ending both.
\*
\* The numbers are those of issues under urf-knn.68.

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    MaxSends,
    MaxTries,       \* one more than the port's `retries`
    Timeout,        \* ticks of clear channel that a try waits for its Ack
    Delay,          \* ticks a frame waits at the modem on a clear channel
    MaxCarriers,    \* times a third station takes the channel
    Sealed,         \* the port is secured
    SameOctets,     \* the clients send the same octets each time
    LosesFrames,
    LosesAcks,
    CarrierEnds,
    ClockStops,
    NamesFrame,
    OneSender

Sends == 1 .. MaxSends
Tries == 1 .. MaxTries

ASSUME /\ {MaxSends, MaxTries, Timeout} \subseteq Nat \ {0}
       /\ {Delay, MaxCarriers} \subseteq Nat
       /\ {Sealed, SameOctets, LosesFrames, LosesAcks, CarrierEnds,
           ClockStops, NamesFrame, OneSender} \subseteq BOOLEAN

VARIABLES
    send,       \* "idle", "waiting", "delivered" or "failed"
    tries,      \* the try that each send is on
    clock,      \* ticks the sender has counted since the try was handed over
    clear,      \* ticks of them in which the channel was clear
    out,        \* the sender's frames that its modem has not answered
    answers,    \* the Acks that the other station's modem has
    air,        \* "none", "frame", "ack" or "carrier": what is on the channel
    waited,     \* ticks of clear channel that the first frame at each modem has
                \* waited
    handed,     \* times the other station handed each send to its client
    carriers,
    awaiting,   \* the sends that wait, in the order their tries were handed over
    heard       \* Acks the sender has heard

vars == <<send, tries, clock, clear, out, answers, air, waited, handed, carriers,
          awaiting, heard>>

\* A frame is a send and the try it is.
Frames == Sends \X Tries

\* The octets of a frame, which are all that its checksum depends on.
Octets(f) ==
    IF Sealed THEN f
    ELSE IF SameOctets THEN <<1, 0>>
    ELSE <<f[1], 0>>

In(q) == {q[i] : i \in DOMAIN q}

Modems == {"sender", "station"}

TypeOK ==
    /\ send \in [Sends -> {"idle", "waiting", "delivered", "failed"}]
    /\ tries \in [Sends -> 0 .. MaxTries]
    /\ clock \in [Sends -> 0 .. Timeout]
    /\ clear \in [Sends -> 0 .. Timeout]
    /\ In(out) \subseteq Frames
    /\ In(answers) \subseteq {Octets(f) : f \in Frames}
    /\ air \in {"none", "frame", "ack", "carrier"}
    /\ waited \in [Modems -> 0 .. Delay]
    /\ handed \in [Sends -> 0 .. MaxTries]
    /\ carriers \in 0 .. MaxCarriers
    /\ In(awaiting) \subseteq Sends
    /\ heard \in 0 .. MaxSends * MaxTries

Init ==
    /\ send = [s \in Sends |-> "idle"]
    /\ tries = [s \in Sends |-> 0]
    /\ clock = [s \in Sends |-> 0]
    /\ clear = [s \in Sends |-> 0]
    /\ out = <<>>
    /\ answers = <<>>
    /\ air = "none"
    /\ waited = [m \in Modems |-> 0]
    /\ handed = [s \in Sends |-> 0]
    /\ carriers = 0
    /\ awaiting = <<>>
    /\ heard = 0

----
\* The sender.

Without(q, gone) == SelectSeq(q, LAMBDA s : s \notin gone)

\* A try is handed to the modem, and its time starts.  The send waits behind
\* every try that is still awaited.
Transmits(s) ==
    /\ awaiting' = Append(Without(awaiting, {s}), s)
    /\ tries' = [tries EXCEPT ![s] = @ + 1]
    /\ out' = Append(out, <<s, tries[s] + 1>>)
    /\ clock' = [clock EXCEPT ![s] = 0]
    /\ clear' = [clear EXCEPT ![s] = 0]

Begin(s) ==
    /\ send[s] = "idle"
    /\ send' = [send EXCEPT ![s] = "waiting"]
    /\ Transmits(s)
    /\ UNCHANGED <<answers, air, waited, handed, carriers, heard>>

Expire(s) ==
    /\ send[s] = "waiting"
    /\ clock[s] = Timeout
    /\ IF tries[s] < MaxTries
       THEN Transmits(s) /\ UNCHANGED send
       ELSE /\ send' = [send EXCEPT ![s] = "failed"]
            /\ awaiting' = Without(awaiting, {s})
            /\ UNCHANGED <<tries, clock, clear, out>>
    /\ UNCHANGED <<answers, air, waited, handed, carriers, heard>>

\* An Ack of an earlier try of a secured send answers octets that nobody
\* waits for any more, and ends nothing.
Answers(ack, s) ==
    /\ send[s] = "waiting"
    /\ NamesFrame => ack = Octets(<<s, tries[s]>>)

\* The sends that an Ack ends: of those that await it, the one whose try has
\* waited longest, as acks::Awaited has it.
Ended(ack) ==
    LET those == SelectSeq(awaiting, LAMBDA s : Answers(ack, s))
    IN  IF ~OneSender THEN In(those)
        ELSE IF those = <<>> THEN {} ELSE {Head(those)}

----
\* The channel.

StartFrame ==
    /\ air = "none"
    /\ out # <<>>
    /\ air' = "frame"
    /\ waited' = [waited EXCEPT !["sender"] = 0]
    /\ UNCHANGED <<send, tries, clock, clear, out, answers, handed, carriers, awaiting, heard>>

StartAck ==
    /\ air = "none"
    /\ answers # <<>>
    /\ air' = "ack"
    /\ waited' = [waited EXCEPT !["station"] = 0]
    /\ UNCHANGED <<send, tries, clock, clear, out, answers, handed, carriers, awaiting, heard>>

StartCarrier ==
    /\ air = "none"
    /\ carriers < MaxCarriers
    /\ air' = "carrier"
    /\ carriers' = carriers + 1
    /\ UNCHANGED <<send, tries, clock, clear, out, answers, waited, handed, awaiting, heard>>

\* The other station acknowledges a frame at once, and hands it to its client.
FrameHeard ==
    /\ air = "frame"
    /\ air' = "none"
    /\ out' = Tail(out)
    /\ handed' = [handed EXCEPT ![Head(out)[1]] = @ + 1]
    /\ answers' = Append(answers, Octets(Head(out)))
    /\ UNCHANGED <<send, tries, clock, clear, waited, carriers, awaiting, heard>>

FrameLost ==
    /\ LosesFrames
    /\ air = "frame"
    /\ air' = "none"
    /\ out' = Tail(out)
    /\ UNCHANGED <<send, tries, clock, clear, answers, waited, handed, carriers, awaiting, heard>>

AckHeard ==
    /\ air = "ack"
    /\ air' = "none"
    /\ answers' = Tail(answers)
    /\ send' = [s \in Sends |->
                    IF s \in Ended(Head(answers)) THEN "delivered" ELSE send[s]]
    /\ awaiting' = Without(awaiting, Ended(Head(answers)))
    /\ heard' = heard + 1
    /\ UNCHANGED <<tries, clock, clear, out, waited, handed, carriers>>

AckLost ==
    /\ LosesAcks
    /\ air = "ack"
    /\ air' = "none"
    /\ answers' = Tail(answers)
    /\ UNCHANGED <<send, tries, clock, clear, out, waited, handed, carriers, awaiting, heard>>

CarrierStops ==
    /\ CarrierEnds
    /\ air = "carrier"
    /\ air' = "none"
    /\ UNCHANGED <<send, tries, clock, clear, out, answers, waited, handed, carriers, awaiting, heard>>

----
\* Time.

\* What the port's busy clock counts: anything on the channel, and a frame that
\* the modem has not answered, which may be waiting for the channel to clear.
Busy == air # "none" \/ out # <<>>

\* The modems that have a frame the channel is clear for.
Waiting ==
    {m \in Modems :
        /\ air = "none"
        /\ IF m = "sender" THEN out # <<>> ELSE answers # <<>>}

Later(ticks, runs) ==
    [s \in Sends |->
        IF runs /\ send[s] = "waiting" /\ ticks[s] < Timeout
        THEN ticks[s] + 1 ELSE ticks[s]]

Tick ==
    /\ \A m \in Waiting : waited[m] < Delay
    /\ waited' = [m \in Modems |-> IF m \in Waiting THEN waited[m] + 1 ELSE waited[m]]
    /\ clock' = Later(clock, ClockStops => ~Busy)
    /\ clear' = Later(clear, ~Busy)
    /\ UNCHANGED <<send, tries, out, answers, air, handed, carriers, awaiting, heard>>

Next ==
    \/ \E s \in Sends : Begin(s) \/ Expire(s)
    \/ StartFrame \/ StartAck \/ StartCarrier
    \/ FrameHeard \/ FrameLost \/ AckHeard \/ AckLost \/ CarrierStops
    \/ Tick

\* Time passes, and what is on the channel ends.  Nothing has to be heard.
Fairness ==
    /\ \A s \in Sends : WF_vars(Expire(s))
    /\ WF_vars(StartFrame \/ StartAck)
    /\ WF_vars(FrameHeard \/ FrameLost)
    /\ WF_vars(AckHeard \/ AckLost)
    /\ WF_vars(CarrierStops)
    /\ WF_vars(Tick)

Spec == Init /\ [][Next]_vars /\ Fairness

----
Delivered == \A s \in Sends : send[s] = "delivered" => handed[s] > 0

Once == \A s \in Sends : handed[s] <= 1

OnePerAck == Cardinality({s \in Sends : send[s] = "delivered"}) <= heard

GivesUp(s) ==
    /\ send[s] = "waiting"
    /\ tries'[s] # tries[s] \/ send'[s] = "failed"

WholeTimeout ==
    [][\A s \in Sends :
        GivesUp(s) => /\ clear[s] = Timeout
                      /\ send'[s] = "failed" => tries[s] = MaxTries]_vars

NoneComing ==
    [][\A s \in Sends :
        GivesUp(s) => /\ <<s, tries[s]>> \notin In(out)
                      /\ Octets(<<s, tries[s]>>) \notin In(answers)]_vars

Ends == \A s \in Sends : send[s] = "waiting" ~> send[s] \in {"delivered", "failed"}

====
