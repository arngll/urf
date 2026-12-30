---- MODULE rose_splice ----
\* A ROSE switch's user access: a user's AX.25 link spliced to a ROSE
\* call in the ROSE thread (W2VY, "The ROSE X.25 Packet Switch", 1989,
\* Addressing, USERPORT).  Matches src/rose.rs's user calls.
\*
\* Uplink: a user calls a ROSE address through this switch.  The
\* switch has answered the user's SABM at once, so the link is up, and
\* the call is placed, its CALL REQUEST out.  Downlink: a call for this
\* switch's address or coverage that no listener took is held unanswered
\* (Deferred Call Acceptance) while a link is placed to the user on the
\* user port; the call is accepted only once that link is up.
\*
\* The far end may accept or clear the call at any time the call allows,
\* and the user's link may end at any time, the user hanging up or the
\* link failing.  Data goes both ways, each piece a number, and the
\* splice forwards it in order.  The ROSE call's own window is
\* rose_call.tla's; here the call is up or not, and what goes over it
\* arrives unless a reset loses it.
\*
\* Either side may be reset, the user's link by the user's SABM or an
\* FRMR, the call by its neighbor.  A reset may lose the piece that was
\* on its way each way, and the side that hears of it asks the other
\* side to reset, behind what it said before.  A side reset because it
\* was asked says nothing of it, so a reset crosses the splice once.
\* What was written into a call not yet accepted is dropped, since a
\* call has nothing to reset before then (X.25 4.4.3).  A reset is the
\* number 0 among the pieces.  This is the default: with
\* `user_link_resets #false` a reset of the call is not asked of the
\* user's link, and the user is not told of the gap.
\*
\* What is checked is safety: a held call is accepted only while its
\* user's link is up; what the user wrote before its link ended has all
\* gone into the call when the splice clears it; a side that got a piece
\* and then one that is not the next was told of a reset for that gap
\* before the second; and a user whose call was refused before it was up
\* is told why before its link is disconnected.  And liveness: once
\* either side has ended, the other does, given that the splice, the far
\* end and the user's link each go on doing what they can.  Fault seeds bugs: a call accepted before
\* its link is up (rose_splice_accepts_early.cfg), a cleared call that
\* leaves its link up (rose_splice_leaves_link.cfg), and a splice that
\* does not tell one side of the other's reset
\* (rose_splice_reset_untold.cfg).
\*
\* To check:
\*   tlc -deadlock -config rose_splice_uplink.cfg rose_splice
\*   tlc -deadlock -config rose_splice_downlink.cfg rose_splice

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Uplink,     \* the user called out (TRUE), or is being called (FALSE)
    Pieces,     \* how many pieces each side writes
    Resets,     \* how many times a side is reset
    Fault       \* the seeded bug, or "None"

ASSUME Uplink \in BOOLEAN
ASSUME Pieces \in Nat
ASSUME Resets \in Nat
ASSUME Fault \in {"None", "AcceptsEarly", "LeavesLink", "DropsKept",
                  "ResetUntold"}

LinkStates == {"placing", "up", "closing", "gone"}
CallStates == {"calling", "held", "up", "clearing", "gone"}

VARIABLES
    link,       \* the user's AX.25 link
    call,       \* the ROSE call
    wasUp,      \* the call has been up
    told,       \* the user has been told why its call was refused
    userWrote,  \* pieces the user has written
    farWrote,   \* pieces the far end has written
    toCall,     \* what the user wrote, waiting to go into the call
    toUser,     \* what the far end wrote, waiting to go to the user
    farGot,     \* what has gone over the call to the far end
    userGot,    \* what has reached the user
    resets      \* resets so far

vars == <<link, call, wasUp, told, userWrote, farWrote, toCall, toUser,
          farGot, userGot, resets>>

Reset == 0

\* What a side has written once a reset has lost the next `lost` pieces.
AfterLoss(wrote, lost) == IF wrote + lost > Pieces THEN Pieces ELSE wrote + lost

\* q with the reset the splice asks for behind it.
Asked(q) == IF Fault = "ResetUntold" THEN q ELSE Append(q, Reset)

\* What is left of q after the last reset in it.
AfterReset(q) ==
    LET last == CHOOSE i \in DOMAIN q :
                    q[i] = Reset /\ \A j \in DOMAIN q : q[j] = Reset => j <= i
    IN SubSeq(q, last + 1, Len(q))

Live(s) == s \notin {"closing", "gone"}
CallLive == call \in {"calling", "held", "up"}

TypeOK ==
    /\ link \in LinkStates
    /\ call \in CallStates
    /\ wasUp \in BOOLEAN
    /\ told \in BOOLEAN
    /\ userWrote \in 0..Pieces
    /\ farWrote \in 0..Pieces
    /\ resets \in 0..Resets

