---- MODULE arngll_switch ----
\* The switch in packetd that sends ARNGLL frames on between switched
\* ports, and the tree that keeps two switches from sending a frame
\* around forever (docs/packetd/design/packet-switch.md, "The switch in
\* packetd").  The model was written before the code, to check the
\* design.
\*
\* Three switches, 1, 2 and 3, are joined in a triangle of channels: 1 is
\* on a and b, 2 on b and c, 3 on c and a.  A switch's number is its
\* identity, so 1 is the root when it runs.  Each channel has one station,
\* named for its channel.
\*
\* Time is counted in hello times.  In each one, every running switch
\* says a hello on each of its ports, in any order, and then the time
\* ends (Tick).  A hello says who the switch believes the root is, how
\* many switches lie between it and the root, and who it is.  Another
\* switch on the channel hears it or, up to Lost times in all, does not.
\* A port keeps the hello it hears when it keeps none, when the hello is
\* from the switch whose hello it keeps, or when the hello is the better
\* one.  So what a switch last said replaces what it said before, whether
\* the news is better or worse.  When Deaf hello times pass with none
\* heard, the port forgets the one it kept.  A switch may stop, up to
\* Failures times, and one that stopped may start again with nothing
\* remembered, up to Returns times.
\*
\* From what its ports keep, a switch finds the root, its root port and
\* the ports that are its to serve, as the design says.  A hello that
\* says Far switches lie between its sender and the root is kept and not
\* believed: it counts for nothing when the switch finds its root.  When
\* a root stops, the switches that are left raise that number between
\* them until it reaches Far, and then give the root up.
\*
\* A port takes part in sending frames on once it has been open for Wait
\* hello times, where open means that it is the root port or a port the
\* switch serves.  A port's age counts whole hello times.  The age of a
\* port that is not open starts over, so a port that opens waits as one
\* that starts, and the hello time in which a switch starts again or a
\* port opens is not counted.
\*
\* A station sends a frame to the group, or a frame to one other station
\* that asks for an acknowledgment, which the station it is for answers.
\* Each transmission on a channel is heard by the station there and by the
\* running switches on the channel other than the one that sent it, or,
\* when it has waited for the channel through Held hello times, it is
\* not sent at all.  A switch learns where the sending station is from
\* every frame, and sends
\* a frame on as the design's "Where a frame goes" and "Acknowledgments"
\* say: a group frame to its other ports, a frame for one station to the
\* port that station was last heard on, or to its other ports when the
\* switch has not heard the station, and an acknowledgment to the port
\* the frame it answers arrived on.  Nothing is sent on from or to a port
\* that does not take part.
\*
\* A switch forgets where it heard a station when Life hello times have
\* ended since, or never when Life is 0.  What a switch learned on one
\* tree may point the wrong way on the next: when 2 stops, 1 still holds
\* that the station of c is on b, where nothing sends a frame on any
\* more.  So after the tree changes, a station that has been silent is
\* reached again only once the switches have forgotten it.  With When
\* "Mended" the stations send on a tree that has been settled for Life
\* hello times, whether or not every switch runs, and a frame that is in
\* the air when a switch stops or starts is not held to Reached.
\*
\* ARNGLL's own frame, its security, the relay, modulation and the limits
\* on what a switch remembers are not modeled.
\*
\* What is checked:
\*   NoLoop        the ports that take part never close a loop.
\*   Tree          once every running switch has waited and keeps what
\*                 the others now say, and at least two run, the ports
\*                 that take part join every channel in a tree.
\*   Settles       that state is reached again and again, whatever
\*                 stops.
\*   Once          no frame is sent more than once on a channel, so no
\*                 station hears it twice and none goes around.
\*   AckOnTheWay   an acknowledgment is sent only on channels its frame
\*                 crossed.
\*   Reached       on a settled tree, a group frame crosses every
\*                 channel, and a frame for one station reaches it,
\*                 whether or not the station has been heard, and its
\*                 acknowledgment comes back.  With When "Mended" that
\*                 holds after a switch has stopped as well
\*                 (arngll_switch_mended.cfg).
\*
\* Fault seeds bugs: a port that takes part as soon as it opens again
\* (arngll_switch_opens_at_once.cfg), a port that keeps the best hello it
\* ever heard whatever its sender says later
\* (arngll_switch_keeps_best.cfg), a group frame sent back to the port
\* it arrived on (arngll_switch_sends_back.cfg), and a frame for a
\* station the switch has not heard that goes nowhere
\* (arngll_switch_drops_unknown.cfg).  Two more
\* configurations show what the wait is for: with a wait too short for
\* the hellos that may be lost a loop closes
\* (arngll_switch_short_wait.cfg), and with one too short for a frame
\* that is still on its way a frame is sent twice
\* (arngll_switch_frames_short_wait.cfg).  A third shows what forgetting
\* is for: a switch that never forgets sends a frame the old way after
\* the tree has mended, and the frame does not arrive
\* (arngll_switch_never_forgets.cfg).
\*
\* To check:
\*   tlc -deadlock -config arngll_switch.cfg arngll_switch

EXTENDS Integers, FiniteSets, Sequences

CONSTANTS
    Wait,       \* hello times a port is open before it takes part
    Deaf,       \* hello times with no hello after which a port forgets
    Lost,       \* how many hellos may go unheard, in all
    Failures,   \* how many times a switch may stop
    Returns,    \* how many times a stopped switch may start again
    Frames,     \* how many frames the stations send, in all
    Held,       \* hello times that may end while a transmission waits
    Far,        \* switches between it and the root at which a hello is not believed
    Life,       \* hello times after which a switch forgets where a station is, or 0: never
    When,       \* "Always"; "Settled": stations send on a settled tree with every
                \* switch running; "Mended": on one settled for Life hello times
    Fault       \* the seeded bug, or "None"

ASSUME Wait \in Nat /\ Deaf \in Nat \ {0}
ASSUME Lost \in Nat /\ Failures \in Nat /\ Returns \in Nat
ASSUME Frames \in Nat /\ Held \in Nat /\ Far \in Nat \ {0} /\ Life \in Nat
ASSUME When \in {"Always", "Settled", "Mended"}
ASSUME Fault \in {"None", "OpensAtOnce", "KeepsBest", "SendsBack", "DropsUnknown"}

Switches == 1..3
Channels == {"a", "b", "c"}

On(s) == CASE s = 1 -> {"a", "b"}
           [] s = 2 -> {"b", "c"}
           [] s = 3 -> {"c", "a"}

At(c) == {s \in Switches : c \in On(s)}

Ports == {p \in Switches \X Channels : p[2] \in On(p[1])}

\* A port that keeps no hello keeps this one.
NoHello == [root |-> 0, dist |-> 0, from |-> 0]

\* The age of a port of a switch that stopped, and of a port that is
\* not open.  The hello time in which the switch starts again, or the
\* port opens, is not a whole one, and is not counted.
Starting == -1

Hellos == [root : Switches, dist : 0..Far, from : Switches]

VARIABLES
    alive,      \* the switches that run
    age,        \* hello times each port has been up, to Wait
    kept,       \* the best hello each port has heard
    fresh,      \* whether a port has heard a hello in this hello time
    quiet,      \* hello times that ended with none heard at the port
    said,       \* whether a port's hello has been said in this hello time
    lost,       \* hellos that went unheard
    stopped,    \* times a switch has stopped
    returned,   \* times a switch has started again
    frames,     \* the frames the stations have sent
    air,        \* transmissions that have not yet been heard
    sent,       \* how often each frame, and its acknowledgment, was sent on each channel
    unsent,     \* frames a transmission of which waited too long
    learned,    \* the port each switch last heard each station on
    since,      \* hello times that have ended since it heard the station there
    rested,     \* hello times that have ended with the tree settled, to Life
    owed        \* the port a frame that asked for an acknowledgment arrived on

tree == <<alive, age, kept, fresh, quiet, said, lost, stopped, returned>>
traffic == <<frames, air, sent, unsent, learned, since, rested, owed>>
vars == <<tree, traffic>>

Better(h, k) ==
    \/ h.root < k.root
    \/ h.root = k.root /\ h.dist < k.dist
    \/ h.root = k.root /\ h.dist = k.dist /\ h.from < k.from

\* A hello that is believed: one that says fewer than Far switches lie
\* between its sender and the root.
Believed(h) == h # NoHello /\ h.dist < Far

\* Whether a port that keeps the hello k keeps h when it hears it.
Keeps(h, k) ==
    \/ k = NoHello
    \/ Better(h, k)
    \/ Fault # "KeepsBest" /\ h.from = k.from

\* What a switch makes of the hellos k that its ports keep.

RootOf(k, s) ==
    LET heard == {c \in On(s) : Believed(k[<<s, c>>])}
        roots == {s} \cup {k[<<s, c>>].root : c \in heard}
    IN  CHOOSE r \in roots : \A q \in roots : r <= q

RootPortOf(k, s) ==
    IF RootOf(k, s) = s THEN "none"
    ELSE LET toward == {c \in On(s) : /\ Believed(k[<<s, c>>])
                                      /\ k[<<s, c>>].root = RootOf(k, s)}
         IN  CHOOSE c \in toward :
                 \A d \in toward : ~Better(k[<<s, d>>], k[<<s, c>>])

SaysOf(k, s) ==
    [root |-> RootOf(k, s),
     dist |-> IF RootOf(k, s) = s THEN 0 ELSE k[<<s, RootPortOf(k, s)>>].dist + 1,
     from |-> s]

\* The port is open: it is the root port, or the channel is the
\* switch's to serve, which it is when the port keeps no hello or the
\* switch's own hello is the better.
OpenOf(k, s, c) ==
    \/ c = RootPortOf(k, s)
    \/ k[<<s, c>>] = NoHello
    \/ Better(SaysOf(k, s), k[<<s, c>>])

\* Whether the age of port p starts over, given the hellos k.
StartsOver(k, p) == Fault # "OpensAtOnce" /\ ~OpenOf(k, p[1], p[2])

Root(s) == RootOf(kept, s)
Says(s) == SaysOf(kept, s)
Open(s, c) == OpenOf(kept, s, c)

TakesPart(s, c) ==
    /\ s \in alive
    /\ c \in On(s)
    /\ age[<<s, c>>] = Wait
    /\ Open(s, c)

BestSaid(p) ==
    LET others == (At(p[2]) \cap alive) \ {p[1]}
    IN  IF others = {} THEN NoHello
        ELSE Says(CHOOSE t \in others : \A u \in others : ~Better(Says(u), Says(t)))

Settled ==
    \A p \in Ports : p[1] \in alive =>
        /\ kept[p] = BestSaid(p)
        /\ Open(p[1], p[2]) => age[p] = Wait

----
\* The tree.

Init ==
    /\ alive = Switches
    /\ age = [p \in Ports |-> 0]
    /\ kept = [p \in Ports |-> NoHello]
    /\ fresh = [p \in Ports |-> FALSE]
    /\ quiet = [p \in Ports |-> 0]
    /\ said = [p \in Ports |-> FALSE]
    /\ lost = 0
    /\ stopped = 0
    /\ returned = 0
    /\ frames = <<>>
    /\ air = {}
    /\ unsent = {}
    /\ sent = [k \in (1..Frames) \X BOOLEAN |-> [c \in Channels |-> 0]]
    /\ learned = [s \in Switches |-> [x \in Channels |-> "none"]]
    /\ since = [s \in Switches |-> [x \in Channels |-> 0]]
    /\ rested = 0
    /\ owed = [s \in Switches |-> [i \in 1..Frames |-> "none"]]

\* Switch s says its hello on channel c, and the switches in H hear it.
\* What the ports then keep is bound with \E over a set of one, here and
\* in Tick, so that TLC works it out once and not at each use.
Hello(s, c, H) ==
    LET others == (At(c) \cap alive) \ {s}
        hears(p) == p[2] = c /\ p[1] \in H
    IN  /\ s \in alive
        /\ c \in On(s)
        /\ ~said[<<s, c>>]
        /\ H \subseteq others
        /\ lost + Cardinality(others \ H) <= Lost
        /\ lost' = lost + Cardinality(others \ H)
        /\ said' = [said EXCEPT ![<<s, c>>] = TRUE]
        /\ fresh' = [p \in Ports |-> hears(p) \/ fresh[p]]
        /\ \E hello \in {Says(s)} :
           \E k \in {[p \in Ports |->
                        IF hears(p) /\ Keeps(hello, kept[p]) THEN hello ELSE kept[p]]} :
               /\ kept' = k
               /\ age' = [p \in Ports |->
                            IF p[1] \in H /\ StartsOver(k, p) THEN Starting ELSE age[p]]
        /\ UNCHANGED <<alive, quiet, stopped, returned, traffic>>

