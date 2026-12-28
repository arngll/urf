\* SPDX-License-Identifier: ISC
---- MODULE arngll_counter ----
\* The frame counters of secured ARNGLL: the counter that a station (the peer)
\* seals each frame with and keeps across restarts, and the counter that
\* another (the hearer) expects next from it.
\*
\* Matches packetd/src/security.rs (Port: start, seal, hear, ask, counter),
\* packetd/protocol/src/arngll/counter.rs (Own, Peers), and
\* ask_where_a_peer_is and answer_mac_command in packetd/src/switch.rs.  The
\* design is arngll-security.md.
\*
\* Every frame that the peer has sent was recorded by a third station, which
\* can send any of them again at any time and can keep the hearer from hearing
\* one when it is first sent.  Hearing a frame off the air and hearing a
\* recording of it are therefore one step (Hear).  The third station has no
\* key.  It can have the peer answer a recorded beacon request again, because
\* a request is heard whatever its counter is.
\*
\* A hearer that refuses a frame for its counter, or because it knows no counter
\* for the peer, asks the peer for a beacon, with a nonce it has not used before.
\* A beacon with that nonce says where the peer's counter is, below what the
\* hearer expects or not.
\*
\* Properties:
\*
\*   TakenOnce     the hearer takes a data frame at most once.
\*   CountersOnce  no two frames are sealed with one counter under one key.
\*   InOrder       a frame is sent after every frame with a lower counter.
\*
\* The specification has both: a frame whose counter is below the peer's MUST
\* be dropped, and a counter that has been used must NEVER be reused.  Two rules
\* are not the specification's but arngll-security.md's own.  One is
\* FreshEndsAsk.  A
\* beacon that echoes the nonce can still be a recording, if the hearer has
\* taken later frames of the peer's since it was sent (.541).  Hearing a fresh
\* frame shows that the peer's counter did not go back, so the question has been
\* answered and the nonce is of no more use.
\*
\* The other is AsksFirst.  The specification does not say what to do with a
\* frame from a station that the hearer has no counter for, which is every
\* station when the hearer has restarted (.545).  Any frame ever recorded would be
\* fresh to such a hearer.  It takes nothing until the station's beacon has said
\* where its counter is, and the nonce shows that the beacon is new.
\*
\* A frame that came through a relay has the counter that its source sealed it
\* with, and the hearer keeps that counter for the source, whose address the MIC
\* covers (.544, .559).  ProvesName FALSE is a hearer that keeps it for the relay.
\* The MIC does not cover the relay's address, so the third station can put another
\* name there, and the hearer looks for the counter under that name.  AsksFirst is
\* enough where the name is nobody's, since nobody answers for it.  It is not
\* enough where the name is that of another station that holds the key.  That
\* station answers for itself, and the frame is taken again if its counter is above
\* that station's.  NameIsNobodys FALSE shows this.  arngll_relayed.tla has the way
\* of a frame through a relay.
\*
\* Left out: the MIC, except that a frame opens only under the key it was sealed
\* with; the counter's end at 0xFFFFFFFF; and the OCB nonce, which is made of the
\* source's address and counter, and is therefore used once if the counter is
\* (.546).
\*
\* Each constant named for a rule is TRUE where the rule is kept, and a
\* configuration with it FALSE shows the property that fails:
\*
\*   ChecksCounter    a frame below the counter expected is dropped
\*   OnlyBeaconLearns a beacon request below it is heard, and teaches nothing
\*   SpendsNonce      a beacon that echoes the nonce spends it even where the
\*                    beacon's counter is fresh (.541)
\*   FreshEndsAsk     any fresh frame of the peer's ends the asking (.541)
\*   AsksFirst        nothing is taken from a station whose counter is not known
\*                    (.545)
\*   ReservesFirst    a counter is reserved in the file before it is used
\*   SealsEachTry     a frame that goes again is sealed again
\*   SendsAsSealed    a frame is sent before the next one is sealed (.548)
\*   ChangesKey       a peer that starts its counter over changes its key
\*                    (.547)
\*   ProvesName       a frame's counter is kept for its source, which the MIC
\*                    proves, and not for its relay, which it does not (.544)
\*
\* NameIsNobodys is no rule but says which name the third station uses.
\* FreshEndsAsk includes SpendsNonce, and a configuration with SpendsNonce TRUE
\* and FreshEndsAsk FALSE shows that SpendsNonce is not enough.
\*
\* The numbers are those of issues under urf-knn.68.

EXTENDS Integers, FiniteSets