Init ==
    /\ link = IF Uplink THEN "up" ELSE "placing"
    /\ call = IF Uplink THEN "calling" ELSE "held"
    /\ wasUp = FALSE
    /\ told = FALSE
    /\ userWrote = 0
    /\ farWrote = 0
    /\ toCall = <<>>
    /\ toUser = <<>>
    /\ farGot = <<>>
    /\ userGot = <<>>
    /\ resets = 0

\* --- the user's link -------------------------------------------------

\* The link placed to the user comes up.
LinkUp ==
    /\ link = "placing"
    /\ link' = "up"
    /\ UNCHANGED <<call, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot, resets>>

\* The user hangs up, or the link fails, or a link being placed or
\* disconnected comes to its end.
LinkEnds ==
    /\ link # "gone"
    /\ link' = "gone"
    /\ UNCHANGED <<call, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot, resets>>

UserWrites ==
    /\ link = "up"
    /\ userWrote < Pieces
    /\ userWrote' = userWrote + 1
    /\ toCall' = Append(toCall, userWrote + 1)
    /\ UNCHANGED <<link, call, wasUp, told, farWrote, toUser, farGot, userGot, resets>>

\* The user starts its link over, or an FRMR does, or the link thread does
\* when what the user sent does not make a whole, and the user knows.  What
\* was behind the gap is dropped with the piece that is lost.
LinkResets ==
    /\ link = "up"
    /\ resets < Resets
    /\ resets' = resets + 1
    /\ \E lost \in 0..1 : userWrote' = AfterLoss(userWrote, lost)
    /\ toCall' = Asked(toCall)
    /\ userGot' = Append(userGot, Reset)
    /\ UNCHANGED <<link, call, wasUp, told, farWrote, toUser, farGot>>

\* --- the far end ------------------------------------------------------

\* The far end accepts the call this switch placed.
FarAccepts ==
    /\ call = "calling"
    /\ call' = "up"
    /\ wasUp' = TRUE
    /\ UNCHANGED <<link, told, userWrote, farWrote, toCall, toUser, farGot,
                   userGot, resets>>

\* The far end clears the call, or refuses it; either is confirmed.
FarClears ==
    /\ CallLive
    /\ call' = "gone"
    /\ UNCHANGED <<link, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot, resets>>

FarWrites ==
    /\ call = "up"
    /\ farWrote < Pieces
    /\ farWrote' = farWrote + 1
    /\ toUser' = Append(toUser, farWrote + 1)
    /\ UNCHANGED <<link, call, wasUp, told, userWrote, toCall, farGot, userGot, resets>>

\* The call is reset by its neighbor, and the far end knows.
CallResets ==
    /\ call = "up"
    /\ resets < Resets
    /\ resets' = resets + 1
    /\ \E lost \in 0..1 : farWrote' = AfterLoss(farWrote, lost)
    /\ toUser' = Asked(toUser)
    /\ farGot' = Append(farGot, Reset)
    /\ UNCHANGED <<link, call, wasUp, told, userWrote, toCall, userGot>>

\* --- the splice -------------------------------------------------------

\* A held call is accepted once the user's link is up.
Accept ==
    /\ call = "held"
    /\ link = "up" \/ (Fault = "AcceptsEarly" /\ link = "placing")
    /\ call' = "up"
    /\ wasUp' = TRUE
    /\ UNCHANGED <<link, told, userWrote, farWrote, toCall, toUser, farGot,
                   userGot, resets>>

\* What the user wrote goes into the call once it is up.  A reset there
\* may lose what the far end had on its way.
ToCall ==
    /\ call = "up"
    /\ toCall # <<>>
    /\ farGot' = Append(farGot, Head(toCall))
    /\ toCall' = Tail(toCall)
    /\ \E lost \in IF Head(toCall) = Reset THEN 0..1 ELSE {0} :
           farWrote' = AfterLoss(farWrote, lost)
    /\ UNCHANGED <<link, call, wasUp, told, userWrote, toUser, userGot, resets>>

\* A reset that reaches a call not yet accepted drops what was written
\* before it.
DropUnaccepted ==
    /\ call = "calling"
    /\ \E i \in DOMAIN toCall : toCall[i] = Reset
    /\ toCall' = AfterReset(toCall)
    /\ UNCHANGED <<link, call, wasUp, told, userWrote, farWrote, toUser,
                   farGot, userGot, resets>>

\* What the far end wrote goes to the user while the link is up.  A reset
\* there may lose what the user had on its way.
ToUser ==
    /\ link = "up"
    /\ toUser # <<>>
    /\ userGot' = Append(userGot, Head(toUser))
    /\ toUser' = Tail(toUser)
    /\ \E lost \in IF Head(toUser) = Reset THEN 0..1 ELSE {0} :
           userWrote' = AfterLoss(userWrote, lost)
    /\ UNCHANGED <<link, call, wasUp, told, farWrote, toCall, farGot, resets>>