\* A hello time ends: every port grows older, and a port that has heard
\* no hello for Deaf of them forgets the one it kept.  A transmission
\* that has waited through Held hello times is not sent.  A switch
\* forgets a station it heard Life hello times ago.
Tick ==
    LET forgets(p) == kept[p] # NoHello /\ ~fresh[p] /\ quiet[p] + 1 >= Deaf
        known(s, x) == Life > 0 /\ learned[s][x] # "none"
        gone(s, x) == known(s, x) /\ since[s][x] + 1 >= Life
    IN  /\ \A p \in Ports : p[1] \in alive => said[p]
        /\ said' = [p \in Ports |-> FALSE]
        /\ fresh' = [p \in Ports |-> FALSE]
        /\ \E k \in {[p \in Ports |-> IF forgets(p) THEN NoHello ELSE kept[p]]} :
               /\ kept' = k
               /\ age' = [p \in Ports |->
                            IF p[1] \notin alive THEN age[p]
                            ELSE IF StartsOver(k, p) THEN Starting
                            ELSE IF age[p] < Wait THEN age[p] + 1 ELSE age[p]]
        /\ quiet' = [p \in Ports |->
                       IF kept[p] = NoHello \/ fresh[p] \/ forgets(p) THEN 0
                       ELSE quiet[p] + 1]
        /\ air' = {[t EXCEPT !.waited = @ + 1] : t \in {u \in air : u.waited < Held}}
        /\ unsent' = unsent \cup {u.id : u \in {v \in air : v.waited >= Held}}
        /\ learned' = [s \in Switches |-> [x \in Channels |->
                          IF gone(s, x) THEN "none" ELSE learned[s][x]]]
        /\ since' = [s \in Switches |-> [x \in Channels |->
                        IF known(s, x) /\ ~gone(s, x) THEN since[s][x] + 1 ELSE 0]]
        /\ rested' = IF When # "Mended" \/ ~Settled THEN 0
                     ELSE IF rested < Life THEN rested + 1 ELSE rested
        /\ UNCHANGED <<alive, lost, stopped, returned, frames, sent, owed>>

