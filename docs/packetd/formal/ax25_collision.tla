---- MODULE ax25_collision ----
\* Two stations calling each other at once, over a channel that loses,
\* delays and copies.
\*
\* ax25_negotiation models one station's negotiation against an
\* unconstrained peer, which cannot say what a collision costs: the
\* peer there is not running the state machine.  Here both stations
\* are, so what a collision, a lost frame or a stale one does to the
\* pair can be put to the model instead of argued.
\*
\* Matches protocol/src/ax25/state.rs and link.rs:
\*   Disconnected: on_connect_request, on_sabm, on_sabme,
\*     refuse_connection, on_xid_command, answer_command.
\*   XidAnswered: on_sabm, a second XID answered afresh, anything else
\*     as Disconnected, and the kill timeout.
\*   XidSent: on_xid_response, on_dm, on_xid_command, on_peer_sabm,
\*     on_peer_sabme, on_t1_expired.
\*   Asking<Sabm>, Asking<Sabme>, Asking<Tentative> and Asking<Refused>
\*     (SabmSent, SabmeSent, SabmeTried, SabmeRefused): on_ua,
\*     on_peer_same, on_peer_other, on_dm, on_t1_expired and
\*     on_refusal_waited.
\*   Connected: sabm_on (repeats, answer_again,
\*     on_sabm_after), refuse_connection for a SABME to a
\*     link that does not speak v2.2, the unexpected UA (error C),
\*     on_peer_dm, on_xid_command, and the reading of an I frame.
\* The code says with types what this says with the state Asking and
\* the variables attempt and trial: which request is out.  Version is the
\* operator's word for the peer, per station; two packetd are Auto.
\*
\* What the specification says, and where the model follows something
\* else:
\*
\*   A call negotiates first.  2017, 6.3.2: "Parameter negotiation
\*   occurs only before the connection is made", by XID command and
\*   response, and "the receipt of an XID response from the other
\*   station establishes that both stations are using AX.25 version
\*   2.2 or higher".  So Auto and V22 send XID and ask with the SABM(E)
\*   the answer settles, and a station answers the peer's XID with the
\*   lesser of the two offers and waits in XidAnswered for its SABM(E).
\*   A DM to the XID settles nothing: C5.2 names only FRMR, and a
\*   station with no link answers any command but SABM(E) with DM, so
\*   the call goes on with a tentative SABME.  A DM to that marks it
\*   refused, since it may be a copy of the DM to the XID, and T1 then
\*   sends the SABM unless a UA came first, as Direwolf falls back
\*   (ukza-831.105).
\*
\*   Silence after XidMaxRetries retries is 6.3.2's default set, modulo
\*   8 among it, and read that way it calls for a SABM.  The code does
\*   not read it that way at first, because some stations that take a
\*   SABME answer no XID before a link is up.  AfterSilence says what
\*   the caller sends:
\*
\*     "SABM"             a SABM at once, as 6.3.2 reads.
\*     "SABME"            the tentative SABME, and the call is given up
\*                        when MaxRetries retries of it go unanswered.
\*     "SABME then SABM"  the tentative SABME, and a SABM when
\*                        MaxRetries retries of it go unanswered.  The
\*                        code (SabmeTried::on_silence).
\*
\*   The last SABM reaches a station that ignores a SABME, and it has a
\*   price.  When a frame can outlive a T1 expiry, the UA to a SABME can
\*   arrive after the SABM has gone.  The caller takes it for the SABM's
\*   and runs at modulo 8 while the far end runs at 128.  The code
\*   accepts that, and ax25_collision_late_ua.cfg records it.  It would
\*   hide every other way to the same disagreement, so the
\*   configurations that look for another way use one of the other two
\*   values; the list below says which.
\*
\*   Under V22 a DM or silence fails the call.  The specification has
\*   no retry count for the XID; the code's is its own.  An FRMR to the
\*   XID, and the second XID in LinBPQ's order that follows it, are
\*   ax25_negotiation's: neither station here sends one.
\*
\*   A UA carries no modulus.  4.3.3.2 has the UA to a SABME be
\*   acceptance of modulo 128, so a station takes any UA, while it
\*   asks, as the answer to the request it has out, and its link runs
\*   at the modulus of that request.  The UA a frame from an earlier
\*   request or an earlier call brings is taken the same way; nothing
\*   in a U frame tells them apart.
\*
\*   Collisions.  6.3.6.2's text: "If sent and received SABM(E) ... are
\*   the same, both TNCs send a UA response at the earliest
\*   opportunity, and both devices enter the indicated state.  If ...
\*   different, both TNCs enter the disconnected state and transmit a
\*   DM frame".  The SDL does not agree with the text.  C4.2 has state
\*   1, SABM sent, answer a SABM with UA and stay in state 1, and
\*   answer a SABME with DM and go to state 5; C4.6b has state 5,
\*   SABME sent, answer a SABME with UA and stay, and answer a SABM
\*   with UA, set version 2.0 and go to state 1.  Linux (ax25_std_in.c,
\*   ax25_std_state1_machine) answers either with UA, takes the peer's
\*   modulus and keeps its own request out.  LinBPQ answers a SABM with
\*   UA and stays while its SABM is out (L2Code.c, L2STATE 2, where the
\*   session is not yet active), and takes the peer's SABM as the link
\*   while its XID is out (L2STATE 1).  The code follows the text for
\*   both: for the same request, the request it answers is the link,
\*   the state the command indicates, which departs from the SDL and
\*   LinBPQ (Asking::on_peer_same, ukza-7fy.9.31).  Policy says which of three answers to the same
\*   request is under test:
\*
\*     "Sdl"        our request stays out and T1 sends it again: SDL
\*                  C4.2 and C4.6b, and LinBPQ in L2STATE 2.
\*     "Adopt"      the request we answered is the link: connect at
\*                  once and send ours no more.  The code.
\*     "AdoptOnT1"  our request stays out, and T1 takes the request we
\*                  answered as the link instead of sending ours again.
\*
\*   A SABM(E) on a link that is up starts it over (6.3.3, 6.5), except
\*   one of the link's own kind before the peer's first I frame, which
\*   is the peer asking again because the UA was lost and is answered
\*   again without a reset.  That is LinBPQ's rule (L2Code.c, a SABM on
\*   an existing session, case 4), which counts only an I frame
\*   (SESSACTIVE); the code's (ukza-831.57) counts a supervisory frame
\*   too (heard_numbered, ukza-831.96.77).  The model has no
\*   supervisory frame, so heard here is set only by Data, later than
\*   the code's flag.
\*   Repeats FALSE takes it away, which is what the model and the code
\*   did before: every SABM(E) resets.  A SABME to a link that does not
\*   speak v2.2 is refused with DM and the link comes down.
\*
\*   A UA on a link that is up is error C, reported and nothing else:
\*   "unexpected UA in states 3, 4 or 5" in both editions.
\*
\* What the model leaves out:
\*   DISC and AwaitingRelease.  A link here ends by DM or not at all;
\*   ax25_connected has the release.
\*   The version v22-, and the XID a caller sends on a link that its
\*   own SABME brought up with nothing negotiated (Negotiating).  That
\*   XID does not change the link's modulus.
\*   A port's limit on the tries of one call, which may end the call
\*   before the SABM is reached.
\*   FRMR.  Neither station sends one; Asking takes it as it takes DM,
\*   and XidSent asks once more in LinBPQ's order (ax25_negotiation).
\*   The frame lifetime's SABM(E) copy rule (tx_window.rs repeats).
\*   The channel keeps each direction in order, so a copy of a SABM(E)
\*   always arrives before its sender's first I frame, where the rule
\*   of the link's own kind already answers it.  The code's rule
\*   answers again any SABM(E) of the kind it answered, or of the
\*   link's own kind where a UA brought the link up, for two
\*   lifetime turns, after the peer's numbered frames too and for a
\*   fresh SABM(E) from a peer that called again, where this model
\*   resets.
\*   Sequence numbers and what an XID settles beyond the modulus.  A
\*   sequenced frame is one Data frame, written at the modulus its
\*   sender's link runs; whether it is read at another is the harm.
\*   The strict N(R) check (ukza-gbq) is not credited with catching
\*   such a frame: a frame of one width read at the other can carry an
\*   N(R) inside the window, and the code does not confirm the modulus
\*   either way.
\*
\* The channel.  Each direction is in order and may lose any frame, and
\* under Copies may copy one, the copy following it as old as it, as
\* AXIP and a ring of digipeaters do (ukza-831.107).
\* MaxDelay is how many T1 expiries a frame may outlive in flight:
\* every expiry, at either station, ages what is in flight, and a frame
\* at MaxDelay can only be lost.  MaxDelay 1 is a channel that holds no
\* frame across a T1 expiry, the assumption every retransmission in
\* AX.25 rests on, T1 being longer than the round trip.  MaxDelay 2
\* lets a frame outlive one expiry, which is what a T1 shorter than
\* the round trip, a digipeater path or an AXIP link does: a SABM(E)
\* sent again then crosses the UA to the first.  0 is a channel that
\* may hold a frame for ever.
\*
\* Every UA and DM that ends a wait here answers a SABM(E) or an XID,
\* each sent with P set, so F is set on them and the model leaves P
\* and F out.  A UA or DM with F clear is not an answer (C4.2, C4.6):
\* error D or nothing, and the request stays out (ukza-831.96.32).
\* The DM that answers an I frame with no link copies its P, which
\* packetd never sets on one, so it is DmUnpolled and ends no wait; a
\* link that is up takes it as the peer's DM all the same.
\*
\* Counters make the cost visible: t1s is every T1 expiry, resets is
\* every SABM(E) that started a link over, lost_requests is every
\* SABM(E) the channel dropped, and misread is every sequenced frame
\* read at a width it was not written at.
\*
\* Configurations, each recorded in manifest.json with what it must
\* find.  All run at MaxRetries 2, XidMaxRetries 1, MaxEvents 18 and
\* MaxAir 3, and at AfterSilence "SABME then SABM" unless the entry
\* names another value.
\*   ax25_collision_adopt.cfg           the code, MaxDelay 1;
\*                                      SafetyInvariant and
\*                                      NoResetWithoutLossOrT1 hold.
\*   ax25_collision_adopt_recovers.cfg  the code, MaxDelay 1;
\*                                      NoQuietRecovery is violated:
\*                                      the pair comes up after a lost
\*                                      SABM(E) with no T1 and no reset.
\*   ax25_collision_sdl.cfg,
\*   ax25_collision_adopt_on_t1.cfg     the other two policies, MaxDelay
\*                                      1; both hold, NoQuietRecovery
\*                                      included.
\*   ax25_collision_v20.cfg             the code, MaxDelay 1, B told A
\*                                      is v2.0; holds.
\*   ax25_collision_stale.cfg           MaxDelay 2, AfterSilence "SABME";
\*                                      AgreeOnModulus holds, a station
\*                                      that gives up a call settling
\*                                      for the frame lifetime before
\*                                      the next (ukza-831.96.71); it
\*                                      holds at MaxDelay 3 too.
\*   ax25_collision_stale_unheld.cfg    the same without Hold, and with
\*                                      AfterSilence "SABM";
\*                                      AgreeOnModulus is violated: a
\*                                      DM and a UA answering an
\*                                      abandoned SABME complete the
\*                                      next call.
\*   ax25_collision_stale_one_lifetime.cfg
\*                                      MaxDelay 3, Lifetimes 1,
\*                                      AfterSilence "SABM";
\*                                      AgreeOnModulus is violated: one
\*                                      lifetime is too short a wait.
\*   ax25_collision_misread.cfg         MaxDelay 2, AfterSilence "SABME";
\*                                      NoFrameIsReadAtTheWrongWidth
\*                                      holds, as above.
\*   ax25_collision_misread_unheld.cfg  the same without Hold, and with
\*                                      AfterSilence "SABM";
\*                                      NoFrameIsReadAtTheWrongWidth
\*                                      is violated.
\*   ax25_collision_copies.cfg          MaxDelay 2, Copies, AfterSilence
\*                                      "SABME";
\*                                      SafetyInvariant holds with Hold,
\*                                      and at MaxDelay 3 as well.
\*   ax25_collision_copies_unheld.cfg   the same without Hold, and with
\*                                      AfterSilence "SABM";
\*                                      AgreeOnModulus is violated.
\*   ax25_collision_copies_reset.cfg    Repeats FALSE, MaxDelay 2;
\*                                      NoStaleReset is violated in eight
\*                                      states by a SABM(E) sent again
\*                                      crossing the UA.  With Repeats and
\*                                      Hold it holds at AfterSilence
\*                                      "SABME"; in the code the SABM
\*                                      that follows a late UA still
\*                                      starts the link over, and both
\*                                      ends are then at modulo 8.
\*   ax25_collision_late_ua.cfg         the code, MaxDelay 2;
\*                                      AgreeOnModulus is violated: the
\*                                      UA to a SABME outlives a T1
\*                                      expiry and completes the SABM.
\* The configurations without Hold, and the one with one lifetime, find
\* nothing within these bounds at AfterSilence "SABME".

