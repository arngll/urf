---- MODULE flexnet_neighbors ----
\* Two FlexNet nodes on one channel that find each other by the frames
\* they send to FLXNET (docs/packetd/design/flexnet.md, "Finding
\* neighbors").
\*
\* Each node announces itself every Period minutes.  A node that hears an
\* announcement from a node it does not list lists it and announces itself
\* once at once.  The node whose address sorts lower, "lo", then places the
\* link, and the other, "hi", waits for it.  A node forgets a listed
\* neighbor after Patience minutes with no link to it and no announcement
\* from it.  After a link attempt that came to nothing, lo tries again
\* Again minutes later.
\*
\* Time is counted in minutes, and both nodes count the same minutes.
\* What takes less than a minute happens before the next one begins: an
\* announcement is heard or lost, a neighbor is listed or forgotten, a
\* link is placed and answered.  lo places a link only when no
\* announcement is still on its way, which is what its short wait before
\* the first SABM is for.
\*
\* A link that lo places is answered whether or not hi lists lo, because a
\* node answers any station that calls it.  If hi does not list lo, hi
\* does not read lo's hello, so the link carries nothing ("plain") and lo
\* leaves it within the minute (flexnet_link.tla has the hello itself).
\*
\* An announcement can be lost, a SABM can go unanswered and a link that
\* is up can fail, each a limited number of times.
\*
\* What is checked: a link that is up goes down only by failing, so a
\* neighbor is never forgotten while its link is up; no more than two
\* announcements are sent at once in answer to one; and the two nodes end
\* with their link up for good, from whatever minute each first announces.
\* Fault seeds bugs: a node that forgets a neighbor by its announcements
\* alone (flexnet_neighbors_counts_announcements.cfg), a node that answers
\* every announcement (flexnet_neighbors_answers_all.cfg), and a lo that
\* keeps a link on which hi says nothing
\* (flexnet_neighbors_keeps_silent_link.cfg).
\*
\* To check:
\*   tlc -config flexnet_neighbors.cfg flexnet_neighbors

EXTENDS Integers

CONSTANTS
    Period,     \* minutes between a node's announcements
    Patience,   \* minutes without a link or an announcement before a
                \* neighbor is forgotten
    Again,      \* minutes before lo places a link again
    Losses,     \* announcements that may be lost
    Failures,   \* SABMs that go unanswered and links that fail
    Fault       \* the seeded bug, or "None"

ASSUME Period \in Nat \ {0}
ASSUME Patience \in Nat \ {0}
ASSUME Again \in Nat \ {0}
ASSUME Losses \in Nat
ASSUME Failures \in Nat
ASSUME Fault \in {"None", "CountsAnnouncements", "AnswersAll",
                  "KeepsSilentLink"}

Nodes == {"lo", "hi"}
Other(n) == IF n = "lo" THEN "hi" ELSE "lo"

VARIABLES
    listed,     \* whether each node lists the other as a neighbor
    silent,     \* minutes each has had no link to and no announcement from
                \* the neighbor it lists
    next,       \* minutes until each node's next announcement
    air,        \* the nodes with an announcement on its way
    link,       \* down, asked (lo's SABM is on its way), plain or up
    retry,      \* minutes until lo places a link
    answers,    \* announcements sent at once since the last one sent
                \* by the clock
    lost,       \* announcements lost so far
    failed      \* SABMs unanswered and links failed so far

vars == <<listed, silent, next, air, link, retry, answers, lost, failed>>

TypeOK ==
    /\ listed \in [Nodes -> BOOLEAN]
    /\ silent \in [Nodes -> 0..Patience]
    /\ next \in [Nodes -> 0..Period]
    /\ air \subseteq Nodes
    /\ link \in {"down", "asked", "plain", "up"}
    /\ retry \in 0..Again
    /\ answers \in 0..3
    /\ lost \in 0..Losses
    /\ failed \in 0..Failures

Init ==
    /\ listed = [n \in Nodes |-> FALSE]
    /\ silent = [n \in Nodes |-> 0]
    /\ next \in [Nodes -> 0..(Period - 1)]
    /\ air = {}
    /\ link = "down"
    /\ retry = 0
    /\ answers = 0
    /\ lost = 0
    /\ failed = 0

\* Whether a node has a link to the neighbor it lists.  lo has one from
\* the moment its SABM is answered.  hi takes a link as its neighbor's
\* only if it listed lo when the link came up.
Linked(n) ==
    IF n = "lo" THEN link \in {"plain", "up"} ELSE link = "up"

CountsWhileLinked == Fault = "CountsAnnouncements"

\* --- what happens within a minute -----------------------------------------

Announce(n) ==
    /\ next[n] = 0
    /\ air' = air \cup {n}
    /\ next' = [next EXCEPT ![n] = Period]
    /\ answers' = 0
    /\ UNCHANGED <<listed, silent, link, retry, lost, failed>>

Hear(n) ==
    /\ Other(n) \in air
    /\ LET new == ~listed[n]
           answer == new \/ Fault = "AnswersAll"
       IN  /\ air' = (air \ {Other(n)}) \cup (IF answer THEN {n} ELSE {})
           /\ answers' = IF answer /\ answers < 3 THEN answers + 1 ELSE answers
           /\ listed' = [listed EXCEPT ![n] = TRUE]
           /\ silent' = [silent EXCEPT ![n] = 0]
           /\ retry' = IF new /\ n = "lo" THEN 0 ELSE retry
    /\ UNCHANGED <<next, link, lost, failed>>

Lose(n) ==
    /\ n \in air
    /\ lost < Losses
    /\ air' = air \ {n}
    /\ lost' = lost + 1
    /\ UNCHANGED <<listed, silent, next, link, retry, answers, failed>>

CanPlace ==
    /\ listed["lo"]
    /\ link = "down"
    /\ retry = 0
    /\ air = {}

Place ==
    /\ CanPlace
    /\ link' = "asked"
    /\ UNCHANGED <<listed, silent, next, air, retry, answers, lost, failed>>

Answered ==
    /\ link = "asked"
    /\ IF listed["hi"]
       THEN /\ link' = "up"
            /\ silent' = [n \in Nodes |-> 0]
       ELSE /\ link' = "plain"
            /\ silent' = [silent EXCEPT !["lo"] = 0]
    /\ UNCHANGED <<listed, next, air, retry, answers, lost, failed>>

Unanswered ==
    /\ link = "asked"
    /\ failed < Failures
    /\ link' = "down"
    /\ retry' = Again
    /\ failed' = failed + 1
    /\ UNCHANGED <<listed, silent, next, air, answers, lost>>

CanForget(n) ==
    /\ listed[n]
    /\ silent[n] = Patience
    /\ CountsWhileLinked \/ ~Linked(n)

\* A node that forgets its neighbor drops what it has of a link to it.
Forget(n) ==
    /\ CanForget(n)
    /\ listed' = [listed EXCEPT ![n] = FALSE]
    /\ silent' = [silent EXCEPT ![n] = 0]
    /\ link' = IF n = "lo" \/ link = "up" THEN "down" ELSE link
    /\ UNCHANGED <<next, air, retry, answers, lost, failed>>

Fails ==
    /\ link = "up"
    /\ failed < Failures
    /\ link' = "down"
    /\ retry' = Again
    /\ failed' = failed + 1
    /\ UNCHANGED <<listed, silent, next, air, answers, lost>>

\* --- a minute passes ------------------------------------------------------

Pending ==
    \/ air # {}
    \/ link = "asked"
    \/ CanPlace
    \/ \E n \in Nodes : next[n] = 0 \/ CanForget(n)

Leaves == link = "plain" /\ Fault # "KeepsSilentLink"

Minute ==
    /\ ~Pending
    /\ next' = [n \in Nodes |-> next[n] - 1]
    /\ link' = IF Leaves THEN "down" ELSE link
    /\ retry' = IF Leaves THEN Again
                ELSE IF retry > 0 THEN retry - 1 ELSE 0
    /\ silent' = [n \in Nodes |->
                    IF listed[n] /\ (CountsWhileLinked \/ ~Linked(n))
                    THEN IF silent[n] < Patience THEN silent[n] + 1
                         ELSE Patience
                    ELSE 0]
    /\ UNCHANGED <<listed, air, answers, lost, failed>>

Next ==
    \/ \E n \in Nodes : Announce(n) \/ Hear(n) \/ Lose(n) \/ Forget(n)
    \/ Place \/ Answered \/ Unanswered \/ Fails
    \/ Minute

\* Something always happens: what is pending is done, and then a minute
\* passes.  Nothing need be lost and no link need fail.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* --- what is checked ------------------------------------------------------

LinkedAreKept ==
    [][link = "up" /\ link' # "up" => failed' = failed + 1]_vars

NoStorm == answers <= 2

Joined == <>[](link = "up")

====