\* The frames in the air when a switch stops or starts, which Reached
\* then says nothing of.
Caught == IF When = "Mended" THEN {t.id : t \in air} ELSE {}

\* A switch stops, and remembers nothing.
Fail(s) ==
    LET its(p) == p[1] = s
    IN  /\ s \in alive
        /\ stopped < Failures
        /\ stopped' = stopped + 1
        /\ alive' = alive \ {s}
        /\ age' = [p \in Ports |-> IF its(p) THEN Starting ELSE age[p]]
        /\ kept' = [p \in Ports |-> IF its(p) THEN NoHello ELSE kept[p]]
        /\ fresh' = [p \in Ports |-> ~its(p) /\ fresh[p]]
        /\ quiet' = [p \in Ports |-> IF its(p) THEN 0 ELSE quiet[p]]
        /\ said' = [p \in Ports |-> ~its(p) /\ said[p]]
        /\ learned' = [learned EXCEPT ![s] = [x \in Channels |-> "none"]]
        /\ since' = [since EXCEPT ![s] = [x \in Channels |-> 0]]
        /\ owed' = [owed EXCEPT ![s] = [i \in 1..Frames |-> "none"]]
        /\ unsent' = unsent \cup Caught
        /\ rested' = 0
        /\ UNCHANGED <<lost, returned, frames, air, sent>>