EXTENDS Integers, Sequences

CONSTANTS
    MaxRetries,         \* N2: T1 retries of a SABM(E) before giving up
    XidMaxRetries,      \* T1 retries of an XID before going on without it
    AfterSilence,       \* what a caller sends after an XID nothing
                        \* answered: "SABM", "SABME" or "SABME then SABM"
    MaxEvents,          \* bound on total events, for a finite model
    MaxAir,             \* frames one station may have in flight
    MaxDelay,           \* T1 expiries a frame in flight may outlive, 0 for
                        \* a channel that may hold one for ever
    VersionA,           \* station A's word for B
    VersionB,           \* station B's word for A
    Repeats,            \* whether a SABM(E) of the link's own kind before
                        \* the peer's first I frame is answered, not a reset
    Hold,               \* whether a station that gives up a request without
                        \* a link waits Lifetimes frame lifetimes before it calls
                        \* again, as a port with one does (ukza-831.96.71)
    Copies,             \* whether the channel copies a frame, as AXIP and a
                        \* ring of digipeaters do (ukza-831.107)
    Policy,
    Lifetimes

Versions == {"Auto", "V20", "V20Plus", "V22"}
Policies == {"Sdl", "Adopt", "AdoptOnT1"}

ASSUME MaxRetries >= 1
ASSUME XidMaxRetries >= 0
ASSUME AfterSilence \in {"SABM", "SABME", "SABME then SABM"}
ASSUME MaxEvents >= 1
ASSUME MaxAir >= 1
ASSUME MaxDelay >= 0
ASSUME VersionA \in Versions
ASSUME VersionB \in Versions
ASSUME Repeats \in BOOLEAN
ASSUME Hold \in BOOLEAN
ASSUME Copies \in BOOLEAN
ASSUME Policy \in Policies
ASSUME Lifetimes \in {1, 2}

