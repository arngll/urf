---- MODULE flexnet_link ----
\* The link between two FlexNet nodes: who greets first, and whose turn it
\* is to send routes.  The rules are in docs/packetd/design/flexnet.md,
\* "The link between two nodes"; they are FluxNet's, read from its source.
\*
\* Two nodes keep one AX.25 link between them and exchange messages on it
\* under PID 0xCE.  The link is reliable and in order, so each direction
\* is a queue here.  Either node may have called, or both at once, and the
\* two SABMs then become one link.
\*
\* A node that answered the other's SABM sends its hello at once.  A node
\* that only called waits for the other's hello and answers it with its
\* own.  When a node has the other's hello the exchange begins for it, and
\* it has the turn if its address sorts lower.
\*
\* Routes go one way at a time.  The node with the turn sends entries as
\* it has them.  The other, when it has entries to send, asks with a
\* routes message that carries no entry and ends in "+", and waits.  The
\* node with the turn then sends every entry it has and ends its last
\* routes message with "-", which gives the turn away.  A node that is
\* given the turn without having asked gives it straight back.  Anything
\* else is a fault of the other end, and the node that sees it drops the
\* link: entries from a node while we hold the turn, a "+" from a node we
\* did not expect one from, a "-" while we hold the turn.
\*
\* A node may be relaxed about its neighbor, as packetd is if the
\* neighbor's line in the configuration says so (flexnet.md, "Neighbors
\* that run (X)Net").  Relaxed has the nodes that are.  Nothing is a fault
\* to such a node.  It learns entries whoever has the turn, and answers a "+"
\* that comes when it does not have the turn with a "-" and no entry, which
\* it owes while it is "granting".  It gives back a "-" that it did not ask
\* for, but only once until the time for that has passed (recent).
\*
\* Heedless has the nodes that take no heed of turns.  Such a node greets
\* at once, whichever end called, and may greet again until it has the
\* other's hello.  It sends entries as it has them and never asks for the
\* turn in order to send them.  It says "+" and "-" on a whim, and Whims
\* bounds how many times it does that or greets again.  It answers every
\* "+" with a "-", and gives back every "-" that it did not ask for.
\*
\* Two things are simpler here than in packetd.  A relaxed node here does
\* not send its own hello again when it is greeted again.  And the time
\* until it may give a "-" back once more passes only while nothing is on
\* the link and neither node has a "-" to send, which takes the other's
\* answer to be quicker than those 600 ticks.
\*
\* What is checked is safety: two nodes that follow the rules never see
\* such a fault (NeverFails), never both hold the turn (OneHolder), and
\* once both have begun there is exactly one turn, held or on its way
\* (OneTurn).  And liveness, given that each node goes on doing what it
\* can: both begin (BothBegin), a node that asked is given the turn
\* (AskedIsGiven), and every change is sent and arrives, after which
\* nothing more is said (AllIsSent).  Between a relaxed node and a heedless
\* one the turn is nobody's for certain, so OneHolder and OneTurn are not
\* asked of them.  A wait for the turn may also end because the neighbor
\* greeted again, so of a relaxed node it is asked that every wait ends
\* (WaitEnds), since a wait without end would fail the link too.
\*
\* Fault seeds bugs.  "BothStart": each node takes the turn when the
\* exchange begins, whatever its address.  "KeepsTurn": a node that ends
\* its turn with "-" goes on as if it still had it.  "SilentCaller": a
\* node greets first only if it did not call, so two nodes whose calls
\* crossed both wait.  "Rehello": a node greets a second time on a link
\* that is up, as nothing here does; routes already on their way then
\* reach a node that has begun again.  "GivesAllBack": a relaxed node gives
\* back every "-" that it did not ask for, however soon after the last.
\*
\* To check:
\*   tlc -deadlock -config flexnet_link.cfg flexnet_link

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Changes,    \* how many route changes the two nodes have to send, in all
    Relaxed,    \* the nodes that are relaxed about the other
    Heedless,   \* the nodes that take no heed of turns
    Whims,      \* how many times heedless nodes say what nothing calls for
    Fault       \* the seeded bug, or "None"

ASSUME Changes \in Nat
ASSUME Whims \in Nat
ASSUME Fault \in {"None", "BothStart", "KeepsTurn", "SilentCaller", "Rehello",
                  "GivesAllBack"}