Return(s) ==
    /\ s \notin alive
    /\ returned < Returns
    /\ returned' = returned + 1
    /\ alive' = alive \cup {s}
    /\ unsent' = unsent \cup Caught
    /\ rested' = 0
    /\ UNCHANGED <<age, kept, fresh, quiet, said, lost, stopped>>
    /\ UNCHANGED <<frames, air, sent, learned, since, owed>>

----
\* What the ports that take part join.

Joined(c, d) == c = d \/ \E s \in Switches : TakesPart(s, c) /\ TakesPart(s, d)

RECURSIVE Within(_, _)
Within(S, n) ==
    IF n = 0 THEN S
    ELSE Within(S \cup {d \in Channels : \E c \in S : Joined(c, d)}, n - 1)

Part(c) == Within({c}, Cardinality(Channels))
Parts == {Part(c) : c \in Channels}

\* A switch with n ports that take part joins its channels with n - 1
\* links.
Links(s) ==
    LET n == Cardinality({c \in On(s) : TakesPart(s, c)})
    IN  IF n = 0 THEN 0 ELSE n - 1

AllLinks == Links(1) + Links(2) + Links(3)

\* As few links as join the parts: none closes a loop.
Forest == AllLinks = Cardinality(Channels) - Cardinality(Parts)

