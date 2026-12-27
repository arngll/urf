---- MODULE netrom_ends ----
\* A NET/ROM circuit with both of its ends, over a network that loses
\* frames and delivers them in any order.
\*
\* Matches packetd/protocol/src/netrom/transport.rs: Circuit::on_frame, accept,
\* refuse, send, disconnect, t1_expired, idle_expired, pump, and
\* Circuits::on_frame, requested, on_reset and stray, which answer a
\* frame for a circuit that is not there.
\*
\* What is checked:
\*
\*   - Ends, a liveness property.  Once either program has said goodbye,
\*     neither end keeps a circuit.
\*   - NoneGivenUp, a safety property.  No end runs out its retries.  The
\*     network loses fewer frames than N2, so an end that runs out has a
\*     far end that heard it and did not answer.
\*
\* netrom_circuit.tla has one end of the circuit against a far end that
\* may do anything, and checks safety only: the window, the wrap of the
\* sequence numbers, NAK, choke, T1 and T2, and what is owed at a goodbye.
\* It cannot tell whether two ends that both follow the protocol ever
\* finish.  This module leaves those matters to it:
\*
\*   - A sequence number is a natural number here, and is not cut to
\*     eight bits.
\*   - T2 is zero: each information frame is acknowledged at once.
\*   - A frame ahead of V(R) is kept and answered with a plain
\*     acknowledgment, not a NAK, so T1 recovers a lost frame.
\*   - Nobody chokes the other, and the program always has room.
\*   - Circuit::abort, which sends the disconnect request with data still
\*     owed, is left out.
\*
\* The caller makes one circuit, and does not call again.  The called node
\* may make several, because a copy of the connect request that arrives
\* late cannot be told from a new call.  It holds one at a time, since a
\* request that is not a repeat ends the circuit it finds
\* (Circuits::requested).  A name is a circuit's index and id.  Each node
\* numbers its circuits from one, so a name of one node may be a name of the
\* other as well.
\*
\* Time.  T1 is longer than the round trip, so it runs out only when
\* nothing is on its way and the called program has answered the call.
\* MaxEarly times it runs out too soon, and then a copy of a frame is on
\* its way beside the first.  Both ends' T1 are about as long, so when both
\* run they take turns.  The idle timer is longer than all the tries of T1,
\* so it runs out only when no T1 runs.
\*
\* docs/packetd/netrom1.pdf defines the six frames, and gives no procedure
\* for a frame that names no circuit or that comes in a state that does not
\* expect it.  There the model follows the code:
\*
\*   - A frame that names no circuit is answered with a reset, a connect
\*     acknowledgment with a disconnect request, and a disconnect
\*     acknowledgment or a reset with nothing (Stray).  The reset is not in
\*     netrom1.pdf; netrom_circuit.tla says where it comes from.
\*   - A disconnect request at an end whose connect request is out ends the
\*     circuit, and is answered with a reset (AnswersUnmade).
\*   - A connect acknowledgment from another circuit than the one this end
\*     is connected to is answered as one that names no circuit
\*     (AnswersOtherAck).
\*   - The connect acknowledgment is not repeated by a timer.  If it is lost
\*     and the caller has gone, the called end learns nothing until it
\*     sends, and only its idle timer ends the circuit (Idles).
\*
\* To check: tlc -deadlock -config netrom_ends.cfg netrom_ends

EXTENDS Integers, FiniteSets

CONSTANTS
    Window,             \* frames unacknowledged at once
    MaxWrite,           \* pieces each program writes on a circuit
    MaxRetries,         \* N2
    MaxLoss,            \* frames the network loses
    MaxEarly,           \* times T1 runs out too soon
    Idles,              \* the idle timer runs
    AnswersUnmade,      \* a disconnect request ends a circuit being made
    AnswersOtherAck     \* another circuit's connect acknowledgment is answered

ASSUME /\ {Window, MaxRetries} \subseteq Nat \ {0}
       /\ {MaxWrite, MaxLoss, MaxEarly} \subseteq Nat
       /\ {Idles, AnswersUnmade, AnswersOtherAck} \subseteq BOOLEAN