Stations == {"A", "B"}
Moduli == {8, 128}
States == {"Disconnected", "Settling", "SettlingLast", "XidAnswered", "XidSent", "Asking", "Connected"}
Kinds == {"Sabm", "Ua", "Dm", "DmUnpolled", "XidCmd", "XidRsp", "Data"}
Frames == [kind: Kinds, m: {0} \cup Moduli, age: 0..MaxDelay, pre: SUBSET Stations]

VARIABLES
    state,          \* per station: link state
    attempt,        \* per station: modulus of the SABM(E) out, in Asking
    trial,          \* per station: of the SABM(E) out, "None", or the
                    \* tentative SABME a DM or silence to our XID drew
                    \* ("Tentative"), or that SABME refused and T1
                    \* awaited ("Refused")
    modulus,        \* per station: the link's modulus, in Connected
    retries,        \* per station: T1 retries of the XID or SABM(E) out
    heard,          \* per station: a sequenced frame was read on this link
    answered,       \* per station: modulus of the peer's SABM(E) answered
                    \* while asking, 0 for none; read by AdoptOnT1
    air,            \* per station: what it has sent and the far end has
                    \* not taken, in order
    misread,        \* sequenced frames read at a width they were not
                    \* written at
    resets,         \* SABM(E)s that started a link over
    stale_resets,   \* resets by a SABM(E) its sender no longer asks with
    lost_requests,  \* SABM(E)s the channel dropped
    t1s,            \* T1 expiries
    events

