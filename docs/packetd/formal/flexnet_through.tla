---- MODULE flexnet_through ----
\* A connection through a FlexNet node: the link of the station that
\* calls, held unanswered while the node places a link of its own toward
\* the station called, and then joined to it
\* (docs/packetd/design/flexnet.md, "Connections through a node").
\* Matches packetd/src/splice.rs, packetd/src/flexnet/through.rs and
\* on_call in packetd/src/flexnet.rs.
\*
\* The node sends its SABM once.  The far side answers it with UA or DM, or
\* the 4 seconds run out.  The caller may give up while it waits.  Once both
\* links are up, either station may hang up and either link may fail at any
\* time.  Data goes both ways, each piece a number, and a piece that a link
\* took from its station is passed on in order.  The line that names a
\* failed link is the number 0 among the pieces.
\*
\* AX.25 itself is not modeled: a link is up or not, and what is sent on one
\* that is up arrives.  Neither is the choice of the way onward, nor the
\* rewriting of the path.  A link that starts over is left out too, because
\* the node does not tell the other side of it.
\*
\* A station may also send the other a UI frame with the poll bit, which the
\* node sends on and remembers for 30 seconds, unless its table of 64 is
\* full.  A station whose link has ended may send a DM at any time after.
\* Such a DM belongs to no link the node holds.  The node sends it on only
\* if it remembers a poll from the station the DM is for, and then forgets
\* the poll (docs/packetd/design/flexnet.md, "The search").  A station ends
\* its link on any DM from the other end, so a DM that is sent on ends the
\* link of the station it reaches, and what waited for that station is
\* lost.
\*
\* What is checked is safety: the caller is answered with UA only while the
\* far link is up, with DM only when the far side ended the call, and not at
\* all after silence; what a station sent before its link ended reaches the
\* other before that one is disconnected; and so does the line that names a
\* failed link; a DM from the other end reaches only a station that polled,
\* and one poll lets one DM through.  And liveness: once either link has
\* ended, the other does.
\* Fault seeds bugs: a caller answered before the far side
\* (flexnet_through_answers_early.cfg), one that is told DM after silence
\* (flexnet_through_refuses_silence.cfg), a link that is left up when the
\* other has ended (flexnet_through_leaves_other.cfg), one that is
\* disconnected before it has what the other sent
\* (flexnet_through_drops_said.cfg), a failure that is not told
\* (flexnet_through_fails_untold.cfg), a node that sends on every DM that
\* belongs to no link (flexnet_through_sends_on_any_dm.cfg), and one that
\* keeps a poll after the DM that answered it
\* (flexnet_through_keeps_poll.cfg).
\*
\* To check:
\*   tlc -deadlock -config flexnet_through.cfg flexnet_through

EXTENDS Integers, Sequences

CONSTANTS
    Pieces,     \* how many pieces each station writes
    Polls,      \* how many polled UI frames each station sends
    Fault       \* the seeded bug, or "None"

ASSUME Pieces \in Nat
ASSUME Polls \in Nat
ASSUME Fault \in {"None", "AnswersEarly", "RefusesSilence", "LeavesOther",
                  "DropsSaid", "FailsUntold", "SendsOnAnyDM", "KeepsPoll"}

Sides == {"caller", "called"}
Other(s) == IF s = "caller" THEN "called" ELSE "caller"

VARIABLES
    link,       \* each side's link: held, asked, up, closing or gone
    ended,      \* how each link ended, or "no"
    answer,     \* what the node answered the caller's SABM with
    wrote,      \* pieces each station has written
    waiting,    \* what waits to go to each station
    got,        \* what each station has got
    polls,      \* polled UI frames each station has sent
    remembered, \* how many polls of each station the node remembers
    reached     \* DMs from the other end that reached each station

vars == <<link, ended, answer, wrote, waiting, got, polls, remembered, reached>>
search == <<polls, remembered, reached>>

Failure == 0

TypeOK ==
    /\ link \in [Sides -> {"held", "asked", "up", "closing", "gone"}]
    /\ ended \in [Sides -> {"no", "refused", "silent", "hungup", "failed",
                            "byNode", "byDM"}]
    /\ answer \in {"none", "UA", "DM"}
    /\ wrote \in [Sides -> 0..Pieces]
    /\ polls \in [Sides -> 0..Polls]
    /\ remembered \in [Sides -> 0..Polls]
    /\ reached \in [Sides -> 0..(Polls + 1)]