CONSTANTS
    MaxSent,            \* frames that the peer sends
    MaxAsks,
    Block,              \* counters reserved at a time
    MaxRestarts,        \* the peer's
    MaxStartsOver,      \* times the peer's counter goes back to zero
    MaxHearerRestarts,
    ChecksCounter,
    OnlyBeaconLearns,
    SpendsNonce,
    FreshEndsAsk,
    AsksFirst,
    ReservesFirst,
    SealsEachTry,
    SendsAsSealed,
    ChangesKey,
    ProvesName,
    NameIsNobodys

ASSUME /\ {MaxSent, Block} \subseteq Nat \ {0}
       /\ {MaxAsks, MaxRestarts, MaxStartsOver, MaxHearerRestarts} \subseteq Nat
       /\ {ChecksCounter, OnlyBeaconLearns, SpendsNonce, FreshEndsAsk,
           AsksFirst, ReservesFirst, SealsEachTry, SendsAsSealed, ChangesKey,
           ProvesName, NameIsNobodys} \subseteq BOOLEAN

VARIABLES
    key,            \* the key in use, which both stations change together
    next,           \* the counter of the peer's next frame
    stored,         \* what the peer's file says no frame has used
    sealed,         \* frames sealed and not sent yet
    sent,           \* every frame the peer has sent
    expects,        \* the least counter that is fresh, by the name it is kept
                    \* for: zero where the hearer knows of none
    asked,          \* the nonce that the hearer waits for, or zero
    asks,           \* nonces used so far
    taken,          \* data frames taken
    twice,          \* a data frame was taken again
    restarts, startsOver, hearerRestarts

own == <<key, next, stored, sealed, sent, restarts, startsOver>>
heard == <<expects, asked, asks, taken, twice, hearerRestarts>>
vars == <<own, heard>>

\* Without ProvesName the third station can put a second name on a frame.
Names == {"peer", "other"}

Frame ==
    [id : 1 .. MaxSent, key : 0 .. MaxStartsOver, counter : Nat,
     kind : {"data", "request", "beacon"}, nonce : 0 .. MaxAsks]

TypeOK ==
    /\ key \in 0 .. MaxStartsOver
    /\ next \in Nat
    /\ stored \in Nat
    /\ sealed \subseteq Frame
    /\ sent \subseteq Frame
    /\ expects \in [Names -> Nat]
    /\ asked \in 0 .. asks
    /\ asks \in 0 .. MaxAsks
    /\ taken \subseteq 1 .. MaxSent
    /\ twice \in BOOLEAN
    /\ restarts \in 0 .. MaxRestarts
    /\ startsOver \in 0 .. MaxStartsOver
    /\ hearerRestarts \in 0 .. MaxHearerRestarts

Unused == IF ReservesFirst THEN Block ELSE 0

Init ==
    /\ key = 0
    /\ next = 0
    /\ stored = Unused
    /\ sealed = {}
    /\ sent = {}
    /\ expects = [n \in Names |-> 0]
    /\ asked = 0
    /\ asks = 0
    /\ taken = {}
    /\ twice = FALSE
    /\ restarts = 0
    /\ startsOver = 0
    /\ hearerRestarts = 0

----
\* The peer.

Made == sealed \cup sent

Seal(kind, nonce) ==
    /\ Cardinality(Made) < MaxSent
    /\ stored' = IF ReservesFirst /\ next = stored THEN stored + Block ELSE stored
    /\ LET f == [id |-> Cardinality(Made) + 1, key |-> key,
                 counter |-> next, kind |-> kind, nonce |-> nonce]
       IN IF SendsAsSealed
          THEN sent' = sent \cup {f} /\ UNCHANGED sealed
          ELSE sealed' = sealed \cup {f} /\ UNCHANGED sent
    /\ next' = next + 1
    /\ UNCHANGED <<key, restarts, startsOver, heard>>

\* Without the rule several senders each have a frame sealed, and any of them
\* may send first.
Send(f) ==
    /\ sealed' = sealed \ {f}
    /\ sent' = sent \cup {f}
    /\ UNCHANGED <<key, next, stored, restarts, startsOver, heard>>

\* A second try of a data frame is a Seal like the first.  Without the rule the
\* octets sealed before go out again.
SendAgain ==
    /\ ~SealsEachTry
    /\ Cardinality(Made) < MaxSent
    /\ \E f \in sent :
        /\ f.kind = "data"
        /\ f.key = key
        /\ sent' = sent \cup {[f EXCEPT !.id = Cardinality(Made) + 1]}
    /\ UNCHANGED <<key, next, stored, sealed, restarts, startsOver, heard>>