vars == <<state, attempt, trial, modulus, retries, heard, answered, air, misread,
          resets, stale_resets, lost_requests, t1s, events>>

Other(x) == IF x = "A" THEN "B" ELSE "A"
Version(x) == IF x = "A" THEN VersionA ELSE VersionB

\* Version::speaks_v22.
SpeaksV22(x) == Version(x) # "V20"

\* The match in Disconnected::on_connect_request.
NegotiatesFirst(x) == Version(x) \in {"Auto", "V22"}

\* What XidParams::capabilities offers: modulo 128 where the link would
\* take a SABME.
Capability(x) == IF SpeaksV22(x) THEN 128 ELSE 8

\* What y answers an XID offering m with: the lesser of the two offers
\* (6.3.2).
Lesser(y, m) == IF m = 128 /\ Capability(y) = 128 THEN 128 ELSE 8

Sabm(m) == [kind |-> "Sabm", m |-> m, age |-> 0, pre |-> {}]
Ua == [kind |-> "Ua", m |-> 0, age |-> 0, pre |-> {}]
Dm == [kind |-> "Dm", m |-> 0, age |-> 0, pre |-> {}]
\* The DM that answers an I frame: F copies P, which packetd never sets on
\* one (answer_dm, tx_window.rs), so it ends no wait.
DmUnpolled == [kind |-> "DmUnpolled", m |-> 0, age |-> 0, pre |-> {}]
XidCmd(m) == [kind |-> "XidCmd", m |-> m, age |-> 0, pre |-> {}]
XidRsp(m) == [kind |-> "XidRsp", m |-> m, age |-> 0, pre |-> {}]
Data(m) == [kind |-> "Data", m |-> m, age |-> 0, pre |-> {}]

\* A T1 expiry ages everything in flight.  A frame at MaxDelay has
\* outlived what the channel may hold it for and can only be lost.
Older(f) == IF f.age < MaxDelay THEN [f EXCEPT !.age = @ + 1] ELSE f
Aged(a) == [y \in Stations |-> [i \in 1..Len(a[y]) |-> Older(a[y][i])]]
Timely(f) == MaxDelay = 0 \/ f.age < MaxDelay

Room(x) == Len(air[x]) < MaxAir

\* The channel after y takes the oldest frame x sent, and after y
\* answers it with g.
Taken(x) == [air EXCEPT ![x] = Tail(@)]
Answered(x, y, g) == [Taken(x) EXCEPT ![y] = Append(@, g)]

MaxTries == IF MaxRetries > XidMaxRetries THEN MaxRetries ELSE XidMaxRetries

\* A SABM(E) from x that x no longer asks with: x has come up, given
\* up, or asks for the other modulus now.
\* Which request a station has out: its modulus, and whether it is the
\* tentative SABME.
request == <<attempt, trial>>

Stale(x, f) == ~(state[x] = "Asking" /\ attempt[x] = f.m)

Init ==
    /\ state = [x \in Stations |-> "Disconnected"]
    /\ attempt = [x \in Stations |-> 8]
    /\ trial = [x \in Stations |-> "None"]
    /\ modulus = [x \in Stations |-> 8]
    /\ retries = [x \in Stations |-> 0]
    /\ heard = [x \in Stations |-> FALSE]
    /\ answered = [x \in Stations |-> 0]
    /\ air = [x \in Stations |-> << >>]
    /\ misread = 0
    /\ resets = 0
    /\ stale_resets = 0
    /\ lost_requests = 0
    /\ t1s = 0
    /\ events = 0

Tick == events' = events + 1 /\ events < MaxEvents

counters == <<misread, resets, stale_resets, lost_requests, t1s>>