Ends2 == {"caller", "called"}
Other(e) == IF e = "caller" THEN "called" ELSE "caller"

Unknown == 0

States == {"None", "AwaitingAck", "AwaitingAccept", "Connected", "AwaitingDisconnectAck", "Closed"}

VARIABLES
    end,        \* each end's circuit
    net,        \* the frames on their way
    lost,       \* frames lost so far
    early,      \* times T1 has run out too soon
    last        \* the end whose T1 ran out last

vars == <<end, net, lost, early, last>>

\* A circuit just made: `again` says that a connect request with the far
\* end's name is a repeat, `kept` is what is held ahead of V(R).
Fresh(state, name, remote) ==
    [state |-> state, name |-> name, remote |-> remote, written |-> 0, vs |-> 0, va |-> 0,
     vr |-> 0, kept |-> {}, retries |-> 0, goodbye |-> FALSE, again |-> TRUE, why |-> "none"]

Gone(c, why) ==
    [Fresh("Closed", c.name, Unknown) EXCEPT !.goodbye = c.goodbye, !.why = why]

Live(c) == c.state \notin {"None", "Closed"}

Min(a, b) == IF a < b THEN a ELSE b

----
\* Frames.  `dst` is the name of the circuit at the node it goes to, and
\* `src` a name at the node it comes from.

Frame(e, kind, dst, src, ns, nr) ==
    [to |-> Other(e), kind |-> kind, dst |-> dst, src |-> src, ns |-> ns, nr |-> nr]

Request(e, c) == Frame(e, "connect", Unknown, c.name, 0, 0)
Accepts(e, c) == Frame(e, "connect ack", c.remote, c.name, 0, 0)
Refuses(e, c) == Frame(e, "refusal", c.remote, Unknown, 0, 0)
Info(e, c, ns) == Frame(e, "information", c.remote, Unknown, ns, c.vr)
Ack(e, c) == Frame(e, "ack", c.remote, Unknown, 0, c.vr)
Disconnects(e, dst) == Frame(e, "disconnect", dst, Unknown, 0, 0)
Disconnected(e, c) == Frame(e, "disconnect ack", c.remote, Unknown, 0, 0)
Reset(e, name) == Frame(e, "reset", Unknown, name, 0, 0)

Does(c, out) == [end |-> c, out |-> out]

\* pump(): what the window takes goes out, and then the disconnect request
\* if the goodbye waited only for the last acknowledgment.
Pump(e, c, out) ==
    LET vs == Min(c.written, c.va + Window)
        sent == [c EXCEPT !.vs = vs]
        frames == out \cup {Info(e, c, n) : n \in c.vs .. (vs - 1)}
    IN IF c.goodbye /\ c.va = c.written
       THEN Does([sent EXCEPT !.state = "AwaitingDisconnectAck", !.retries = 0],
                 frames \cup {Disconnects(e, c.remote)})
       ELSE Does(sent, frames)

\* on_ack().
Acknowledged(e, c, nr, out) ==
    LET known == [c EXCEPT !.again = FALSE]
    IN IF nr \notin c.va .. c.vs
       THEN Does(known, out)
       ELSE Pump(e, IF nr > c.va THEN [known EXCEPT !.va = nr, !.retries = 0] ELSE known, out)

RECURSIVE Drain(_, _)
Drain(v, kept) == IF v \in kept THEN Drain(v + 1, kept) ELSE v

\* on_data(), and then what the frame acknowledges.
Received(e, c, f) ==
    LET kept == IF f.ns < c.vr \/ f.ns >= c.vr + Window THEN c.kept ELSE c.kept \cup {f.ns}
        vr == Drain(c.vr, kept)
        taken == [c EXCEPT !.vr = vr, !.kept = {n \in kept : n >= vr}]
    IN Acknowledged(e, taken, f.nr, {Ack(e, taken)})

\* A frame that names no circuit here.
Stray(e, c, f) ==
    CASE f.kind = "connect ack" -> Does(c, {Disconnects(e, f.src)})
      [] f.kind = "disconnect ack" -> Does(c, {})
      [] OTHER -> Does(c, {Reset(e, f.dst)})