Nodes == {"lower", "higher"}

ASSUME Relaxed \subseteq Nodes
ASSUME Heedless \subseteq Nodes \ Relaxed

Other(n) == IF n = "lower" THEN "higher" ELSE "lower"

Turns == {"none", "accumulate", "need", "granting", "waiting", "ending"}

Hello == [kind |-> "hello"]
Routes(entries, suffix) == [kind |-> "routes", entries |-> entries, suffix |-> suffix]
Messages == {Hello} \cup
    {Routes(e, s) : e \in 0..1, s \in {"none", "plus", "minus"}}

VARIABLES
    called,     \* the node sent a SABM that set the link up
    greeted,    \* the node has sent its hello
    begun,      \* the node has the other's hello
    turn,       \* where the node is in the taking of turns
    owed,       \* changes the node has yet to send
    changed,    \* changes there have been, in all
    arrived,    \* entries the node has taken from the other
    wire,       \* what the node has sent and the other has not read
    failed,     \* a node saw a fault of the other end
    regreeted,  \* a node greeted a second time (Fault "Rehello")
    recent,     \* the node gave back a "-" it did not ask for, not long ago
    whims       \* times a heedless node said what nothing called for

vars == <<called, greeted, begun, turn, owed, changed, arrived, wire, failed,
          regreeted, recent, whims>>

TypeOK ==
    /\ called \in [Nodes -> BOOLEAN]
    /\ greeted \in [Nodes -> BOOLEAN]
    /\ begun \in [Nodes -> BOOLEAN]
    /\ turn \in [Nodes -> Turns]
    /\ owed \in [Nodes -> 0..Changes]
    /\ changed \in 0..Changes
    /\ arrived \in [Nodes -> 0..Changes]
    /\ wire \in [Nodes -> Seq(Messages)]
    /\ failed \in BOOLEAN
    /\ regreeted \in BOOLEAN
    /\ recent \in [Nodes -> BOOLEAN]
    /\ whims \in 0..Whims

\* The link is up, set up by one node's SABM or by both.
Init ==
    /\ called \in {c \in [Nodes -> BOOLEAN] : \E n \in Nodes : c[n]}
    /\ greeted = [n \in Nodes |-> FALSE]
    /\ begun = [n \in Nodes |-> FALSE]
    /\ turn = [n \in Nodes |-> "none"]
    /\ owed = [n \in Nodes |-> 0]
    /\ changed = 0
    /\ arrived = [n \in Nodes |-> 0]
    /\ wire = [n \in Nodes |-> <<>>]
    /\ failed = FALSE
    /\ regreeted = FALSE
    /\ recent = [n \in Nodes |-> FALSE]
    /\ whims = 0

Answered(n) == called[Other(n)]

GreetsFirst(n) ==
    \/ n \in Heedless
    \/ IF Fault = "SilentCaller" THEN ~called[n] ELSE Answered(n)

FirstTurn(n) ==
    IF n \in Heedless THEN "need"
    ELSE IF Fault = "BothStart" \/ n = "lower" THEN "accumulate" ELSE "need"

Holds(n) == turn[n] \in {"accumulate", "ending"}

Send(n, message) == wire' = [wire EXCEPT ![n] = Append(@, message)]

\* A node sends its hello: at once if it greets first, and otherwise once
\* it has the other's.
Greet(n) ==
    /\ ~failed
    /\ ~greeted[n]
    /\ GreetsFirst(n) \/ begun[n]
    /\ Send(n, Hello)
    /\ greeted' = [greeted EXCEPT ![n] = TRUE]
    /\ UNCHANGED <<called, begun, turn, owed, changed, arrived, failed, regreeted,
                   recent, whims>>

\* A route changes at a node, which then has an entry to send.
Change(n) ==
    /\ ~failed
    /\ changed < Changes
    /\ changed' = changed + 1
    /\ owed' = [owed EXCEPT ![n] = @ + 1]
    /\ UNCHANGED <<called, greeted, begun, turn, arrived, wire, failed, regreeted,
                   recent, whims>>