\* on_connect_request: XID under Auto and V22; under V20 and V20Plus
\* the request the operator has already chosen.
Call(x) ==
    /\ state[x] = "Disconnected"
    /\ Room(x)
    /\ Tick
    /\ retries' = [retries EXCEPT ![x] = 0]
    /\ answered' = [answered EXCEPT ![x] = 0]
    /\ IF NegotiatesFirst(x)
       THEN /\ state' = [state EXCEPT ![x] = "XidSent"]
            /\ air' = [air EXCEPT ![x] = Append(@, XidCmd(Capability(x)))]
            /\ UNCHANGED request
       ELSE LET m == IF Version(x) = "V20" THEN 8 ELSE 128 IN
            /\ state' = [state EXCEPT ![x] = "Asking"]
            /\ attempt' = [attempt EXCEPT ![x] = m]
            /\ trial' = [trial EXCEPT ![x] = "None"]
            /\ air' = [air EXCEPT ![x] = Append(@, Sabm(m))]
    /\ UNCHANGED <<modulus, heard, counters>>

\* The channel drops what a station sent.
\* The channel copies what a station sent: the copy follows the frame,
\* as old as it, so it dies when the frame's lifetime runs out.
Copy(x) ==
    /\ Copies
    /\ Len(air[x]) > 0
    /\ Room(x)
    /\ Tick
    /\ air' = [air EXCEPT ![x] = <<Head(@)>> \o @]
    /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>

Lose(x) ==
    /\ Len(air[x]) > 0
    /\ Tick
    /\ air' = [air EXCEPT ![x] = Tail(@)]
    /\ lost_requests' =
        IF Head(air[x]).kind = "Sabm" THEN lost_requests + 1 ELSE lost_requests
    /\ UNCHANGED <<state, request, modulus, retries, heard, answered, misread,
                   resets, stale_resets, t1s>>

\* A station with a link sends on it, at the modulus its own link runs.
Send(x) ==
    /\ state[x] = "Connected"
    /\ Room(x)
    /\ Tick
    /\ air' = [air EXCEPT ![x] = Append(@, Data(modulus[x]))]
    /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>

\* y comes up at m, answering f with UA or taking a UA as the answer.
Up(y, m) ==
    /\ state' = [state EXCEPT ![y] = "Connected"]
    /\ modulus' = [modulus EXCEPT ![y] = m]
    /\ heard' = [heard EXCEPT ![y] = FALSE]

\* y gives up a request with no link.  Under Hold it settles, and calls
\* no more until nothing either end sent before it gave up is in flight,
\* which is what waiting out the port's frame
\* lifetime buys.
Marked(y, a) == [z \in Stations |-> [i \in 1..Len(a[z]) |-> [a[z][i] EXCEPT !.pre = @ \cup {y}]]]

GiveUp(y, a) ==
    /\ state' = [state EXCEPT ![y] = IF Hold THEN "Settling" ELSE "Disconnected"]
    /\ air' = IF Hold THEN Marked(y, a) ELSE a

\* y asks with SABM(E) at m, a fresh request.
Ask(y, m) ==
    /\ state' = [state EXCEPT ![y] = "Asking"]
    /\ attempt' = [attempt EXCEPT ![y] = m]
    /\ trial' = [trial EXCEPT ![y] = "None"]
    /\ retries' = [retries EXCEPT ![y] = 0]

\* y asks with the tentative SABME that a DM to its XID draws
\* (ukza-831.105), or silence to it.
Try(y) ==
    /\ state' = [state EXCEPT ![y] = "Asking"]
    /\ attempt' = [attempt EXCEPT ![y] = 128]
    /\ trial' = [trial EXCEPT ![y] = "Tentative"]
    /\ retries' = [retries EXCEPT ![y] = 0]

\* y, with no link, takes f.
AtDisconnected(y, x, f) ==
    \/ \* on_sabm, on_sabme: the request is the link, at what it asks.
       /\ f.kind = "Sabm" /\ (f.m = 8 \/ SpeaksV22(y))
       /\ Room(y)
       /\ Up(y, f.m)
       /\ air' = Answered(x, y, Ua)
       /\ UNCHANGED <<request, retries, answered, counters>>
    \/ \* refuse_connection: a SABME to a link that does not speak v2.2.
       \* answer_command: an I frame, a command, with no link to act on,
       \* answered DM with F clear.
       /\ \/ f.kind = "Sabm" /\ f.m = 128 /\ ~SpeaksV22(y)
          \/ f.kind = "Data"
       /\ Room(y)
       /\ air' = Answered(x, y, IF f.kind = "Data" THEN DmUnpolled ELSE Dm)
       /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>
    \/ \* on_xid_command: the lesser of the two offers, and the station
       \* waits in XidAnswered for the SABM(E).
       /\ f.kind = "XidCmd"
       /\ Room(y)
       /\ state' = [state EXCEPT ![y] = "XidAnswered"]
       /\ air' = Answered(x, y, XidRsp(Lesser(y, f.m)))
       /\ UNCHANGED <<request, modulus, retries, heard, answered, counters>>
    \/ \* An answer with no request to go with it.  A UA is errors C and
       \* D (C4.1), reported and nothing else (ukza-831.96.37).
       /\ f.kind \in {"Ua", "Dm", "DmUnpolled", "XidRsp"}
       /\ air' = Taken(x)
       /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>

\* y, settling, takes f and does nothing with it: while the frame
\* lifetime runs, a SABM(E) or an XID from the far end may be one it
\* has given up, and an answer may answer ours.  A far end still
\* calling asks again on its T1.
AtSettling(y, x, f) ==
    /\ air' = Taken(x)
    /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>