\* on_frame() for the circuit that the frame names.
Named(e, c, f) ==
    CASE f.kind = "connect ack" /\ c.state = "AwaitingAck" ->
            Pump(e, [c EXCEPT !.state = "Connected", !.remote = f.src, !.retries = 0], {})
      [] f.kind = "connect ack" /\ c.state # "AwaitingAck" ->
            IF AnswersOtherAck /\ f.src # c.remote THEN Stray(e, c, f) ELSE Does(c, {})
      [] f.kind = "refusal" -> Does(Gone(c, "ended"), {})
      [] f.kind = "information" /\ c.state = "Connected" -> Received(e, c, f)
      [] f.kind = "ack" /\ c.state = "Connected" -> Acknowledged(e, c, f.nr, {})
      [] f.kind = "disconnect" /\ c.state = "AwaitingAck" ->
            IF AnswersUnmade THEN Does(Gone(c, "ended"), {Reset(e, c.name)}) ELSE Does(c, {})
      [] f.kind = "disconnect" /\ c.state # "AwaitingAck" ->
            Does(Gone(c, "ended"), {Disconnected(e, c)})
      [] f.kind = "disconnect ack" /\ c.state \in {"Connected", "AwaitingDisconnectAck"} ->
            Does(Gone(c, "ended"), {})
      [] OTHER -> Does(c, {})

\* Circuits::requested.  The circuit of a request that is a repeat answers
\* it only once it is accepted.
Requested(e, c, f) ==
    IF Live(c) /\ c.remote = f.src /\ c.again
    THEN Does(c, IF c.state = "Connected" THEN {Accepts(e, c)} ELSE {})
    ELSE Does(Fresh("AwaitingAccept", c.name + 1, f.src), {})

\* Circuits::on_reset.  Until the far end has given its name, a reset names
\* this end's.
IsReset(e, c, f) ==
    LET named == IF c.state = "AwaitingAck" THEN c.name ELSE c.remote
    IN Does(IF Live(c) /\ named = f.src THEN Gone(c, "ended") ELSE c, {})

Hears(e, f) ==
    LET c == end[e]
    IN CASE f.kind = "connect" -> Requested(e, c, f)
         [] f.kind = "reset" -> IsReset(e, c, f)
         [] f.kind \notin {"connect", "reset"} ->
                IF Live(c) /\ c.name = f.dst THEN Named(e, c, f) ELSE Stray(e, c, f)

----

Init ==
    LET calling == Fresh("AwaitingAck", 1, Unknown)
    IN /\ end = [e \in Ends2 |->
                    IF e = "caller" THEN calling ELSE Fresh("None", 0, Unknown)]
       /\ net = {Request("caller", calling)}
       /\ lost = 0
       /\ early = 0
       /\ last = "called"

\* `did` is what the circuit at `e` becomes and what it sends.
Step(e, did, left) ==
    /\ end' = [end EXCEPT ![e] = did.end]
    /\ net' = left \cup did.out

\* The network.

Deliver ==
    /\ \E f \in net : Step(f.to, Hears(f.to, f), net \ {f})
    /\ UNCHANGED <<lost, early, last>>

Lose ==
    /\ lost < MaxLoss
    /\ \E f \in net : net' = net \ {f}
    /\ lost' = lost + 1
    /\ UNCHANGED <<end, early, last>>

\* The programs.

Answer ==
    LET c == end["called"]
        up == [c EXCEPT !.state = "Connected"]
    IN /\ c.state = "AwaitingAccept"
       /\ \/ Step("called", Does(up, {Accepts("called", up)}), net)
          \/ Step("called", Does(Gone(c, "ended"), {Refuses("called", c)}), net)
       /\ UNCHANGED <<lost, early, last>>

Write(e) ==
    LET c == end[e]
        more == [c EXCEPT !.written = @ + 1]
    IN /\ c.state \in {"AwaitingAck", "Connected"}
       /\ ~c.goodbye
       /\ c.written < MaxWrite
       /\ Step(e, IF c.state = "Connected" THEN Pump(e, more, {}) ELSE Does(more, {}), net)
       /\ UNCHANGED <<lost, early, last>>

