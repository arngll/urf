\* SPDX-License-Identifier: ISC
---- MODULE arngll_relayed ----
\* Secured ARNGLL frames that go through a relay: whose counter the station that
\* they are for checks, how it learns that counter from a source that it may not
\* hear itself, and which frames it acknowledges.
\*
\* Matches route_arngll, relay_arngll, ask_where_a_peer_is and answer_mac_command
\* in packetd/src/switch.rs, packetd/src/security.rs (Port::hear),
\* packetd/protocol/src/arngll/counter.rs (Peers) and packetd/src/beacon.rs.  The
\* design is arngll-security.md.  arngll_counter.tla has the counters' own rules,
\* with a peer that restarts and changes its key, and arngll_relay.tla has the
\* tries and the Acks of one send through a relay.
\*
\* The source seals each frame once.  The relay sets the direction bit, which the
\* MIC does not cover, and sends the frame on otherwise as it came, more than once
\* where nobody acknowledges it.  The counter is therefore the source's on both
\* hops and in each of the relay's tries, and a frame's number here is its
\* counter.  The source may also send frames that name no relay, and with InRange
\* the station hears those, and hears the others on their way to the relay.
\*
\* With Replays a third station has recorded every frame.  It can send each again
\* at any time, with the direction bit set or clear.
\*
\* A station that has no counter for the source asks it for a beacon with a new
\* nonce.  The request goes back through the relay that the refused frame came
\* through, and the beacon goes back through the relay that the request came
\* through.  Without a relay, both go directly.  A request that goes through the
\* relay can reach the source, and one that goes directly can do so only with
\* InRange.
\*
\* Properties:
\*
\*   TakenOnce       the station takes a data frame at most once.
\*   AckedIsTaken    the station acknowledges only a frame that it has taken.
\*   CounterIsTaken  where the counter that the station expects next follows that
\*                   of a data frame, the station has taken that frame.
\*
\* Left out: the MIC, and the key, which the station and the source share; the
\* relay's address, which the MIC does not cover, so that a third station can have
\* the source asked by a way that does not lead to it, which is the same here as a
\* request that is lost.
\*
\* Each constant named for a rule is TRUE where the rule is kept, and a
\* configuration with it FALSE shows what fails:
\*
\*   LeavesToRelay       the station does not open a frame on its way to a relay
\*   AsksTheWayBack      the request for a beacon goes through the relay that the
\*                       frame came through
\*   AnswersTheWayBack   the beacon goes through the relay that the request came
\*                       through
\*   AcksOnlyTaken       a frame whose counter is used is acknowledged again only
\*                       if it was taken
\*
\* A station that breaks AsksTheWayBack or AnswersTheWayBack never takes anything
\* from a source out of its range.  NeverTaken is not a rule: it holds in those two
\* configurations and fails in the one that keeps both rules.

EXTENDS Integers, Sequences

CONSTANTS
    MaxSent,        \* frames that the source sends
    RelayTries,     \* times the relay sends each on
    MaxAsks,
    MaxRestarts,    \* the station's
    InRange,        \* the source and the station hear each other
    Replays,
    LeavesToRelay,
    AsksTheWayBack,
    AnswersTheWayBack,
    AcksOnlyTaken

ASSUME /\ {MaxSent, RelayTries} \subseteq Nat \ {0}
       /\ {MaxAsks, MaxRestarts} \subseteq Nat
       /\ {InRange, Replays, LeavesToRelay, AsksTheWayBack, AnswersTheWayBack,
           AcksOnlyTaken} \subseteq BOOLEAN

VARIABLES
    sent,           \* the source's frames, each at the place of its counter
    relayed,        \* times that the relay has sent each on
    requests,       \* every request for a beacon that the station has sent
    expects,        \* the least counter that is fresh, or zero where the station
                    \* knows of none
    asked,          \* the nonce that the station waits for, or zero
    asks,           \* nonces used so far
    remembers,      \* frames that the station knows it has acknowledged
    acked,          \* every frame that it ever acknowledged
    taken,          \* data frames taken
    twice,          \* a data frame was taken again
    restarts

station == <<requests, expects, asked, asks, remembers, acked, taken, twice>>
vars == <<sent, relayed, station, restarts>>

Counters == 1 .. MaxSent

Frame == [kind : {"data", "beacon"}, nonce : 0 .. MaxAsks, through : BOOLEAN]

TypeOK ==
    /\ sent \in Seq(Frame)
    /\ Len(sent) <= MaxSent
    /\ relayed \in [Counters -> 0 .. RelayTries]
    /\ requests \subseteq [nonce : 1 .. MaxAsks, through : BOOLEAN]
    /\ expects \in 0 .. MaxSent + 1
    /\ asked \in 0 .. asks
    /\ asks \in 0 .. MaxAsks
    /\ remembers \subseteq acked
    /\ acked \subseteq Counters
    /\ taken \subseteq Counters
    /\ twice \in BOOLEAN
    /\ restarts \in 0 .. MaxRestarts