Init ==
    /\ link = [s \in Sides |-> IF s = "caller" THEN "held" ELSE "asked"]
    /\ ended = [s \in Sides |-> "no"]
    /\ answer = "none"
    /\ wrote = [s \in Sides |-> 0]
    /\ waiting = [s \in Sides |-> <<>>]
    /\ got = [s \in Sides |-> <<>>]
    /\ polls = [s \in Sides |-> 0]
    /\ remembered = [s \in Sides |-> 0]
    /\ reached = [s \in Sides |-> 0]

Ends(s, how) ==
    /\ link' = [link EXCEPT ![s] = "gone"]
    /\ ended' = [ended EXCEPT ![s] = how]

\* --- the far side's answer to the SABM -----------------------------------

FarAccepts ==
    /\ link["called"] = "asked"
    /\ link' = [link EXCEPT !["called"] = "up"]
    /\ UNCHANGED <<ended, answer, wrote, waiting, got, search>>

FarRefuses ==
    /\ link["called"] = "asked"
    /\ Ends("called", "refused")
    /\ UNCHANGED <<answer, wrote, waiting, got, search>>

\* T1 of a link with one try runs out.
FarIsSilent ==
    /\ link["called"] = "asked"
    /\ Ends("called", "silent")
    /\ UNCHANGED <<answer, wrote, waiting, got, search>>

\* --- the stations and their links -----------------------------------------

\* The caller's DISC while it waits.  It is answered DM, as any DISC with no
\* link is, which is no answer to the SABM.
CallerGivesUp ==
    /\ link["caller"] = "held"
    /\ Ends("caller", "hungup")
    /\ UNCHANGED <<answer, wrote, waiting, got, search>>

HangsUp(s) ==
    /\ link[s] = "up"
    /\ Ends(s, "hungup")
    /\ UNCHANGED <<answer, wrote, waiting, got, search>>

Fails(s) ==
    /\ link[s] = "up"
    /\ Ends(s, "failed")
    /\ waiting' = IF Fault = "FailsUntold" THEN waiting
                  ELSE [waiting EXCEPT ![Other(s)] = Append(@, Failure)]
    /\ UNCHANGED <<answer, wrote, got, search>>

Writes(s) ==
    /\ link[s] = "up"
    /\ wrote[s] < Pieces
    /\ wrote' = [wrote EXCEPT ![s] = @ + 1]
    /\ waiting' = [waiting EXCEPT ![Other(s)] = Append(@, wrote[s] + 1)]
    /\ UNCHANGED <<link, ended, answer, got, search>>

\* A link the node disconnects comes to its end.
Closes(s) ==
    /\ link[s] = "closing"
    /\ Ends(s, "byNode")
    /\ UNCHANGED <<answer, wrote, waiting, got, search>>

\* --- the search ------------------------------------------------------------

\* A station's UI frame with the poll bit for the other.  The node sends it
\* on, and remembers it unless its table is full.
Polled(s) ==
    /\ polls[s] < Polls
    /\ polls' = [polls EXCEPT ![s] = @ + 1]
    /\ remembered' \in {remembered, [remembered EXCEPT ![s] = @ + 1]}
    /\ UNCHANGED <<link, ended, answer, wrote, waiting, got, reached>>

\* The 30 seconds of a poll run out.
Forgets(s) ==
    /\ remembered[s] > 0
    /\ remembered' = [remembered EXCEPT ![s] = @ - 1]
    /\ UNCHANGED <<link, ended, answer, wrote, waiting, got, polls, reached>>

\* A DM from a station whose link has ended, for the other.  The node sends
\* it on if it remembers a poll from the other, and the other then ends
\* whatever link it has.  Otherwise nothing comes of it.
LateDM(s) ==
    LET t == Other(s) IN
    /\ link[s] = "gone"
    /\ remembered[t] > 0 \/ Fault = "SendsOnAnyDM"
    /\ reached[t] <= Polls
    /\ reached' = [reached EXCEPT ![t] = @ + 1]
    /\ remembered' = IF Fault = "KeepsPoll" \/ remembered[t] = 0 THEN remembered
                     ELSE [remembered EXCEPT ![t] = @ - 1]
    /\ IF link[t] \in {"held", "up"}
       THEN Ends(t, "byDM")
       ELSE UNCHANGED <<link, ended>>
    /\ UNCHANGED <<answer, wrote, waiting, got, polls>>