\* disconnect().
Leaves(e, c) ==
    LET leaving == [c EXCEPT !.goodbye = TRUE]
    IN IF c.state = "Connected" THEN Pump(e, leaving, {})
       ELSE IF c.written = 0 THEN Does(Gone(leaving, "ended"), {})
       ELSE Does(leaving, {})

Goodbye(e) ==
    /\ end[e].state \in {"AwaitingAck", "Connected"}
    /\ ~end[e].goodbye
    /\ Step(e, Leaves(e, end[e]), net)
    /\ UNCHANGED <<lost, early, last>>

\* The timers.

T1Runs(c) ==
    \/ c.state \in {"AwaitingAck", "AwaitingDisconnectAck"}
    \/ c.state = "Connected" /\ c.vs > c.va

Quiet == net = {} /\ end["called"].state # "AwaitingAccept"

\* t1_expired().
Again(e, c) ==
    LET tried == [c EXCEPT !.retries = @ + 1]
        over == tried.retries > MaxRetries
    IN CASE c.state = "AwaitingAck" ->
                IF over THEN Does(Gone(c, "timeout"), {}) ELSE Does(tried, {Request(e, c)})
         [] c.state = "AwaitingDisconnectAck" ->
                IF over THEN Does(Gone(c, "timeout"), {})
                ELSE Does(tried, {Disconnects(e, c.remote)})
         [] c.state = "Connected" ->
                IF over THEN Does(Gone(c, "timeout"), {Disconnects(e, c.remote)})
                ELSE Does(tried, {Info(e, c, n) : n \in c.va .. (c.vs - 1)})

T1(e) ==
    /\ T1Runs(end[e])
    /\ Quiet
    /\ T1Runs(end[Other(e)]) => last # e
    /\ Step(e, Again(e, end[e]), net)
    /\ last' = e
    /\ UNCHANGED <<lost, early>>

T1Early(e) ==
    /\ T1Runs(end[e])
    /\ ~Quiet
    /\ early < MaxEarly
    /\ Step(e, Again(e, end[e]), net)
    /\ early' = early + 1
    /\ UNCHANGED <<lost, last>>

Idle(e) ==
    /\ Idles
    /\ Quiet
    /\ end[e].state = "Connected"
    /\ ~end[e].goodbye
    /\ \A o \in Ends2 : ~T1Runs(end[o])
    /\ Step(e, Leaves(e, end[e]), net)
    /\ UNCHANGED <<lost, early, last>>

SomeT1 == \E e \in Ends2 : T1(e)
SomeIdle == \E e \in Ends2 : Idle(e)

Next ==
    \/ Deliver
    \/ Lose
    \/ Answer
    \/ SomeT1
    \/ SomeIdle
    \/ \E e \in Ends2 : Write(e) \/ Goodbye(e) \/ T1Early(e)

\* The network delivers, the called program answers a call, and the timers
\* run out.  No program has to write or to say goodbye, and nothing has to
\* be lost.
Fairness ==
    /\ WF_vars(Deliver)
    /\ WF_vars(Answer)
    /\ WF_vars(SomeT1)
    /\ WF_vars(SomeIdle)

Spec == Init /\ [][Next]_vars /\ Fairness

----

TypeOK ==
    /\ \A e \in Ends2 :
        LET c == end[e]
        IN /\ c.state \in States
           /\ c.name \in Nat /\ c.remote \in Nat
           /\ c.written \in 0 .. MaxWrite
           /\ c.va <= c.vs /\ c.vs <= c.written /\ c.vs - c.va <= Window
           /\ \A n \in c.kept : n > c.vr /\ n < c.vr + Window
           /\ c.retries \in 0 .. MaxRetries
           /\ {c.goodbye, c.again} \subseteq BOOLEAN
           /\ c.why \in {"none", "ended", "timeout"}
           /\ c.why # "none" <=> c.state = "Closed"
    /\ lost \in 0 .. MaxLoss
    /\ early \in 0 .. MaxEarly
    /\ last \in Ends2

NoneGivenUp == \A e \in Ends2 : end[e].why # "timeout"

Down == \A e \in Ends2 : ~Live(end[e])

Ends == \A e \in Ends2 : end[e].goodbye ~> []Down

====