\* A node without the turn asks for it.
Ask(n) ==
    /\ ~failed
    /\ n \notin Heedless
    /\ begun[n] /\ greeted[n]
    /\ turn[n] = "need"
    /\ owed[n] > 0
    /\ Send(n, Routes(0, "plus"))
    /\ turn' = [turn EXCEPT ![n] = "waiting"]
    /\ UNCHANGED <<called, greeted, begun, owed, changed, arrived, failed, regreeted,
                   recent, whims>>

\* A node with the turn sends an entry, and a heedless one does whoever has
\* the turn.
Offer(n) ==
    /\ ~failed
    /\ begun[n] /\ greeted[n]
    /\ Holds(n) \/ n \in Heedless
    /\ owed[n] > 0
    /\ Send(n, Routes(1, "none"))
    /\ owed' = [owed EXCEPT ![n] = @ - 1]
    /\ UNCHANGED <<called, greeted, begun, turn, changed, arrived, failed, regreeted,
                   recent, whims>>

\* A node that was asked for the turn, or was given it unasked, ends its
\* turn once it has at most one entry left to send, and sends that one
\* with the "-".
Finish(n) ==
    /\ ~failed
    /\ begun[n] /\ greeted[n]
    /\ turn[n] = "ending"
    /\ owed[n] <= 1
    /\ Send(n, Routes(owed[n], "minus"))
    /\ owed' = [owed EXCEPT ![n] = 0]
    /\ turn' = [turn EXCEPT ![n] =
                    IF Fault = "KeepsTurn" THEN "accumulate" ELSE "need"]
    /\ UNCHANGED <<called, greeted, begun, changed, arrived, failed, regreeted,
                   recent, whims>>

\* A relaxed node answers the "+" that came when it did not have the turn.
Grant(n) ==
    /\ ~failed
    /\ begun[n] /\ greeted[n]
    /\ turn[n] = "granting"
    /\ Send(n, Routes(0, "minus"))
    /\ turn' = [turn EXCEPT ![n] = "need"]
    /\ UNCHANGED <<called, greeted, begun, owed, changed, arrived, failed, regreeted,
                   recent, whims>>

\* A heedless node greets again, which it does until it has the other's
\* hello, or says "+" or "-" for no reason, which it does after that.
Whim(n) ==
    /\ ~failed
    /\ n \in Heedless
    /\ greeted[n]
    /\ whims < Whims
    /\ whims' = whims + 1
    /\ \/ /\ ~begun[n]
          /\ Send(n, Hello)
          /\ UNCHANGED turn
       \/ /\ begun[n]
          /\ Send(n, Routes(0, "plus"))
          /\ turn' = [turn EXCEPT ![n] = IF @ = "need" THEN "waiting" ELSE @]
       \/ /\ begun[n]
          /\ Send(n, Routes(0, "minus"))
          /\ UNCHANGED turn
    /\ UNCHANGED <<called, greeted, begun, owed, changed, arrived, failed, regreeted,
                   recent>>

\* The time passes after which a relaxed node may give a "-" back again.
Later(n) ==
    /\ recent[n]
    /\ \A m \in Nodes : wire[m] = <<>> /\ turn[m] \notin {"granting", "ending"}
    /\ recent' = [recent EXCEPT ![n] = FALSE]
    /\ UNCHANGED <<called, greeted, begun, turn, owed, changed, arrived, wire, failed,
                   regreeted, whims>>

\* A node greets again on a link that is up, and begins again.
Regreet(n) ==
    /\ Fault = "Rehello"
    /\ ~failed
    /\ ~regreeted
    /\ begun[n] /\ greeted[n]
    /\ Send(n, Hello)
    /\ turn' = [turn EXCEPT ![n] = FirstTurn(n)]
    /\ regreeted' = TRUE
    /\ UNCHANGED <<called, greeted, begun, owed, changed, arrived, failed,
                   recent, whims>>

\* What a "+" or a "-" does to the node that reads it: the turn it is
\* left with, or "fault".
After(now, suffix) ==
    CASE suffix = "none" -> now
      [] suffix = "plus" /\ now = "accumulate" -> "ending"
      [] suffix = "minus" /\ now = "waiting" -> "accumulate"
      [] suffix = "minus" /\ now = "need" -> "ending"
      [] OTHER -> "fault"

\* A "-" that the node did not ask for.
IsUnasked(n, suffix) ==
    suffix = "minus" /\ turn[n] \in {"need", "granting"}

