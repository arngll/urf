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
\* splice forwards it in order.  The ROSE call's own window and resets
\* are rose_call.tla's; here the call is up or not, and what goes over
\* it arrives.
\*
\* What is checked is safety: a held call is accepted only while its
\* user's link is up; what the user wrote before its link ended has all
\* gone into the call when the splice clears it; and a user whose call
\* was refused before it was up is told why before its link is
\* disconnected.  And liveness: once either side has ended, the other
\* does, given that the splice, the far end and the user's link each
\* go on doing what they can.  Fault seeds one bug for each of the first
\* and the last: a call accepted before its link is up
\* (rose_splice_accepts_early.cfg), and a cleared call that leaves its
\* link up (rose_splice_leaves_link.cfg).
\*
\* To check:
\*   tlc -deadlock -config rose_splice_uplink.cfg rose_splice
\*   tlc -deadlock -config rose_splice_downlink.cfg rose_splice

EXTENDS Integers, Sequences

CONSTANTS
    Uplink,     \* the user called out (TRUE), or is being called (FALSE)
    Pieces,     \* how many pieces each side writes
    Fault       \* the seeded bug, or "None"

ASSUME Uplink \in BOOLEAN
ASSUME Pieces \in Nat
ASSUME Fault \in {"None", "AcceptsEarly", "LeavesLink", "DropsKept"}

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
    userGot     \* what has reached the user

vars == <<link, call, wasUp, told, userWrote, farWrote, toCall, toUser,
          farGot, userGot>>

\* The pieces 1..n, in order.
Seq1(n) == [i \in 1..n |-> i]

Live(s) == s \notin {"closing", "gone"}
CallLive == call \in {"calling", "held", "up"}

TypeOK ==
    /\ link \in LinkStates
    /\ call \in CallStates
    /\ wasUp \in BOOLEAN
    /\ told \in BOOLEAN
    /\ userWrote \in 0..Pieces
    /\ farWrote \in 0..Pieces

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

\* --- the user's link -------------------------------------------------

\* The link placed to the user comes up.
LinkUp ==
    /\ link = "placing"
    /\ link' = "up"
    /\ UNCHANGED <<call, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot>>

\* The user hangs up, or the link fails, or a link being placed or
\* disconnected comes to its end.
LinkEnds ==
    /\ link # "gone"
    /\ link' = "gone"
    /\ UNCHANGED <<call, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot>>

UserWrites ==
    /\ link = "up"
    /\ userWrote < Pieces
    /\ userWrote' = userWrote + 1
    /\ toCall' = Append(toCall, userWrote + 1)
    /\ UNCHANGED <<link, call, wasUp, told, farWrote, toUser, farGot, userGot>>

\* --- the far end ------------------------------------------------------

\* The far end accepts the call this switch placed.
FarAccepts ==
    /\ call = "calling"
    /\ call' = "up"
    /\ wasUp' = TRUE
    /\ UNCHANGED <<link, told, userWrote, farWrote, toCall, toUser, farGot,
                   userGot>>

\* The far end clears the call, or refuses it; either is confirmed.
FarClears ==
    /\ CallLive
    /\ call' = "gone"
    /\ UNCHANGED <<link, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot>>

FarWrites ==
    /\ call = "up"
    /\ farWrote < Pieces
    /\ farWrote' = farWrote + 1
    /\ toUser' = Append(toUser, farWrote + 1)
    /\ UNCHANGED <<link, call, wasUp, told, userWrote, toCall, farGot, userGot>>

\* --- the splice -------------------------------------------------------

\* A held call is accepted once the user's link is up.
Accept ==
    /\ call = "held"
    /\ link = "up" \/ (Fault = "AcceptsEarly" /\ link = "placing")
    /\ call' = "up"
    /\ wasUp' = TRUE
    /\ UNCHANGED <<link, told, userWrote, farWrote, toCall, toUser, farGot,
                   userGot>>

\* What the user wrote goes into the call once it is up.
ToCall ==
    /\ call = "up"
    /\ toCall # <<>>
    /\ farGot' = Append(farGot, Head(toCall))
    /\ toCall' = Tail(toCall)
    /\ UNCHANGED <<link, call, wasUp, told, userWrote, farWrote, toUser,
                   userGot>>

\* What the far end wrote goes to the user while the link is up.
ToUser ==
    /\ link = "up"
    /\ toUser # <<>>
    /\ userGot' = Append(userGot, Head(toUser))
    /\ toUser' = Tail(toUser)
    /\ UNCHANGED <<link, call, wasUp, told, userWrote, farWrote, toCall,
                   farGot>>

\* The user's link is gone: the call is cleared, once what the user
\* wrote has gone into it (the session's goodbye).  A call not yet
\* accepted waits for the CALL ACCEPTED to send it (Call::goodbye,
\* ukza-831.96.66), and only T1 drops it (CallTimesOut).
Clear ==
    /\ link = "gone"
    /\ CallLive
    /\ call \in {"calling", "up"} => toCall = <<>>
    /\ call' = "clearing"
    /\ UNCHANGED <<link, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot>>

\* T1 runs out on the CALL REQUEST: the call is cleared, and what the
\* user wrote for it is dropped with it.
CallTimesOut ==
    /\ call = "calling"
    /\ call' = "clearing"
    /\ UNCHANGED <<link, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot>>

\* The far end confirms the clear.
Confirmed ==
    /\ call = "clearing"
    /\ call' = "gone"
    /\ UNCHANGED <<link, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot>>

\* The call is gone: a user whose call was refused before it was up
\* is told why, and then the link is disconnected once what the far
\* end wrote has reached the user.
Tell ==
    /\ call = "gone"
    /\ Uplink /\ ~wasUp /\ ~told
    /\ link = "up"
    /\ told' = TRUE
    /\ UNCHANGED <<link, call, wasUp, userWrote, farWrote, toCall, toUser,
                   farGot, userGot>>

Disconnect ==
    /\ call = "gone"
    /\ Fault # "LeavesLink"
    /\ link \in {"placing", "up"}
    /\ Fault # "DropsKept" => (link = "up" => toUser = <<>>)
    /\ Uplink /\ ~wasUp /\ link = "up" => told
    /\ link' = "closing"
    /\ UNCHANGED <<call, wasUp, told, userWrote, farWrote, toCall, toUser,
                   farGot, userGot>>

Splice == Accept \/ ToCall \/ ToUser \/ Clear \/ Confirmed \/ Tell \/ Disconnect

Next ==
    \/ LinkUp \/ LinkEnds \/ UserWrites
    \/ FarAccepts \/ FarClears \/ FarWrites \/ CallTimesOut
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
    [][call = "up" /\ call' = "clearing" => Len(farGot) = userWrote]_vars

\* A user whose call was refused before it was up is told so before
\* its link is disconnected.
RefusalIsTold ==
    [][link = "up" /\ link' = "closing" /\ Uplink /\ ~wasUp => told]_vars

\* What each side got is what the other wrote, in order, as far as it
\* got.
InOrder ==
    /\ farGot = SubSeq(Seq1(userWrote), 1, Len(farGot))
    /\ userGot = SubSeq(Seq1(farWrote), 1, Len(userGot))

LinkClosedAfterWhatTheFarEndWrote ==
    [][link = "up" /\ link' = "closing" => Len(userGot) = farWrote]_vars

\* Once either side has ended, the other does.
CallEndsTheLink == (call = "gone") ~> (link = "gone")
LinkEndsTheCall == (link = "gone") ~> (call = "gone")

====
