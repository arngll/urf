---- MODULE call_handover ----
\* A call that rings, and is handed from one client to another before it is
\* answered (Hand; packet-api.md, "Handing a Call to Another Program").
\*
\* Matches packetd/src/api/ringing.rs (Call::ring, Call::hand,
\* Call::ring_apart, Call::answer), packetd/src/api/handed.rs (Taker::take)
\* and packetd/src/api/endpoint.rs (close).
\*
\* Client 1 bound the endpoint and listens on it.  Handing the call over makes
\* the next client, which holds the call and nothing else, on a connection the
\* provider makes.  The other end of the connection is a file descriptor.  It
\* waits in the first client's descriptor socket until that client reads it,
\* then is with a program that has yet to register, and then the program
\* registers on it.  The new client may hand the call on in its turn.
\*
\* The call rings each client in a ring of its own, ring[c], as the provider
\* gives each client a descriptor of its own for it.  A client may have an
\* answer, a refusal and a hand-over out at once.  The provider takes them in
\* any order, and one it takes once the ring is over is answered ENDED.
\*
\* What is checked:
\*
\*   - OneClientRings and NoRingLost.  While the caller waits and has been
\*     told nothing, the call rings one client, neither none nor two.
\*   - ToldOnce.  The caller is answered once or refused once, whichever
\*     client did it, and never both.
\*   - RingsNoLonger.  The answer time runs on across a hand-over.
\*   - OutlivesFirst.  A call is ended by the end of the client it rings, and
\*     of no other.  Only the client that listens can lose it by closing the
\*     endpoint.
\*   - EndsWithItsClient, CallerGoneEnds and RequestsAnswered, liveness.  The
\*     call ends once nobody can answer it, or the caller has gone, and every
\*     request has a reply, those that crossed a hand-over included.  They
\*     hold though the answer time may never run out: TimedSpec, where it
\*     does, adds RingingEnds, which needs no client to do anything.
\*
\* Time.  left is what remains of the answer time and age is how long the call
\* has rung, in the same ticks.
\*
\* Left out:
\*
\*   - The circuit an answered call becomes, which circuit_lifecycle.tla has.
\*   - The backlog, and what Listen says to the first client.
\*   - An answer refused for its options, which leaves the call as it was, as
\*     a refused hand-over does.
\*   - Two calls at once.  The number in the record says which call a
\*     descriptor belongs to.
\*
\* To check: tlc -deadlock -config call_handover.cfg call_handover

EXTENDS Integers, FiniteSets

CONSTANTS
    MaxClients,         \* the call may be handed over MaxClients - 1 times
    AnswerTime,         \* ticks a call may ring
    \* What the provider does, TRUE in packetd.  With one of them FALSE a
    \* configuration shows the property that depends on it violated.
    FirstLetsGo,        \* the ring of the client that handed the call over is over
    TimeRunsOn,         \* a hand-over does not start the answer time again
    RefusalKeeps,       \* a hand-over that is refused leaves the ring as it was
    OwnEndOnly,         \* the first client's end, or its endpoint's, does not
                        \* end a call that was handed over
    SeesUnregistered,   \* a connection that closes before Register ends its client
    CallerFollowed,     \* the caller is still listened to after a hand-over
    AnswersQueued       \* a request that waited while the call was handed over
                        \* is answered

ASSUME MaxClients >= 2
ASSUME AnswerTime >= 1
ASSUME FirstLetsGo \in BOOLEAN
ASSUME TimeRunsOn \in BOOLEAN
ASSUME RefusalKeeps \in BOOLEAN
ASSUME OwnEndOnly \in BOOLEAN
ASSUME SeesUnregistered \in BOOLEAN
ASSUME CallerFollowed \in BOOLEAN
ASSUME AnswersQueued \in BOOLEAN

Clients == 1..MaxClients
First == 1
Kinds == {"answer", "reject", "hand"}

VARIABLES
    client,     \* [Clients -> ClientStates]
    ring,       \* [Clients -> RingStates]
    asks,       \* [Clients -> SUBSET Kinds]: requests with no reply yet
    open,       \* the endpoint the call came to is open
    caller,     \* "waiting", or "gone" once it has given up
    accepts,    \* times the caller was told the call is accepted
    refusals,   \* times the caller was told the call is refused
    left,       \* what remains of the answer time
    age         \* how long the call has rung

vars == <<client, ring, asks, open, caller, accepts, refusals, left, age>>

\* unread: its connection waits in the descriptor socket of the client before.
\* passed: a program has the connection and has not registered.
\* closed: the connection closed before a program registered.
\* gone: it registered, and has ended.
ClientStates == {"none", "unread", "passed", "registered", "closed", "gone"}

\* failed: it was being answered, and the caller had gone.
\* reaped: its client, or the endpoint, ended.
\* abandoned: the caller gave up.
RingStates == {"none", "ringing", "answering", "answered", "failed", "rejected",
               "unanswered", "reaped", "abandoned", "handed"}