----
\* The frames.

MaySend ==
    /\ Len(frames) < Frames
    /\ When = "Settled" => Settled /\ alive = Switches /\ air = {}
    /\ When = "Mended" => Settled /\ air = {} /\ rested >= Life

Transmit(frame, from) ==
    /\ frames' = Append(frames, frame)
    /\ air' = air \cup {[id |-> Len(frames) + 1, ack |-> FALSE, ch |-> from, by |-> 0, waited |-> 0]}
    /\ UNCHANGED <<tree, sent, unsent, learned, since, rested, owed>>

ToGroup(x) ==
    /\ MaySend
    /\ Transmit([kind |-> "group", src |-> x, dst |-> "all"], x)

ToOne(x, y) ==
    /\ MaySend
    /\ x # y
    /\ Transmit([kind |-> "one", src |-> x, dst |-> y], x)

\* A transmission is heard on its channel.
Hear(t) ==
    LET f == frames[t.id]
        station == IF t.ack THEN f.dst ELSE f.src
        hearers == (At(t.ch) \cap alive) \ {t.by}
        others(s) == {c \in On(s) \ {t.ch} : TakesPart(s, c)}
        back == IF Fault = "SendsBack" THEN {t.ch} ELSE {}
        unheard(s) == IF Fault = "DropsUnknown" THEN {} ELSE others(s)
        onward(s) ==
            IF ~TakesPart(s, t.ch) THEN {}
            ELSE IF t.ack THEN {c \in others(s) : owed[s][t.id] = c}
            ELSE IF f.kind = "group" THEN others(s) \cup back
            ELSE IF learned[s][f.dst] = "none" THEN unheard(s)
            ELSE {c \in others(s) : learned[s][f.dst] = c}
        answer ==
            IF ~t.ack /\ f.kind = "one" /\ f.dst = t.ch
            THEN {[id |-> t.id, ack |-> TRUE, ch |-> t.ch, by |-> 0, waited |-> 0]}
            ELSE {}
        sentOn == {[id |-> t.id, ack |-> t.ack, ch |-> p[2], by |-> p[1], waited |-> 0] :
                     p \in {q \in Ports : q[1] \in hearers /\ q[2] \in onward(q[1])}}
        remembers(s) ==
            IF t.ack THEN [owed[s] EXCEPT ![t.id] = "none"]
            ELSE IF f.kind = "one" /\ onward(s) # {}
                 THEN [owed[s] EXCEPT ![t.id] = t.ch]
                 ELSE owed[s]
    IN  /\ t \in air
        /\ air' = (air \ {t}) \cup sentOn \cup answer
        /\ sent' = [sent EXCEPT ![<<t.id, t.ack>>][t.ch] = IF @ < 2 THEN @ + 1 ELSE @]
        /\ learned' = [s \in Switches |->
                         IF s \in hearers THEN [learned[s] EXCEPT ![station] = t.ch]
                         ELSE learned[s]]
        /\ since' = [s \in Switches |->
                        IF s \in hearers THEN [since[s] EXCEPT ![station] = 0]
                        ELSE since[s]]
        /\ owed' = [s \in Switches |-> IF s \in hearers THEN remembers(s) ELSE owed[s]]
        /\ UNCHANGED <<tree, frames, unsent, rested>>

