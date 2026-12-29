---- MODULE dama_port ----
\* A port under a DAMA master: when the station may transmit.
\*
\* On a DAMA channel one station, the master, says who transmits.  The
\* stations it serves cannot be relied on to hear each other, which is
\* why the channel has a master: carrier sense fails between two
\* stations that are both in range of the master and not of each other.
\* The master polls one station at a time with a command that has P set
\* and is marked as a master's, and waits for that station before it
\* polls the next.  A station that has a link to the master transmits
\* only in the turn a poll gives it, and then at once: its answer first,
\* then whatever else its port has to send.  The rules are in
\* docs/packetd/design/dama.md.
\*
\* There are three stations here.  The master hears both others and
\* both hear it, so its own transmissions never collide, and they take
\* no time in this model.  "us" is the station whose port is modeled.
\* "other" is a second station the master serves, which follows the
\* rules, and which we do not hear.
\*
\* Our port has frames to send that are not the answer to a poll: data
\* of the link to the master, and also what belongs to no such link, as
\* a UI frame, a beacon, or a frame of a link to a third station.  They
\* arise at any time.  While no master speaks to us the port sends by
\* carrier sense.  Once the master accepts our link the port is closed:
\* everything waits for a turn.  When the link is released, or the
\* master stops polling and the idle timer says so, the port opens
\* again and sends what it still holds.
\*
\* What is checked.  Safety: while a master speaks to us we transmit
\* only in our turn (OnlyInTurn), and so never at the same time as the
\* other station (NoCollision); the port is closed exactly while a
\* master speaks to us (GateMatches).  Liveness, given that the master
\* goes on polling the stations it has: everything that arises is sent
\* (AllIsSent).
\*
\* Fault seeds bugs.  "PerLink": only the link to the master waits for
\* a turn, and the port's other frames go by carrier sense as before.
\* "Backoff": the frames of a turn wait for the channel as any others
\* do, so the answer may leave after the master has stopped waiting and
\* polled the other station.  "NoRelease": the port stays closed when
\* the last link to a master is gone.
\*
\* To check:
\*   tlc -deadlock -config dama_port.cfg dama_port

EXTENDS Naturals, FiniteSets

CONSTANTS
    Frames,     \* how many frames arise at our port
    Fault       \* "None", or the bug to seed

ASSUME Frames \in Nat
ASSUME Fault \in {"None", "PerLink", "Backoff", "NoRelease"}

VARIABLES
    link,       \* our link to the master
    listed,     \* the master has us among the stations it polls
    gate,       \* "open": the port sends by carrier sense; "closed": in a turn
    held,       \* frames the port has to send, the answer not among them
    made,       \* frames that have arisen
    owes,       \* we were polled and have not answered
    turn,       \* what we are transmitting is a turn's
    opening,    \* whose answer the master waits for
    air         \* who is transmitting

vars == <<link, listed, gate, held, made, owes, turn, opening, air>>

TypeOK ==
    /\ link \in {"down", "calling", "up", "releasing"}
    /\ listed \in BOOLEAN
    /\ gate \in {"open", "closed"}
    /\ held \in 0..Frames
    /\ made \in 0..Frames
    /\ owes \in BOOLEAN
    /\ turn \in BOOLEAN
    /\ opening \in {"none", "us", "other"}
    /\ air \subseteq {"us", "other"}

Init ==
    /\ link = "down"
    /\ listed = FALSE
    /\ gate = "open"
    /\ held = 0
    /\ made = 0
    /\ owes = FALSE
    /\ turn = FALSE
    /\ opening = "none"
    /\ air = {}

\* A master speaks to us on a link.
Mastered == link \in {"up", "releasing"}

Opened == IF Fault = "NoRelease" THEN gate ELSE "open"

\* A frame arises at our port.
Arise ==
    /\ made < Frames
    /\ made' = made + 1
    /\ held' = held + 1
    /\ UNCHANGED <<link, listed, gate, owes, turn, opening, air>>

\* The port sends one frame by carrier sense.  We hear the master and
\* not the other station, and the master is never heard transmitting
\* here, so the channel always seems free.
Csma ==
    /\ gate = "open" \/ Fault = "PerLink"
    /\ held > 0
    /\ "us" \notin air
    /\ held' = held - 1
    /\ air' = air \cup {"us"}
    /\ UNCHANGED <<link, listed, gate, made, owes, turn, opening>>

\* We call the master.  The SABM goes by carrier sense like any frame;
\* its own transmission is left out.
Call ==
    /\ link = "down"
    /\ link' = "calling"
    /\ UNCHANGED <<listed, gate, held, made, owes, turn, opening, air>>