Live(c) == ring[c] \in {"ringing", "answering"}
Over(c) == ring[c] # "none" /\ ~Live(c)
Ended(c) == client[c] \in {"closed", "gone"}

Told == accepts + refusals

Init ==
    /\ client = [c \in Clients |-> IF c = First THEN "registered" ELSE "none"]
    /\ ring = [c \in Clients |-> IF c = First THEN "ringing" ELSE "none"]
    /\ asks = [c \in Clients |-> {}]
    /\ open = TRUE
    /\ caller = "waiting"
    /\ accepts = 0
    /\ refusals = 0
    /\ left = AnswerTime
    /\ age = 0

\* ================================================================
\* Clients
\* ================================================================

\* A request made once the ring is over is not modeled: the provider finds it
\* as it finds one that was waiting when the ring ended (SaysEnded).
Ask(c, k) ==
    /\ client[c] = "registered"
    /\ Live(c)
    /\ k \notin asks[c]
    /\ asks' = [asks EXCEPT ![c] = @ \cup {k}]
    /\ UNCHANGED <<client, ring, open, caller, accepts, refusals, left, age>>

\* The client before takes the descriptor out of its descriptor socket.
Reads(c) ==
    /\ c # First
    /\ client[c] = "unread"
    /\ client[c - 1] = "registered"
    /\ client' = [client EXCEPT ![c] = "passed"]
    /\ UNCHANGED <<ring, asks, open, caller, accepts, refusals, left, age>>

Registers(c) ==
    /\ client[c] = "passed"
    /\ client' = [client EXCEPT ![c] = "registered"]
    /\ UNCHANGED <<ring, asks, open, caller, accepts, refusals, left, age>>

\* The connection closes, whether or not a program registered on it.
Ends(c) ==
    /\ client[c] \in {"passed", "registered"}
    /\ client' = [client EXCEPT ![c] = IF @ = "passed" THEN "closed" ELSE "gone"]
    /\ UNCHANGED <<ring, asks, open, caller, accepts, refusals, left, age>>

\* A descriptor nobody read is closed with the socket it waits in.
Unread(c) ==
    /\ c # First
    /\ client[c] = "unread"
    /\ Ended(c - 1)
    /\ client' = [client EXCEPT ![c] = "closed"]
    /\ UNCHANGED <<ring, asks, open, caller, accepts, refusals, left, age>>

\* Close, or the end of the first client's Listen.
Closes ==
    /\ open
    /\ open' = FALSE
    /\ UNCHANGED <<client, ring, asks, caller, accepts, refusals, left, age>>

CallerGivesUp ==
    /\ caller = "waiting"
    /\ Told = 0
    /\ caller' = "gone"
    /\ UNCHANGED <<client, ring, asks, open, accepts, refusals, left, age>>

\* ================================================================
\* The provider
\* ================================================================

\* The ring of c is over, and the caller is refused.
Refuse(c, how) ==
    /\ ring' = [ring EXCEPT ![c] = how]
    /\ refusals' = refusals + 1

TakeAnswer(c) ==
    /\ ring[c] = "ringing"
    /\ "answer" \in asks[c]
    /\ ring' = [ring EXCEPT ![c] = "answering"]
    /\ UNCHANGED <<client, asks, open, caller, accepts, refusals, left, age>>

\* The answer reaches the caller, or finds that it has gone.
Answered(c) ==
    /\ ring[c] = "answering"
    /\ asks' = [asks EXCEPT ![c] = @ \ {"answer"}]
    /\ IF caller = "waiting"
       THEN ring' = [ring EXCEPT ![c] = "answered"] /\ accepts' = accepts + 1
       ELSE ring' = [ring EXCEPT ![c] = "failed"] /\ UNCHANGED accepts
    /\ UNCHANGED <<client, open, caller, refusals, left, age>>

TakeReject(c) ==
    /\ ring[c] = "ringing"
    /\ "reject" \in asks[c]
    /\ asks' = [asks EXCEPT ![c] = @ \ {"reject"}]
    /\ Refuse(c, "rejected")
    /\ UNCHANGED <<client, open, caller, accepts, left, age>>

\* NO_DESCRIPTOR_SOCKET or NO_ROOM.  The record cannot be written to a client
\* that has ended, so its hand-over is refused too.
HandRefused(c) ==
    /\ ring[c] = "ringing"
    /\ "hand" \in asks[c]
    /\ asks' = [asks EXCEPT ![c] = @ \ {"hand"}]
    /\ ring' = IF RefusalKeeps THEN ring ELSE [ring EXCEPT ![c] = "handed"]
    /\ UNCHANGED <<client, open, caller, accepts, refusals, left, age>>

