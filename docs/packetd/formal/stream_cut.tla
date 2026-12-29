---- MODULE stream_cut ----
\* A stream circuit: when packetd cuts a frame from the octets a client
\* has written, and how many octets the frame takes.
\*
\* The client of a stream circuit writes octets and packetd decides
\* where each frame is cut.  The rules are in
\* docs/packetd/design/stream-circuits.md, "When a frame is cut" and
\* "Flush".  packetd keeps the unsent octets as octets and cuts a frame
\* only when the link can send one.  If it holds at least the effective
\* packet size it cuts a frame of exactly that size.  What is less than
\* a frame, the remainder, goes whole, and only when one of four things
\* is so: nothing has been written for the quiet time, its oldest octet
\* has waited the hold limit, the client has flushed, or the client has
\* ended the stream.
\*
\* There is one client and one link.  The client writes up to
\* MostWritten octets at a time, Octets in all, and may flush and end
\* the stream.  The link opens and closes as it will, which stands for
\* its window filling and emptying and for the channel being busy.
\* Time passes in ticks.
\*
\* Two quantities that the implementation computes are left free here.
\* The effective packet size may become any size from Floor to Ceiling
\* at any moment, and the quiet time may become any number of ticks up
\* to the hold limit at each write.  What is checked therefore holds
\* however the size and the quiet time are computed, so long as they
\* stay in those bounds; their arithmetic is the business of unit tests.
\*
\* A frame that is due leaves before time passes: Tick is not enabled
\* while a frame can be cut.  That is how the model says that packetd
\* acts when a timer runs out and does not wait further.
\*
\* What is checked.  Safety: the frames sent, joined in order, and the
\* octets still held are exactly the octets written (InOrder); no frame
\* is larger than the effective size at the time it was cut
\* (WithinSize); a frame shorter than that size is a whole remainder,
\* cut when the rule allowed (ShortOnlyWhenDue); no frame is cut while
\* the link cannot send (OnlyWhenOpen); while the link can send, no
\* octet waits longer than the hold limit (WaitIsBounded); and while the
\* link can send, octets that the client has flushed do not wait at all
\* (FlushWaitsForNothing).  Liveness, given that time passes and that a
\* closed link opens again: every octet written is sent (AllIsSent).
\*
\* Fault seeds bugs.  "NoWait": a remainder goes whenever the link can
\* send, as when each write is cut as it arrives.  "NoHoldLimit": a
\* remainder waits for the quiet time alone, so a client that keeps
\* writing a little keeps it waiting.  "FlushIgnored": a flush does not
\* send the remainder.  "WhileClosed": frames are cut whether or not the
\* link can send.
\*
\* To check:
\*   tlc -deadlock -config stream_cut.cfg stream_cut

EXTENDS Naturals, Sequences

CONSTANTS
    Octets,         \* how many octets the client writes in all
    MostWritten,    \* the most octets in one write
    Floor,          \* the least the effective packet size may be
    Ceiling,        \* the most: the paclen
    HoldLimit,      \* ticks an octet may wait while the link can send
    Fault           \* "None", or the bug to seed

ASSUME Octets \in Nat /\ MostWritten \in 1..Octets
ASSUME Floor \in Nat /\ Ceiling \in Nat /\ 0 < Floor /\ Floor <= Ceiling
ASSUME HoldLimit \in Nat
ASSUME Fault \in {"None", "NoWait", "NoHoldLimit", "FlushIgnored",
                  "WhileClosed"}

VARIABLES
    written,        \* octets written so far, numbered 1..written
    queue,          \* the unsent octets, oldest first
    air,            \* the octets of the frames sent, joined in order
    last,           \* the frame cut last, as the invariants see it
    size,           \* the effective packet size now
    quiet,          \* the quiet time now, in ticks
    idle,           \* ticks since the last write, up to HoldLimit
    flushed,        \* the last octet the client has flushed
    ended,          \* the client has ended the stream
    open,           \* the link can send
    flush_waited    \* a tick passed with flushed octets unsent and the
                    \* link able to send

vars == <<written, queue, air, last, size, quiet, idle, flushed, ended,
          open, flush_waited>>

\* An unsent octet: its number, the ticks since it was written, and how
\* many of those the link could send in.  Both counts stop one past the
\* hold limit.
Octet(n) == [id |-> n, age |-> 0, ready |-> 0]

Capped(n) == IF n > HoldLimit THEN HoldLimit + 1 ELSE n

Held == Len(queue)

QuietPassed == idle >= quiet
HoldPassed == Held > 0 /\ Head(queue).age >= HoldLimit
FlushOwed == Held > 0 /\ Head(queue).id <= flushed

\* Whether the rule lets a remainder go.
Due == ended \/ FlushOwed \/ HoldPassed \/ QuietPassed

\* Whether the implementation, with its fault, lets a remainder go.
Lets ==
    CASE Fault = "NoWait" -> TRUE
      [] Fault = "NoHoldLimit" -> ended \/ FlushOwed \/ QuietPassed
      [] Fault = "FlushIgnored" -> ended \/ HoldPassed \/ QuietPassed
      [] OTHER -> Due

