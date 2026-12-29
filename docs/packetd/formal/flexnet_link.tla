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
\* What is checked is safety: two nodes that follow the rules never see
\* such a fault (NeverFails), never both hold the turn (OneHolder), and
\* once both have begun there is exactly one turn, held or on its way
\* (OneTurn).  And liveness, given that each node goes on doing what it
\* can: both begin (BothBegin), a node that asked is given the turn
\* (AskedIsGiven), and every change is sent and arrives (AllIsSent).
\*
\* Fault seeds bugs.  "BothStart": each node takes the turn when the
\* exchange begins, whatever its address.  "KeepsTurn": a node that ends
\* its turn with "-" goes on as if it still had it.  "SilentCaller": a
\* node greets first only if it did not call, so two nodes whose calls
\* crossed both wait.  "Rehello": a node greets a second time on a link
\* that is up, as nothing here does; routes already on their way then
\* reach a node that has begun again.
\*
\* To check:
\*   tlc -deadlock -config flexnet_link.cfg flexnet_link

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Changes,    \* how many route changes the two nodes have to send, in all
    Fault       \* the seeded bug, or "None"

ASSUME Changes \in Nat
ASSUME Fault \in {"None", "BothStart", "KeepsTurn", "SilentCaller", "Rehello"}

Nodes == {"lower", "higher"}
Other(n) == IF n = "lower" THEN "higher" ELSE "lower"

Turns == {"none", "accumulate", "need", "waiting", "ending"}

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
    regreeted   \* a node greeted a second time (Fault "Rehello")

vars == <<called, greeted, begun, turn, owed, changed, arrived, wire, failed,
          regreeted>>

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

Answered(n) == called[Other(n)]

GreetsFirst(n) ==
    IF Fault = "SilentCaller" THEN ~called[n] ELSE Answered(n)

FirstTurn(n) ==
    IF Fault = "BothStart" \/ n = "lower" THEN "accumulate" ELSE "need"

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
    /\ UNCHANGED <<called, begun, turn, owed, changed, arrived, failed, regreeted>>

\* A route changes at a node, which then has an entry to send.
Change(n) ==
    /\ ~failed
    /\ changed < Changes
    /\ changed' = changed + 1
    /\ owed' = [owed EXCEPT ![n] = @ + 1]
    /\ UNCHANGED <<called, greeted, begun, turn, arrived, wire, failed, regreeted>>

\* A node without the turn asks for it.
Ask(n) ==
    /\ ~failed
    /\ begun[n] /\ greeted[n]
    /\ turn[n] = "need"
    /\ owed[n] > 0
    /\ Send(n, Routes(0, "plus"))
    /\ turn' = [turn EXCEPT ![n] = "waiting"]
    /\ UNCHANGED <<called, greeted, begun, owed, changed, arrived, failed, regreeted>>

\* A node with the turn sends an entry.
Offer(n) ==
    /\ ~failed
    /\ begun[n] /\ greeted[n]
    /\ Holds(n)
    /\ owed[n] > 0
    /\ Send(n, Routes(1, "none"))
    /\ owed' = [owed EXCEPT ![n] = @ - 1]
    /\ UNCHANGED <<called, greeted, begun, turn, changed, arrived, failed, regreeted>>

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
    /\ UNCHANGED <<called, greeted, begun, changed, arrived, failed, regreeted>>

\* A node greets again on a link that is up, and begins again.
Regreet(n) ==
    /\ Fault = "Rehello"
    /\ ~failed
    /\ ~regreeted
    /\ begun[n] /\ greeted[n]
    /\ Send(n, Hello)
    /\ turn' = [turn EXCEPT ![n] = FirstTurn(n)]
    /\ regreeted' = TRUE
    /\ UNCHANGED <<called, greeted, begun, owed, changed, arrived, failed>>

\* What a "+" or a "-" does to the node that reads it: the turn it is
\* left with, or "fault".
After(now, suffix) ==
    CASE suffix = "none" -> now
      [] suffix = "plus" /\ now = "accumulate" -> "ending"
      [] suffix = "minus" /\ now = "waiting" -> "accumulate"
      [] suffix = "minus" /\ now = "need" -> "ending"
      [] OTHER -> "fault"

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
            /\ UNCHANGED <<arrived, failed>>
       ELSE IF ~begun[n]
       THEN UNCHANGED <<begun, turn, arrived, failed>>
       ELSE IF (message.entries > 0 /\ Holds(n))
               \/ After(turn[n], message.suffix) = "fault"
       THEN /\ failed' = TRUE
            /\ UNCHANGED <<begun, turn, arrived>>
       ELSE /\ arrived' = [arrived EXCEPT ![n] = @ + message.entries]
            /\ turn' = [turn EXCEPT ![n] = After(@, message.suffix)]
            /\ UNCHANGED <<begun, failed>>
    /\ UNCHANGED <<called, greeted, owed, changed, regreeted>>

Next ==
    \E n \in Nodes :
        \/ Greet(n) \/ Change(n) \/ Ask(n) \/ Offer(n) \/ Finish(n)
        \/ Regreet(n) \/ Read(n)

Fairness ==
    \A n \in Nodes :
        /\ WF_vars(Greet(n))
        /\ WF_vars(Ask(n))
        /\ WF_vars(Offer(n))
        /\ WF_vars(Finish(n))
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

AllIsSent ==
    <>[](/\ \A n \in Nodes : owed[n] = 0 /\ wire[n] = <<>>
         /\ arrived["lower"] + arrived["higher"] = changed)

====