\* The record is written, and the call belongs to the new client.  A client
\* that is ending may have its socket still open when the record is written,
\* so this too may happen to a client that has ended.
Hand(c) ==
    /\ ring[c] = "ringing"
    /\ "hand" \in asks[c]
    /\ c + 1 \in Clients
    /\ client[c + 1] = "none"
    /\ asks' = [asks EXCEPT ![c] = @ \ {"hand"}]
    /\ ring' = [ring EXCEPT ![c] = IF FirstLetsGo THEN "handed" ELSE "ringing",
                            ![c + 1] = "ringing"]
    /\ client' = [client EXCEPT ![c + 1] = "unread"]
    /\ left' = IF TimeRunsOn THEN left ELSE AnswerTime
    /\ UNCHANGED <<open, caller, accepts, refusals, age>>

\* A request that finds the ring over is answered ENDED.
SaysEnded(c, k) ==
    /\ Over(c)
    /\ k \in asks[c]
    /\ AnswersQueued \/ ring[c] # "handed"
    /\ asks' = [asks EXCEPT ![c] = @ \ {k}]
    /\ UNCHANGED <<client, ring, open, caller, accepts, refusals, left, age>>

Unanswered(c) ==
    /\ ring[c] = "ringing"
    /\ left = 0
    /\ Refuse(c, "unanswered")
    /\ UNCHANGED <<client, asks, open, caller, accepts, left, age>>

\* The first client has lost the endpoint, or has ended.
FirstOver == ~open \/ Ended(First)

Reaped(c) ==
    /\ ring[c] = "ringing"
    /\ \/ client[c] = "gone"
       \/ client[c] = "closed" /\ SeesUnregistered
       \/ FirstOver /\ (c = First \/ ~OwnEndOnly)
    /\ Refuse(c, "reaped")
    /\ UNCHANGED <<client, asks, open, caller, accepts, left, age>>

Abandoned(c) ==
    /\ ring[c] = "ringing"
    /\ caller = "gone"
    /\ c = First \/ CallerFollowed
    /\ ring' = [ring EXCEPT ![c] = "abandoned"]
    /\ UNCHANGED <<client, asks, open, caller, accepts, refusals, left, age>>

Tick ==
    /\ \E c \in Clients : ring[c] = "ringing"
    /\ left > 0
    /\ left' = left - 1
    /\ age' = age + 1
    /\ UNCHANGED <<client, ring, asks, open, caller, accepts, refusals>>

Next ==
    \/ Closes
    \/ CallerGivesUp
    \/ Tick
    \/ \E c \in Clients :
        \/ \E k \in Kinds : Ask(c, k) \/ SaysEnded(c, k)
        \/ Reads(c)
        \/ Registers(c)
        \/ Ends(c)
        \/ Unread(c)
        \/ TakeAnswer(c)
        \/ Answered(c)
        \/ TakeReject(c)
        \/ HandRefused(c)
        \/ Hand(c)
        \/ Unanswered(c)
        \/ Reaped(c)
        \/ Abandoned(c)

\* What the provider and the kernel do is done in the end.  Nothing says that
\* a client or the caller does anything, or, but in TimedSpec, that time runs.
Fairness ==
    \A c \in Clients :
        /\ WF_vars(Unread(c))
        /\ WF_vars(TakeAnswer(c))
        /\ WF_vars(Answered(c))
        /\ WF_vars(TakeReject(c))
        /\ WF_vars(HandRefused(c) \/ Hand(c))
        /\ \A k \in Kinds : WF_vars(SaysEnded(c, k))
        /\ WF_vars(Unanswered(c))
        /\ WF_vars(Reaped(c))
        /\ WF_vars(Abandoned(c))

Spec == Init /\ [][Next]_vars /\ Fairness

TimedSpec == Spec /\ WF_vars(Tick)

\* ================================================================
\* Safety
\* ================================================================

TypeOK ==
    /\ client \in [Clients -> ClientStates]
    /\ ring \in [Clients -> RingStates]
    /\ asks \in [Clients -> SUBSET Kinds]
    /\ open \in BOOLEAN
    /\ caller \in {"waiting", "gone"}
    /\ accepts \in Nat
    /\ refusals \in Nat
    /\ left \in 0..AnswerTime
    /\ age \in Nat

OneClientRings == Cardinality({c \in Clients : Live(c)}) <= 1

NoRingLost == caller = "waiting" /\ Told = 0 => \E c \in Clients : Live(c)

ToldOnce == Told <= 1

RingsNoLonger == age <= AnswerTime

OutlivesFirst ==
    \A c \in Clients : ring[c] = "reaped" => Ended(c) \/ (c = First /\ ~open)

\* ================================================================
\* Liveness
\* ================================================================

\* Nobody can answer the call: its client has ended, or no program has the
\* client's connection and none can get it.
Unheard(c) == Ended(c) \/ (client[c] = "unread" /\ Ended(c - 1))

EndsWithItsClient ==
    \A c \in Clients : ring[c] = "ringing" /\ Unheard(c) ~> ring[c] # "ringing"

CallerGoneEnds == caller = "gone" ~> \A c \in Clients : ~Live(c)

RequestsAnswered ==
    \A c \in Clients : \A k \in Kinds : k \in asks[c] ~> k \notin asks[c]

\* For TimedSpec.
RingingEnds == <>(\A c \in Clients : ~Live(c))

====