CanCut ==
    /\ open \/ Fault = "WhileClosed"
    /\ Held > 0
    /\ Held >= size \/ Lets

Init ==
    /\ written = 0
    /\ queue = <<>>
    /\ air = <<>>
    /\ last = [len |-> 0, size |-> Ceiling, left |-> 0, due |-> TRUE,
               open |-> TRUE]
    /\ size = Ceiling
    /\ quiet = 0
    /\ idle = HoldLimit
    /\ flushed = 0
    /\ ended = FALSE
    /\ open = FALSE
    /\ flush_waited = FALSE

\* The client writes n octets.  The quiet time is computed from the
\* intervals between writes, so it is at a write that it changes.
Write(n) ==
    /\ ~ended
    /\ written + n <= Octets
    /\ written' = written + n
    /\ queue' = queue \o [i \in 1..n |-> Octet(written + i)]
    /\ idle' = 0
    /\ quiet' \in 0..HoldLimit
    /\ UNCHANGED <<air, last, size, flushed, ended, open, flush_waited>>

\* The client flushes: what it has written so far is to go at the
\* link's next chance.
Flush ==
    /\ ~ended
    /\ flushed < written
    /\ flushed' = written
    /\ UNCHANGED <<written, queue, air, last, size, quiet, idle, ended,
                   open, flush_waited>>

End ==
    /\ ~ended
    /\ ended' = TRUE
    /\ UNCHANGED <<written, queue, air, last, size, quiet, idle, flushed,
                   open, flush_waited>>

\* The effective packet size moves.
Resize ==
    /\ size' \in (Floor..Ceiling) \ {size}
    /\ UNCHANGED <<written, queue, air, last, quiet, idle, flushed, ended,
                   open, flush_waited>>

Open ==
    /\ ~open
    /\ open' = TRUE
    /\ UNCHANGED <<written, queue, air, last, size, quiet, idle, flushed,
                   ended, flush_waited>>

Close ==
    /\ open
    /\ open' = FALSE
    /\ UNCHANGED <<written, queue, air, last, size, quiet, idle, flushed,
                   ended, flush_waited>>

\* A frame is cut from the oldest octets: one of the effective size
\* where that many are held, and otherwise the whole remainder.
Cut ==
    /\ CanCut
    /\ LET n == IF Held >= size THEN size ELSE Held
       IN /\ air' = air \o [i \in 1..n |-> queue[i].id]
          /\ queue' = SubSeq(queue, n + 1, Held)
          /\ last' = [len |-> n, size |-> size, left |-> Held - n,
                      due |-> Due, open |-> open]
    /\ UNCHANGED <<written, size, quiet, idle, flushed, ended, open,
                   flush_waited>>

\* A tick passes, unless a frame can be cut.
Tick ==
    /\ ~CanCut
    /\ queue' = [i \in 1..Held |->
                    [queue[i] EXCEPT
                        !.age = Capped(@ + 1),
                        !.ready = IF open THEN Capped(@ + 1) ELSE @]]
    /\ idle' = IF idle < HoldLimit THEN idle + 1 ELSE idle
    /\ flush_waited' = (flush_waited \/ (open /\ FlushOwed))
    /\ UNCHANGED <<written, air, last, size, quiet, flushed, ended, open>>

Next ==
    \/ \E n \in 1..MostWritten : Write(n)
    \/ Flush
    \/ End
    \/ Resize
    \/ Open
    \/ Close
    \/ Cut
    \/ Tick

Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(Tick)
    /\ WF_vars(Open)
    /\ SF_vars(Cut)

TypeOK ==
    /\ written \in 0..Octets
    /\ \A i \in 1..Held :
          /\ queue[i].id \in 1..Octets
          /\ queue[i].age \in 0..(HoldLimit + 1)
          /\ queue[i].ready \in 0..(HoldLimit + 1)
    /\ \A i \in 1..Len(air) : air[i] \in 1..Octets
    /\ last.len \in 0..Ceiling
    /\ last.size \in Floor..Ceiling
    /\ last.left \in 0..Octets
    /\ last.due \in BOOLEAN
    /\ last.open \in BOOLEAN
    /\ size \in Floor..Ceiling
    /\ quiet \in 0..HoldLimit
    /\ idle \in 0..HoldLimit
    /\ flushed \in 0..Octets
    /\ ended \in BOOLEAN
    /\ open \in BOOLEAN
    /\ flush_waited \in BOOLEAN

\* Nothing is lost, sent twice or sent out of order.
InOrder ==
    air \o [i \in 1..Held |-> queue[i].id] = [i \in 1..written |-> i]

WithinSize == last.len <= last.size

\* A short frame is the whole of what was held, and went when the rule
\* let a remainder go.
ShortOnlyWhenDue == last.len < last.size => last.due /\ last.left = 0

OnlyWhenOpen == last.open

WaitIsBounded == \A i \in 1..Held : queue[i].ready <= HoldLimit

FlushWaitsForNothing == ~flush_waited

AllIsSent == []<>(Held = 0)

====