\* The user's link is gone: the call is cleared, once what the user
\* wrote has gone into it (the session's goodbye).  A call not yet
\* accepted waits for the CALL ACCEPTED to send it (Call::goodbye),
\* and only T1 drops it (CallTimesOut).
Clear ==
    /\ link = "gone"
    /\ CallLive
    /\ call \in {"calling", "up"} => toCall = <<>>
    /\ call' = "clearing"
    /\ UNCHANGED <<link, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot, resets>>

\* T1 runs out on the CALL REQUEST: the call is cleared, and what the
\* user wrote for it is dropped with it.
CallTimesOut ==
    /\ call = "calling"
    /\ call' = "clearing"
    /\ UNCHANGED <<link, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot, resets>>

\* The far end confirms the clear.
Confirmed ==
    /\ call = "clearing"
    /\ call' = "gone"
    /\ UNCHANGED <<link, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot, resets>>

\* The call is gone: a user whose call was refused before it was up
\* is told why, and then the link is disconnected once what the far
\* end wrote has reached the user.
Tell ==
    /\ call = "gone"
    /\ Uplink /\ ~wasUp /\ ~told
    /\ link = "up"
    /\ told' = TRUE
    /\ UNCHANGED <<link, call, wasUp, userWrote, farWrote, toCall, toUser,
                   farGot, userGot, resets>>

Disconnect ==
    /\ call = "gone"
    /\ Fault # "LeavesLink"
    /\ link \in {"placing", "up"}
    /\ Fault # "DropsKept" => (link = "up" => toUser = <<>>)
    /\ Uplink /\ ~wasUp /\ link = "up" => told
    /\ link' = "closing"
    /\ UNCHANGED <<call, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot, resets>>

Splice == Accept \/ ToCall \/ DropUnaccepted \/ ToUser \/ Clear \/ Confirmed \/ Tell \/ Disconnect

Next ==
    \/ LinkUp \/ LinkEnds \/ UserWrites \/ LinkResets
    \/ FarAccepts \/ FarClears \/ FarWrites \/ CallResets \/ CallTimesOut
    \/ Splice

\* The splice does what it can; the far end answers a clear and the
\* link a disconnect, and T1 runs out on a call nobody answers.
\* Neither the far end nor the user need do anything else.
Spec ==
    /\ Init
    /\ [][Next]_vars
    /\ WF_vars(Splice)
    /\ WF_vars(Confirmed)
    /\ WF_vars(CallTimesOut)
    /\ WF_vars(link = "closing" /\ LinkEnds)

\* --- what is checked -----------------------------------------------------

\* A held call is accepted only while its user's link is up.
AcceptedOnlyWithALink ==
    [][call = "held" /\ call' = "up" => link = "up"]_vars

\* The call is cleared for the user's link only once everything the
\* user wrote before its link ended has gone into it, when it was up.
ClearedAfterWhatTheUserWrote ==
    [][call = "up" /\ call' = "clearing" => toCall = <<>>]_vars

\* A user whose call was refused before it was up is told so before
\* its link is disconnected.
RefusalIsTold ==
    [][link = "up" /\ link' = "closing" /\ Uplink /\ ~wasUp => told]_vars

\* What a side got is what the other wrote, in order, and nothing twice.
Ordered(got, wrote) ==
    \A i, j \in DOMAIN got :
        i < j /\ got[i] # Reset /\ got[j] # Reset
            => got[i] < got[j] /\ got[j] <= wrote

InOrder == Ordered(farGot, userWrote) /\ Ordered(userGot, farWrote)

\* A side is told of a reset for each piece missing from between two it
\* got, and before the piece after the gap.  A reset is heard where the
\* side that lost data heard of it, ahead of what it lost at the latest.
Gaps(got) ==
    {i \in DOMAIN got :
        /\ got[i] # Reset
        /\ \E k \in 1..(i - 1) : got[k] # Reset
        /\ \A k \in 1..(i - 1) : got[k] # got[i] - 1}

Told(got) ==
    \A i \in Gaps(got) :
        Cardinality({g \in Gaps(got) : g <= i})
            <= Cardinality({k \in 1..(i - 1) : got[k] = Reset})

LossIsTold == Told(farGot) /\ Told(userGot)

LinkClosedAfterWhatTheFarEndWrote ==
    [][link = "up" /\ link' = "closing" => toUser = <<>>]_vars

\* Once either side has ended, the other does.
CallEndsTheLink == (call = "gone") ~> (link = "gone")
LinkEndsTheCall == (link = "gone") ~> (call = "gone")

====