Init ==
    /\ sent = <<>>
    /\ relayed = [c \in Counters |-> 0]
    /\ requests = {}
    /\ expects = 0
    /\ asked = 0
    /\ asks = 0
    /\ remembers = {}
    /\ acked = {}
    /\ taken = {}
    /\ twice = FALSE
    /\ restarts = 0

----
\* The station hears frame f, whose counter is c.

Fresh(c) == expects # 0 /\ c >= expects

Echoes(f) == f.kind = "beacon" /\ asked # 0 /\ f.nonce = asked

HearFresh(f, c) ==
    /\ expects' = c + 1
    /\ asked' = 0
    /\ IF f.kind = "data"
       THEN /\ taken' = taken \cup {c}
            /\ twice' = (twice \/ c \in taken)
            /\ remembers' = remembers \cup {c}
            /\ acked' = acked \cup {c}
       ELSE UNCHANGED <<taken, twice, remembers, acked>>
    /\ UNCHANGED <<requests, asks>>

\* The relay sends the same octets again where it has not heard the Ack.
AckAgain(c) ==
    /\ acked' = acked \cup {c}
    /\ UNCHANGED <<requests, expects, asked, asks, remembers, taken, twice>>

Ask(f) ==
    /\ asked = 0 /\ asks < MaxAsks
    /\ asks' = asks + 1
    /\ asked' = asks + 1
    /\ requests' = requests \cup
        {[nonce |-> asks + 1, through |-> AsksTheWayBack /\ f.through]}
    /\ UNCHANGED <<expects, remembers, acked, taken, twice>>

HearStale(f, c) ==
    CASE Echoes(f) ->
           /\ expects' = c + 1
           /\ asked' = 0
           /\ UNCHANGED <<requests, asks, remembers, acked, taken, twice>>
      [] f.kind = "data" /\ expects # 0
         /\ (c \in remembers \/ ~AcksOnlyTaken) -> AckAgain(c)
      [] OTHER -> Ask(f)

\* Without LeavesToRelay the station opens a frame that is on its way to the relay,
\* and so uses its counter, though it leaves the frame itself to the relay.
HearOnItsWay(c) ==
    /\ ~LeavesToRelay
    /\ Fresh(c)
    /\ expects' = c + 1
    /\ asked' = 0
    /\ UNCHANGED <<requests, asks, remembers, acked, taken, twice>>

Hear(f, c, onward) ==
    IF f.through /\ ~onward
    THEN HearOnItsWay(c)
    ELSE IF Fresh(c) THEN HearFresh(f, c) ELSE HearStale(f, c)

----
\* The source.  The station hears a frame as it is sent, or not.
Send(f) ==
    /\ Len(sent) < MaxSent
    /\ sent' = Append(sent, f)
    /\ \/ InRange /\ Hear(f, Len(sent) + 1, FALSE)
       \/ UNCHANGED station
    /\ UNCHANGED <<relayed, restarts>>

SendData ==
    \E through \in BOOLEAN :
        Send([kind |-> "data", nonce |-> 0, through |-> through])

Answer ==
    \E r \in requests :
        /\ r.through \/ InRange
        /\ Send([kind |-> "beacon", nonce |-> r.nonce,
                 through |-> AnswersTheWayBack /\ r.through])

Relay(c) ==
    /\ sent[c].through
    /\ relayed[c] < RelayTries
    /\ relayed' = [relayed EXCEPT ![c] = @ + 1]
    /\ Hear(sent[c], c, TRUE) \/ UNCHANGED station
    /\ UNCHANGED <<sent, restarts>>

Replay(c) ==
    /\ Replays
    /\ \E onward \in BOOLEAN : Hear(sent[c], c, onward)
    /\ UNCHANGED <<sent, relayed, restarts>>

\* A request that nobody has answered is forgotten after a while.
Forget ==
    /\ asked # 0
    /\ asked' = 0
    /\ UNCHANGED <<sent, relayed, requests, expects, asks, remembers, acked,
                   taken, twice, restarts>>

Restart ==
    /\ restarts < MaxRestarts
    /\ restarts' = restarts + 1
    /\ expects' = 0
    /\ asked' = 0
    /\ remembers' = {}
    /\ UNCHANGED <<sent, relayed, requests, asks, acked, taken, twice>>

Next ==
    \/ SendData
    \/ Answer
    \/ \E c \in 1 .. Len(sent) : Relay(c) \/ Replay(c)
    \/ Forget
    \/ Restart

Spec == Init /\ [][Next]_vars

----
TakenOnce == ~twice

AckedIsTaken == acked \subseteq taken

CounterIsTaken ==
    expects > 1 /\ sent[expects - 1].kind = "data" => expects - 1 \in taken

\* Not a rule.  It fails where the station can take a frame from the source.
NeverTaken == taken = {}

====