\* What a "+" or a "-" does to a relaxed node, to which nothing is a fault.
RelaxedAfter(n, suffix) ==
    LET now == turn[n] IN
    IF IsUnasked(n, suffix)
    THEN IF recent[n] /\ Fault /= "GivesAllBack" THEN now ELSE "ending"
    ELSE IF suffix = "plus" /\ now = "need" THEN "granting"
    ELSE IF After(now, suffix) = "fault" THEN now
    ELSE After(now, suffix)

\* What a "+" or a "-" does to a heedless node, whose turn says only
\* whether it waits for a "-" or has one to send.
HeedlessAfter(now, suffix) ==
    CASE suffix = "none" -> now
      [] suffix = "plus" -> "ending"
      [] suffix = "minus" -> IF now = "waiting" THEN "need" ELSE "ending"

TurnAfter(n, suffix) ==
    IF n \in Relaxed THEN RelaxedAfter(n, suffix)
    ELSE IF n \in Heedless THEN HeedlessAfter(turn[n], suffix)
    ELSE After(turn[n], suffix)

IsFault(n, message) ==
    /\ n \notin Relaxed \cup Heedless
    /\ \/ message.entries > 0 /\ Holds(n)
       \/ After(turn[n], message.suffix) = "fault"

\* A node reads the next message from the other.
Read(n) ==
    LET from == Other(n)
        message == Head(wire[from])
    IN
    /\ ~failed
    /\ wire[from] /= <<>>
    /\ wire' = [wire EXCEPT ![from] = Tail(@)]
    /\ IF message.kind = "hello"
       THEN /\ begun' = [begun EXCEPT ![n] = TRUE]
            /\ turn' = [turn EXCEPT ![n] = FirstTurn(n)]
            /\ UNCHANGED <<arrived, failed, recent>>
       ELSE IF ~begun[n]
       THEN UNCHANGED <<begun, turn, arrived, failed, recent>>
       ELSE IF IsFault(n, message)
       THEN /\ failed' = TRUE
            /\ UNCHANGED <<begun, turn, arrived, recent>>
       ELSE /\ arrived' = [arrived EXCEPT ![n] = @ + message.entries]
            /\ turn' = [turn EXCEPT ![n] = TurnAfter(n, message.suffix)]
            /\ recent' = [recent EXCEPT ![n] =
                            @ \/ (n \in Relaxed /\ IsUnasked(n, message.suffix))]
            /\ UNCHANGED <<begun, failed>>
    /\ UNCHANGED <<called, greeted, owed, changed, regreeted, whims>>

Next ==
    \E n \in Nodes :
        \/ Greet(n) \/ Change(n) \/ Ask(n) \/ Offer(n) \/ Finish(n)
        \/ Grant(n) \/ Whim(n) \/ Later(n) \/ Regreet(n) \/ Read(n)

Fairness ==
    \A n \in Nodes :
        /\ WF_vars(Greet(n))
        /\ WF_vars(Ask(n))
        /\ WF_vars(Offer(n))
        /\ WF_vars(Finish(n))
        /\ WF_vars(Grant(n))
        /\ WF_vars(Read(n))

Spec == Init /\ [][Next]_vars /\ Fairness

\* ---- Safety ----

NeverFails == ~failed

OneHolder == ~(Holds("lower") /\ Holds("higher"))

Given(n) ==
    Cardinality({i \in DOMAIN wire[n] :
        wire[n][i].kind = "routes" /\ wire[n][i].suffix = "minus"})

Held(n) == IF Holds(n) THEN 1 ELSE 0

OneTurn ==
    (\A n \in Nodes : begun[n]) =>
        Held("lower") + Held("higher") + Given("lower") + Given("higher") = 1

\* ---- Liveness ----

BothBegin == <>(\A n \in Nodes : begun[n] /\ greeted[n])

AskedIsGiven ==
    \A n \in Nodes : (turn[n] = "waiting") ~> (turn[n] = "accumulate")

WaitEnds ==
    \A n \in Nodes \ Heedless : (turn[n] = "waiting") ~> (turn[n] /= "waiting")

AllIsSent ==
    <>[](/\ \A n \in Nodes : owed[n] = 0 /\ wire[n] = <<>>
         /\ arrived["lower"] + arrived["higher"] = changed)

====