\* Without the rule the file is written some time after the counter is used.
Store ==
    /\ ~ReservesFirst
    /\ stored < next
    /\ stored' = next
    /\ UNCHANGED <<key, next, sealed, sent, restarts, startsOver, heard>>

\* A crash and an orderly stop are alike: the rest of the block is lost.
Restart ==
    /\ restarts < MaxRestarts
    /\ restarts' = restarts + 1
    /\ next' = stored
    /\ stored' = stored + Unused
    /\ sealed' = {}
    /\ UNCHANGED <<key, sent, startsOver, heard>>

\* The counter goes back to zero, as the specification allows with a new key.
\* packetd does not start without a counter file, so its counter goes back only
\* when the operator begins the file again.
StartOver ==
    /\ startsOver < MaxStartsOver
    /\ startsOver' = startsOver + 1
    /\ key' = IF ChangesKey THEN key + 1 ELSE key
    /\ next' = 0
    /\ stored' = Unused
    /\ sealed' = {}
    /\ UNCHANGED <<sent, restarts, heard>>

----
\* The hearer.

Fresh(f, n) ==
    \/ ~ChecksCounter
    \/ IF expects[n] = 0 THEN ~AsksFirst ELSE f.counter >= expects[n]

\* A beacon that says where the peer's counter is.
Echoes(f, n) == f.kind = "beacon" /\ n = "peer" /\ asked # 0 /\ f.nonce = asked

Learns(f, n) == expects' = [expects EXCEPT ![n] = f.counter + 1]

Take(f) ==
    IF f.kind = "data"
    THEN taken' = taken \cup {f.id} /\ twice' = (twice \/ f.id \in taken)
    ELSE UNCHANGED <<taken, twice>>

HearFresh(f, n) ==
    /\ Fresh(f, n)
    /\ Learns(f, n)
    /\ Take(f)
    /\ asked' = IF n = "peer" /\ (FreshEndsAsk \/ (SpendsNonce /\ Echoes(f, n)))
                THEN 0 ELSE asked
    /\ UNCHANGED asks

\* A station whose name is on a frame that it did not send is asked too, and it
\* answers that it has sent one frame.  That exchange is one step here.
HearStale(f, n) ==
    /\ ~Fresh(f, n)
    /\ UNCHANGED <<taken, twice>>
    /\ CASE Echoes(f, n) ->
              Learns(f, n) /\ asked' = 0 /\ UNCHANGED asks
         [] f.kind = "request" ->
              /\ IF OnlyBeaconLearns THEN UNCHANGED expects ELSE Learns(f, n)
              /\ UNCHANGED <<asked, asks>>
         [] n = "other" ->
              /\ ~NameIsNobodys /\ expects[n] = 0
              /\ expects' = [expects EXCEPT ![n] = 1]
              /\ UNCHANGED <<asked, asks>>
         [] OTHER ->
              /\ asked = 0 /\ asks < MaxAsks
              /\ asks' = asks + 1
              /\ asked' = asks + 1
              /\ UNCHANGED expects

Hear(f, n) ==
    /\ f.key = key
    /\ n = "peer" \/ ~ProvesName
    /\ HearFresh(f, n) \/ HearStale(f, n)
    /\ UNCHANGED <<own, hearerRestarts>>

\* An ask that nobody has answered is forgotten after a while.
Forget ==
    /\ asked # 0
    /\ asked' = 0
    /\ UNCHANGED <<own, expects, asks, taken, twice, hearerRestarts>>

HearerRestart ==
    /\ hearerRestarts < MaxHearerRestarts
    /\ hearerRestarts' = hearerRestarts + 1
    /\ expects' = [n \in Names |-> 0]
    /\ asked' = 0
    /\ UNCHANGED <<own, asks, taken, twice>>

Next ==
    \/ Seal("data", 0)
    \/ Seal("request", 0)
    \/ \E nonce \in 1 .. asks : Seal("beacon", nonce)
    \/ \E f \in sealed : Send(f)
    \/ SendAgain \/ Store \/ Restart \/ StartOver
    \/ \E f \in sent, n \in Names : Hear(f, n)
    \/ Forget \/ HearerRestart

Spec == Init /\ [][Next]_vars

----
TakenOnce == ~twice

CountersOnce ==
    \A f, g \in Made : f.key = g.key /\ f.counter = g.counter => f = g

InOrder ==
    [][\A f \in sent' \ sent, g \in sent :
        f.key = g.key => g.counter < f.counter]_vars

====