\* y, having answered the peer's XID, takes f: the SABM(E) is the link, a
\* second XID is answered afresh, and anything else is the Disconnected
\* state's, there being no link.
AtXidAnswered(y, x, f) ==
    \/ /\ f.kind = "Sabm" /\ (f.m = 8 \/ SpeaksV22(y))
       /\ Room(y)
       /\ Up(y, f.m)
       /\ air' = Answered(x, y, Ua)
       /\ UNCHANGED <<request, retries, answered, counters>>
    \/ /\ f.kind = "XidCmd"
       /\ Room(y)
       /\ air' = Answered(x, y, XidRsp(Lesser(y, f.m)))
       /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>
    \/ /\ \/ f.kind = "Sabm" /\ f.m = 128 /\ ~SpeaksV22(y)
          \/ f.kind = "Data"
       /\ Room(y)
       /\ state' = [state EXCEPT ![y] = "Disconnected"]
       /\ air' = Answered(x, y, IF f.kind = "Data" THEN DmUnpolled ELSE Dm)
       /\ UNCHANGED <<request, modulus, retries, heard, answered, counters>>
    \/ /\ f.kind \in {"Ua", "Dm", "DmUnpolled", "XidRsp"}
       /\ state' = [state EXCEPT ![y] = "Disconnected"]
       /\ air' = Taken(x)
       /\ UNCHANGED <<request, modulus, retries, heard, answered, counters>>

\* y, its XID out, takes f.
AtXidSent(y, x, f) ==
    \/ \* on_xid_response: what both offer is what the SABM(E) asks for.
       /\ f.kind = "XidRsp"
       /\ Room(y)
       /\ LET m == IF f.m = 128 /\ Capability(y) = 128 THEN 128 ELSE 8 IN
          /\ Ask(y, m)
          /\ air' = Answered(x, y, Sabm(m))
       /\ UNCHANGED <<modulus, heard, answered, counters>>
    \/ \* on_dm: a station with no link answering a command it has no
       \* state for, which settles nothing: a tentative SABME.  Under V22
       \* the call fails.
       /\ f.kind = "Dm"
       /\ IF Version(y) = "V22"
          THEN /\ GiveUp(y, Taken(x))
               /\ UNCHANGED <<request, retries>>
          ELSE /\ Room(y)
               /\ Try(y)
               /\ air' = Answered(x, y, Sabm(128))
       /\ UNCHANGED <<modulus, heard, answered, counters>>
    \/ \* on_xid_command: both asked at once; ours is still out.
       /\ f.kind = "XidCmd"
       /\ Room(y)
       /\ air' = Answered(x, y, XidRsp(Lesser(y, f.m)))
       /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>
    \/ \* on_peer_sabm, on_peer_sabme: nothing of ours is out to collide
       \* with, so the request is the link.
       /\ f.kind = "Sabm"
       /\ Room(y)
       /\ Up(y, f.m)
       /\ air' = Answered(x, y, Ua)
       /\ UNCHANGED <<request, retries, answered, counters>>
    \/ /\ f.kind \in {"Ua", "DmUnpolled", "Data"}
       /\ air' = Taken(x)
       /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>

\* y, its SABM(E) out, takes f.
AtAsking(y, x, f) ==
    \/ \* on_ua: any UA is the answer to the request out, at its modulus.
       /\ f.kind = "Ua"
       /\ Up(y, attempt[y])
       /\ air' = Taken(x)
       /\ UNCHANGED <<request, retries, answered, counters>>
    \/ \* on_peer_same: UA, and what becomes of our request is Policy's.
       /\ f.kind = "Sabm" /\ f.m = attempt[y]
       /\ Room(y)
       /\ air' = Answered(x, y, Ua)
       /\ IF Policy = "Adopt"
          THEN Up(y, f.m)
          ELSE UNCHANGED <<state, modulus, heard>>
       /\ answered' =
            IF Policy = "AdoptOnT1" THEN [answered EXCEPT ![y] = f.m] ELSE answered
       /\ UNCHANGED <<request, retries, counters>>
    \/ \* on_peer_other: different requests, and 6.3.6.2's text has both
       \* ends enter the disconnected state and send DM.
       /\ f.kind = "Sabm" /\ f.m # attempt[y]
       /\ Room(y)
       /\ GiveUp(y, Answered(x, y, Dm))
       /\ UNCHANGED <<request, modulus, retries, heard, answered, counters>>
    \/ \* on_dm: the peer refuses the call, and nothing falls back,
       \* unless what it refused is the tentative SABME: then it may be
       \* the version refused or a copy of the DM that answered the
       \* XID, and the request is marked refused for T1 to decide.
       /\ f.kind = "Dm"
       /\ IF trial[y] = "None"
          THEN /\ GiveUp(y, Taken(x))
               /\ UNCHANGED trial
          ELSE /\ trial' = [trial EXCEPT ![y] = "Refused"]
               /\ UNCHANGED state
               /\ air' = Taken(x)
       /\ UNCHANGED <<attempt, modulus, retries, heard, answered, counters>>
    \/ /\ f.kind \in {"XidCmd", "XidRsp", "DmUnpolled", "Data"}
       /\ air' = Taken(x)
       /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>