\* --- the node -------------------------------------------------------------

AnswersUA ==
    /\ link["caller"] = "held"
    /\ \/ link["called"] = "up"
       \/ Fault = "AnswersEarly" /\ link["called"] = "asked"
    /\ link' = [link EXCEPT !["caller"] = "up"]
    /\ answer' = "UA"
    /\ UNCHANGED <<ended, wrote, waiting, got, search>>

NoAnswer == {"silent", "failed"}

AnswersDM ==
    /\ link["caller"] = "held"
    /\ link["called"] = "gone"
    /\ ended["called"] \notin NoAnswer \/ Fault = "RefusesSilence"
    /\ Ends("caller", "byNode")
    /\ answer' = "DM"
    /\ UNCHANGED <<wrote, waiting, got, search>>

LetsGo ==
    /\ link["caller"] = "held"
    /\ link["called"] = "gone"
    /\ ended["called"] \in NoAnswer
    /\ Ends("caller", "byNode")
    /\ UNCHANGED <<answer, wrote, waiting, got, search>>

Passes(s) ==
    /\ link[s] = "up"
    /\ waiting[s] # <<>>
    /\ got' = [got EXCEPT ![s] = Append(@, Head(waiting[s]))]
    /\ waiting' = [waiting EXCEPT ![s] = Tail(@)]
    /\ UNCHANGED <<link, ended, answer, wrote, search>>

Disconnects(s) ==
    /\ Fault # "LeavesOther"
    /\ link[Other(s)] = "gone"
    /\ link[s] \in {"asked", "up"}
    /\ waiting[s] = <<>> \/ Fault = "DropsSaid"
    /\ link' = [link EXCEPT ![s] = "closing"]
    /\ UNCHANGED <<ended, answer, wrote, waiting, got, search>>

Node ==
    \/ AnswersUA \/ AnswersDM \/ LetsGo
    \/ \E s \in Sides : Passes(s) \/ Disconnects(s)

Next ==
    \/ FarAccepts \/ FarRefuses \/ FarIsSilent
    \/ CallerGivesUp
    \/ \E s \in Sides : HangsUp(s) \/ Fails(s) \/ Writes(s) \/ Closes(s)
    \/ \E s \in Sides : Polled(s) \/ Forgets(s) \/ LateDM(s)
    \/ Node

\* The node does what it can, the 4 seconds run out, and a link that is
\* being disconnected comes to its end.  No station need do anything.
Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(Node)
    /\ WF_vars(FarIsSilent)
    /\ \A s \in Sides : WF_vars(Closes(s))

\* --- what is checked ------------------------------------------------------

AnsweredOnlyWithAFarLink ==
    [][answer = "none" /\ answer' = "UA" => link["called"] = "up"]_vars

SilenceIsNotAnswered == ended["called"] = "silent" => answer = "none"

RefusedOnlyByTheFarSide ==
    [][answer = "none" /\ answer' = "DM"
           => ended["called"] \in {"refused", "hungup"}]_vars

\* What a station got is what the other wrote, in order and with none
\* missing, and the line that names a failed link is last.
InOrder ==
    \A s \in Sides : \A i \in DOMAIN got[s] :
        \/ got[s][i] = i /\ i <= wrote[Other(s)]
        \/ got[s][i] = Failure /\ i = Len(got[s])

DisconnectedAfterWhatWasSent ==
    [][\A s \in Sides :
           link[s] = "up" /\ link'[s] = "closing" => waiting[s] = <<>>]_vars

FailureIsTold ==
    [][\A s \in Sides :
           link[s] = "up" /\ link'[s] = "closing" /\ ended[Other(s)] = "failed"
               => \E i \in DOMAIN got[s] : got[s][i] = Failure]_vars

EndsTogether ==
    \A s \in Sides : (link[s] = "gone") ~> (link[Other(s)] = "gone")

\* A DM from the other end reaches only a station that polled, and no more
\* of them than it sent polls.
OneDMForOnePoll == \A s \in Sides : reached[s] <= polls[s]

====