\* The master accepts, with a UA that is marked as a master's.
Accept ==
    /\ link = "calling"
    /\ opening = "none"
    /\ air = {}
    /\ link' = "up"
    /\ listed' = TRUE
    /\ gate' = "closed"
    /\ UNCHANGED <<held, made, owes, turn, opening, air>>

\* The master polls a station, when nobody transmits and it waits for
\* nobody.
Poll(station) ==
    /\ opening = "none"
    /\ air = {}
    /\ station = "us" => listed
    /\ opening' = station
    /\ owes' = IF station = "us" THEN TRUE ELSE owes
    /\ UNCHANGED <<link, listed, gate, held, made, turn, air>>

\* The other station takes its turn, and ends it.
OtherAnswers ==
    /\ opening = "other"
    /\ "other" \notin air
    /\ air' = air \cup {"other"}
    /\ UNCHANGED <<link, listed, gate, held, made, owes, turn, opening>>

OtherEnds ==
    /\ "other" \in air
    /\ air' = air \ {"other"}
    /\ opening' = IF opening = "other" THEN "none" ELSE opening
    /\ UNCHANGED <<link, listed, gate, held, made, owes, turn>>

\* We take our turn: the answer, then what the port holds.  A link we
\* are releasing sends its DISC here, and is gone.  With "Backoff" the
\* turn's frames waited for the channel, and the master may no longer
\* be waiting for them.
TakeTurn ==
    /\ owes
    /\ Mastered
    /\ "us" \notin air
    /\ opening = "us" \/ Fault = "Backoff"
    /\ owes' = FALSE
    /\ turn' = TRUE
    /\ air' = air \cup {"us"}
    /\ held' = IF Fault = "PerLink" THEN held ELSE 0
    /\ IF link = "releasing"
       THEN /\ link' = "down"
            /\ listed' = FALSE
            /\ gate' = Opened
       ELSE UNCHANGED <<link, listed, gate>>
    /\ UNCHANGED <<made, opening>>

\* Our transmission ends, and with it our turn if it was one.
EndOurs ==
    /\ "us" \in air
    /\ air' = air \ {"us"}
    /\ turn' = FALSE
    /\ opening' = IF turn /\ opening = "us" THEN "none" ELSE opening
    /\ UNCHANGED <<link, listed, gate, held, made, owes>>

\* The master stops waiting for an answer that has not begun.  A
\* station that answers at once is never passed over like this.
PassOver ==
    /\ Fault = "Backoff"
    /\ opening = "us"
    /\ "us" \notin air
    /\ opening' = "none"
    /\ UNCHANGED <<link, listed, gate, held, made, owes, turn, air>>

\* The session ends the link.  The DISC waits for a turn.
Release ==
    /\ link = "up"
    /\ link' = "releasing"
    /\ UNCHANGED <<listed, gate, held, made, owes, turn, opening, air>>

\* The master drops us from its list without a word.
Forget ==
    /\ Mastered
    /\ listed
    /\ opening # "us"
    /\ listed' = FALSE
    /\ UNCHANGED <<link, gate, held, made, owes, turn, opening, air>>

\* No poll has come for as long as a link may be idle: the master is
\* gone, and the link with it.
Idle ==
    /\ Mastered
    /\ ~listed
    /\ "us" \notin air
    /\ link' = "down"
    /\ owes' = FALSE
    /\ gate' = Opened
    /\ UNCHANGED <<listed, held, made, turn, opening, air>>

Next ==
    \/ Arise \/ Csma \/ Call \/ Accept
    \/ \E station \in {"us", "other"} : Poll(station)
    \/ OtherAnswers \/ OtherEnds \/ TakeTurn \/ EndOurs \/ PassOver
    \/ Release \/ Forget \/ Idle

\* The master goes on polling us however often it polls the other
\* station in between, so its poll is strongly fair.
Fairness ==
    /\ WF_vars(Arise)
    /\ WF_vars(Csma)
    /\ WF_vars(OtherAnswers)
    /\ WF_vars(OtherEnds)
    /\ WF_vars(TakeTurn)
    /\ WF_vars(EndOurs)
    /\ WF_vars(Idle)
    /\ SF_vars(Poll("us"))

Spec == Init /\ [][Next]_vars /\ Fairness

\* ---- Safety ----

OnlyInTurn == ("us" \in air /\ Mastered) => (turn /\ opening = "us")

NoCollision == Mastered => Cardinality(air) <= 1

GateMatches == (gate = "closed") <=> Mastered

\* ---- Liveness ----

AllIsSent == <>[](made = Frames /\ held = 0)

====