\* y, with a link, takes f from x.
AtConnected(y, x, f) ==
    \/ \* refuse_connection: a SABME to a link that does not speak v2.2.
       /\ f.kind = "Sabm" /\ f.m = 128 /\ ~SpeaksV22(y)
       /\ Room(y)
       /\ air' = Answered(x, y, Dm)
       /\ state' = [state EXCEPT ![y] = "Disconnected"]
       /\ UNCHANGED <<request, modulus, retries, heard, answered, counters>>
    \/ \* sabm_on: the peer asking again for the link it has, answered
       \* again; any other SABM(E) starts the link over at what it asks.
       /\ f.kind = "Sabm" /\ (f.m = 8 \/ SpeaksV22(y))
       /\ Room(y)
       /\ air' = Answered(x, y, Ua)
       /\ IF Repeats /\ ~heard[y] /\ f.m = modulus[y]
          THEN UNCHANGED <<modulus, heard, resets, stale_resets>>
          ELSE /\ modulus' = [modulus EXCEPT ![y] = f.m]
               /\ heard' = [heard EXCEPT ![y] = FALSE]
               /\ resets' = resets + 1
               /\ stale_resets' =
                    IF Stale(x, f) THEN stale_resets + 1 ELSE stale_resets
       /\ UNCHANGED <<state, request, retries, answered, misread, lost_requests, t1s>>
    \/ \* on_xid_command: answered with what the link runs; the modulus
       \* is not reopened.
       /\ f.kind = "XidCmd"
       /\ Room(y)
       /\ air' = Answered(x, y, XidRsp(modulus[y]))
       /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>
    \/ \* on_peer_dm: the link comes down, whatever F says.
       /\ f.kind \in {"Dm", "DmUnpolled"}
       /\ state' = [state EXCEPT ![y] = "Disconnected"]
       /\ air' = Taken(x)
       /\ UNCHANGED <<request, modulus, retries, heard, answered, counters>>
    \/ \* A sequenced frame, read at the modulus this link runs.
       /\ f.kind = "Data"
       /\ air' = Taken(x)
       /\ heard' = [heard EXCEPT ![y] = TRUE]
       /\ misread' = IF f.m # modulus[y] THEN misread + 1 ELSE misread
       /\ UNCHANGED <<state, request, modulus, retries, answered, resets,
                      stale_resets, lost_requests, t1s>>
    \/ \* The unexpected UA, error C, and an XID response nothing asked
       \* for: reported or dropped, and nothing else.
       /\ f.kind \in {"Ua", "XidRsp"}
       /\ air' = Taken(x)
       /\ UNCHANGED <<state, request, modulus, retries, heard, answered, counters>>

\* The far end takes the oldest frame in flight from x.
Deliver(x) ==
    LET y == Other(x)
        f == Head(air[x])
    IN
    /\ Len(air[x]) > 0
    /\ Timely(f)
    /\ Tick
    /\ CASE state[y] = "Disconnected" -> AtDisconnected(y, x, f)
         [] state[y] \in {"Settling", "SettlingLast"} -> AtSettling(y, x, f)
         [] state[y] = "XidAnswered"  -> AtXidAnswered(y, x, f)
         [] state[y] = "XidSent"      -> AtXidSent(y, x, f)
         [] state[y] = "Asking"       -> AtAsking(y, x, f)
         [] state[y] = "Connected"    -> AtConnected(y, x, f)

\* on_t1_expired, with an XID or a SABM(E) out.  Every expiry ages
\* what is in flight.
T1(x) ==
    /\ state[x] \in {"XidSent", "Asking"}
    /\ Tick
    /\ t1s' = t1s + 1
    /\ \/ \* XidSent: ask again, go on as AfterSilence says, or, under
          \* V22, fail the call.
          /\ state[x] = "XidSent"
          /\ IF retries[x] < XidMaxRetries
             THEN /\ Room(x)
                  /\ retries' = [retries EXCEPT ![x] = @ + 1]
                  /\ air' = [Aged(air) EXCEPT ![x] = Append(@, XidCmd(Capability(x)))]
                  /\ UNCHANGED <<state, request>>
             ELSE IF Version(x) = "V22"
             THEN /\ GiveUp(x, Aged(air))
                  /\ UNCHANGED <<request, retries>>
             ELSE /\ Room(x)
                  /\ IF AfterSilence = "SABM" THEN Ask(x, 8) ELSE Try(x)
                  /\ air' = [Aged(air) EXCEPT ![x] = Append(@,
                                Sabm(IF AfterSilence = "SABM" THEN 8 ELSE 128))]
          /\ UNCHANGED <<modulus, heard, answered>>
       \/ \* Asking: under AdoptOnT1 the request answered is the link;
          \* with the tentative SABME refused, or unanswered at N2 where
          \* AfterSilence has the SABM follow it, the SABM goes;
          \* otherwise ask again, or give up at N2.
          /\ state[x] = "Asking"
          /\ IF Policy = "AdoptOnT1" /\ answered[x] # 0
             THEN /\ Up(x, answered[x])
                  /\ air' = Aged(air)
                  /\ UNCHANGED <<request, retries>>
             ELSE IF \/ trial[x] = "Refused"
                     \/ /\ AfterSilence = "SABME then SABM"
                        /\ trial[x] = "Tentative"
                        /\ retries[x] >= MaxRetries
             THEN /\ Room(x)
                  /\ Ask(x, 8)
                  /\ air' = [Aged(air) EXCEPT ![x] = Append(@, Sabm(8))]
                  /\ UNCHANGED <<modulus, heard>>
             ELSE IF retries[x] >= MaxRetries
             THEN /\ GiveUp(x, Aged(air))
                  /\ UNCHANGED <<request, retries, modulus, heard>>
             ELSE /\ Room(x)
                  /\ retries' = [retries EXCEPT ![x] = @ + 1]
                  /\ air' = [Aged(air) EXCEPT ![x] = Append(@, Sabm(attempt[x]))]
                  /\ UNCHANGED <<state, request, modulus, heard>>
          /\ UNCHANGED answered
    /\ UNCHANGED <<misread, resets, stale_resets, lost_requests>>