----

Next ==
    \/ \E p \in Ports : \E H \in SUBSET Switches : Hello(p[1], p[2], H)
    \/ Tick
    \/ \E s \in Switches : Fail(s) \/ Return(s)
    \/ \E x \in Channels : ToGroup(x) \/ \E y \in Channels : ToOne(x, y)
    \/ \E t \in air : Hear(t)

Fairness ==
    /\ WF_vars(Tick)
    /\ \A p \in Ports : WF_vars(\E H \in SUBSET Switches : Hello(p[1], p[2], H))

Spec == Init /\ [][Next]_vars /\ Fairness

----

TypeOK ==
    /\ alive \subseteq Switches
    /\ age \in [Ports -> Starting..Wait]
    /\ kept \in [Ports -> Hellos \cup {NoHello}]
    /\ fresh \in [Ports -> BOOLEAN]
    /\ quiet \in [Ports -> 0..Deaf]
    /\ said \in [Ports -> BOOLEAN]
    /\ lost \in 0..Lost
    /\ stopped \in 0..Failures
    /\ returned \in 0..Returns
    /\ Len(frames) <= Frames
    /\ unsent \subseteq 1..Frames
    /\ \A t \in air : /\ t.id \in 1..Len(frames) /\ t.ch \in Channels
                       /\ t.by \in 0..3 /\ t.waited \in 0..Held
    /\ learned \in [Switches -> [Channels -> Channels \cup {"none"}]]
    /\ since \in [Switches -> [Channels -> 0..Life]]
    /\ rested \in 0..Life
    /\ owed \in [Switches -> [1..Frames -> Channels \cup {"none"}]]

NoLoop == Forest

Tree == (Settled /\ Cardinality(alive) >= 2) => (Forest /\ Cardinality(Parts) = 1)

Settles == []<>Settled

Once == \A k \in DOMAIN sent : \A c \in Channels : sent[k][c] <= 1

AckOnTheWay ==
    \A i \in 1..Len(frames) : \A c \in Channels :
        sent[<<i, TRUE>>][c] > 0 => sent[<<i, FALSE>>][c] > 0

\* On a settled tree, when nothing is in the air and no transmission of
\* the frame waited too long: a group frame has crossed every channel,
\* and a frame for one station has reached it and its acknowledgment has
\* come back.
Reached ==
    (When # "Always" /\ air = {}) =>
        \A i \in (1..Len(frames)) \ unsent :
            LET f == frames[i]
            IN  /\ f.kind = "group" => \A c \in Channels : sent[<<i, FALSE>>][c] = 1
                /\ f.kind = "one" =>
                       /\ sent[<<i, FALSE>>][f.dst] = 1
                       /\ sent[<<i, TRUE>>][f.src] = 1

====