\* The frame lifetime runs out on a station that gave up a request:
\* nothing it or the far end sent before it gave up is in flight.
Settle(x) ==
    /\ state[x] = "Settling"
    /\ \A z \in Stations : \A i \in 1..Len(air[z]) : x \notin air[z][i].pre
    /\ Tick
    /\ state' = [state EXCEPT ![x] = IF Lifetimes = 2 THEN "SettlingLast" ELSE "Disconnected"]
    /\ air' = IF Lifetimes = 2 THEN Marked(x, air) ELSE air
    /\ UNCHANGED <<request, modulus, retries, heard, answered, counters>>

SettleLast(x) ==
    /\ state[x] = "SettlingLast"
    /\ \A z \in Stations : \A i \in 1..Len(air[z]) : x \notin air[z][i].pre
    /\ Tick
    /\ state' = [state EXCEPT ![x] = "Disconnected"]
    /\ UNCHANGED <<request, modulus, retries, heard, answered, air, counters>>

\* The port's kill timeout reaps a station that answered an XID and
\* heard no SABM(E): there is no link, and nothing is sent.
Abandon(x) ==
    /\ state[x] = "XidAnswered"
    /\ Tick
    /\ state' = [state EXCEPT ![x] = "Disconnected"]
    /\ UNCHANGED <<request, modulus, retries, heard, answered, air, counters>>

Next ==
    \E x \in Stations :
        \/ Call(x)
        \/ Send(x)
        \/ Lose(x)
        \/ Copy(x)
        \/ Deliver(x)
        \/ T1(x)
        \/ Abandon(x)
        \/ Settle(x)
        \/ SettleLast(x)

Spec == Init /\ [][Next]_vars

\* ================================================================
\* Safety
\* ================================================================

TypeOK ==
    /\ state \in [Stations -> States]
    /\ attempt \in [Stations -> Moduli]
    /\ trial \in [Stations -> {"None", "Tentative", "Refused"}]
    /\ modulus \in [Stations -> Moduli]
    /\ retries \in [Stations -> 0..MaxTries]
    /\ heard \in [Stations -> BOOLEAN]
    /\ answered \in [Stations -> {0} \cup Moduli]
    /\ \A x \in Stations : \A i \in 1..Len(air[x]) : air[x][i] \in Frames
    /\ misread \in 0..MaxEvents
    /\ resets \in 0..MaxEvents
    /\ stale_resets \in 0..MaxEvents
    /\ lost_requests \in 0..MaxEvents
    /\ t1s \in 0..MaxEvents

BothUp == state["A"] = "Connected" /\ state["B"] = "Connected"

\* Two stations that are both up are up at the same modulus.  A pair
\* that disagreed would put an I frame's control field at one width on
\* the air and read it at the other.
AgreeOnModulus == BothUp => modulus["A"] = modulus["B"]

\* The harm itself: whatever the two ends believe, neither reads a
\* sequenced frame at a width it was not written at.
NoFrameIsReadAtTheWrongWidth == misread = 0

\* A request its sender no longer asks with starts nothing over: a
\* SABM(E) sent again because the UA was lost, arriving after the UA
\* that answered the first, costs the link nothing.  LinBPQ's comment
\* names the price otherwise: the signon message a BBS sent first.
NoStaleReset == stale_resets = 0

SafetyInvariant ==
    /\ TypeOK
    /\ AgreeOnModulus
    /\ NoFrameIsReadAtTheWrongWidth
    /\ NoStaleReset

\* ================================================================
\* Questions, asked as invariants that a reachable answer breaks
\* ================================================================

\* Can a reset happen with nothing lost and no T1 expiry?  A policy
\* that invented resets on its own would.
NoResetWithoutLossOrT1 == ~(BothUp /\ lost_requests = 0 /\ t1s = 0 /\ resets > 0)

\* Can the pair come up after a lost SABM(E) with neither a T1 expiry
\* nor a reset?  This is what adopting the request answered buys, and
\* what decided ukza-7fy.9.31.
NoQuietRecovery == ~(BothUp /\ lost_requests > 0 /\ t1s = 0 /\ resets = 0)

====
