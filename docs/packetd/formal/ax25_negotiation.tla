---- MODULE ax25_negotiation ----
\* AX.25 version negotiation: how a link comes to be at a modulus.
\*
\* ax25_connected models data transfer at a constant modulus.  This
\* module models how that modulus is agreed, and the order it is agreed
\* in.  Section 6.3.2 of the 2017 revision: "Parameter negotiation
\* occurs only before the connection is made.  It is accomplished by
\* sending the XID command frame and receiving the XID response
\* frame...  The receipt of an XID response from the other station
\* establishes that both stations are using AX.25 version 2.2 or
\* higher...  A version 2.2 connection is made."  So the XID goes
\* first, and what it settles is what the SABM(E) asks for.
\*
\* The station a call goes to decides how much of that is worth doing,
\* which is what the operator's word for a peer says (ukza-uug):
\*
\*   "Auto"     negotiate, and let the answer decide.  The default.
\*   "V20"      SABM at modulo 8, no XID.  A TNC that ignores a SABME.
\*   "V20Plus"  SABME, no XID.  Linux net/ax25, which takes any SABME
\*              and answers an XID with DM, having no XID code at all.
\*   "V22"      negotiate, and settle for nothing less.
\*
\* Matches protocol/src/ax25/state.rs: on_connect_request; XidSent's
\* on_xid_response, on_frmr, on_dm, on_xid_command, on_peer_sabm,
\* on_peer_sabme and on_t1_expired; SabmSent's, SabmeSent's,
\* SabmeTried's and SabmeRefused's on_ua, on_dm, on_frmr,
\* on_peer_same, on_peer_other and on_t1_expired or on_refusal_waited
\* (one Asking<M>, the command and its modulus being the type M);
\* Disconnected's on_sabm, on_sabme, refuse_connection, on_xid_command
\* and answer_command; XidAnswered's on_sabm; Connected's on_i_frame,
\* on_xid_command and, in link.rs, sabm_on (repeats, answer_again,
\* on_sabm_after, on_sabm_while_connected).
\*
\* Which request is out is the state here, as it is the type there:
\* XidSent, SabmSent, SabmeSent, SabmeTried and SabmeRefused -- the
\* last four Asking<Sabm>, Asking<Sabme>, Asking<Tentative> and
\* Asking<Refused>, the modulus a constant of the marker -- rather
\* than one state with the modulus in a field.  There is one
\* fallback: a SABME asked after a DM to our XID, when nothing was
\* settled (SabmeTried), is marked refused by a DM or FRMR
\* (SabmeRefused) and followed by a SABM when T1 runs out, unless a UA
\* comes first.  Otherwise a station asks for one thing, and a DM to
\* it refuses the call rather than the version.  What that does for
\* the pair, and what it does not, is ax25_collision.tla's to say.
\*
\* The peer is unconstrained: at every step it may answer anything a
\* peer could, or nothing, so every interleaving the code can meet is
\* explored.  What is checked is safety: the link runs at the modulus
\* its SABM(E) settled whatever an XID says afterward, V20 never asks
\* for or takes v2.2, a station that negotiates never has a SABM(E) out
\* that its negotiation did not ask for, and retries are bounded.
\*
\* Where the specification is silent the model follows:
\*   the code, for the XID's retry count (XidMaxRetries), which 6.3.2
\*     does not give;
\*   LinBPQ and Linux, for what a station that will not negotiate
\*     answers an XID with: LinBPQ FRMR, to an XID whose HDLC field it
\*     reads the other way round, so it is asked once more its way; and
\*     Linux, with no XID code, DM.  The second FRMR is 6.3.2's
\*     default set.  The DM says only that the station has no link,
\*     as Linux and JNOS2 answer any command but SABM(E) with none, so
\*     it is asked with SABME, and a refusal of that is the default
\*     set (Direwolf, ax25_link.c, dm_frame in state 5);
\*   LinBPQ, for a SABM(E) of the link's own kind before the peer's
\*     first I frame (L2Code.c, a SABM on an existing session, case 4):
\*     the peer asking again because the UA was lost, answered again
\*     and not a reset (ukza-831.57), where 6.3.3 resets on any; here a
\*     supervisory frame counts as well as an I frame, since a peer
\*     acknowledging our data holds the link (ukza-831.96.77).
\*
\* What the model leaves out: the peer's own state, which is
\* ax25_collision's subject, and so whether the two ends agree; DISC,
\* FRMR on a link that is up, and data transfer, which are
\* ax25_connected's; the frame lifetime's rule for a copy of the
\* SABM(E) the link answered (ukza-831.49), which answers a copy again
\* even after the peer's first I frame; Link::Settling, where on a port
\* with a frame lifetime a call given up waits, taking nothing, and
\* which Disconnected here over-approximates.
\*
\* Two knobs put invariants to the test.  Fallback is the code before
\* ukza-uug: a DM to a SABME, or N2 of them unanswered, and the station
\* asks again with SABM.  Reopen is an XID on a link that is up setting
\* the modulus, which Connected::on_xid_command must not do.  Both are
\* FALSE in ax25_negotiation.cfg, which holds;
\* ax25_negotiation_fallback.cfg violates AsksForWhatWasSettled and
\* ax25_negotiation_reopen.cfg violates ConnectedAtTheAgreedModulus.
\*
\* The values negotiated are out of scope: the window (k), the I field
\* (N1), T1, N2, the reject mode and compression.  What is modelled is
\* the modulus and the order of the exchange; the values are
\* XidParams::negotiate's, whose worked examples in the xid module's
\* tests are their specification, and LinkContext::settle is where the
\* link takes them, T1 and N1 retiming it (ukza-831.96.50).
\*
\* To check: tlc -deadlock -config ax25_negotiation.cfg ax25_negotiation

EXTENDS Integers

CONSTANTS
    MaxRetries,         \* N2: T1 retries of a SABM(E) before giving up
    XidMaxRetries,      \* T1 retries of an XID before a station is taken for v2.0
    MaxEvents,          \* Bound on total events (for a finite model)
    Fallback,           \* whether a refused or unanswered SABME is followed
                        \* by a SABM, as before ukza-uug
    Reopen,             \* whether an XID on a link that is up sets its modulus
    CallTries

ASSUME MaxRetries >= 1
ASSUME XidMaxRetries >= 0
ASSUME MaxEvents >= 1
ASSUME Fallback \in BOOLEAN
ASSUME Reopen \in BOOLEAN
ASSUME CallTries \in Nat

Versions == {"Auto", "V20", "V20Plus", "V22"}
Moduli == {8, 128}
States == {"Disconnected", "XidAnswered", "XidSent", "SabmSent", "SabmeSent",
           "SabmeTried", "SabmeRefused", "Connected"}

VARIABLES
    version,        \* the operator's word for this peer, fixed for a run
    state,          \* link state: which request, if any, is out
    modulus,        \* the link's modulus, in Connected
    agreed,         \* the modulus the SABM(E) that made the link asked
                    \* for: ours, which the peer's UA accepted, or the
                    \* peer's, which we answered
    settled,        \* the modulus the negotiation settled on, ours or
                    \* the answer we gave the peer's, 0 for none
    retries,        \* T1 retries of whatever is out
    order,          \* which way round the HDLC field of the XID out went
    frmrs,          \* FRMRs this call's XIDs have drawn
    heard,          \* whether the peer answered this call's XID
    heard_numbered, \* the peer's I or supervisory frame has been read on this link
    expiries,
    events

asking == <<order, frmrs, heard, expiries>>
vars == <<version, state, modulus, agreed, settled, retries, asking,
          heard_numbered, events>>

\* Whether a link under `v` speaks v2.2 (Version::speaks_v22).
SpeaksV22(v) == v # "V20"

\* Whether a call under `v` opens with an XID (the match in
\* Disconnected::on_connect_request).
NegotiatesFirst(v) == v \in {"Auto", "V22"}

Init ==
    /\ version \in Versions
    /\ state = "Disconnected"
    /\ modulus = 8
    /\ agreed = 8
    /\ settled = 0
    /\ retries = 0
    /\ order = "Figure"
    /\ frmrs = 0
    /\ heard = FALSE
    /\ heard_numbered = FALSE
    /\ expiries = 0
    /\ events = 0

Tick == events' = events + 1 /\ events < MaxEvents

\* on_connect_request: the XID under Auto and V22, and under the other
\* two the request the operator has already chosen.
ConnectRequest ==
    /\ state = "Disconnected"
    /\ Tick
    /\ retries' = 0
    /\ order' = "Figure"
    /\ frmrs' = 0
    /\ heard' = FALSE
    /\ expiries' = 0
    /\ IF NegotiatesFirst(version)
       THEN /\ state' = "XidSent"
            /\ settled' = 0
       ELSE /\ state' = IF version = "V20" THEN "SabmSent" ELSE "SabmeSent"
            /\ settled' = IF version = "V20" THEN 8 ELSE 128
    /\ UNCHANGED <<version, modulus, agreed, heard_numbered>>

\* XidSent::on_xid_response: both stations are v2.2, and what they
\* agree to is what the connection is made with.  A response asking for
\* modulo 8 gets a SABM; one agreeing to 128 gets a SABME.
XidResponded ==
    /\ state = "XidSent"
    /\ Tick
    /\ \E m \in Moduli :
        /\ settled' = m
        /\ state' = IF m = 128 THEN "SabmeSent" ELSE "SabmSent"
    /\ retries' = 0
    /\ UNCHANGED <<version, modulus, agreed, order, frmrs, expiries, heard_numbered>>
    /\ heard' = TRUE

\* XidSent::on_dm: a station with no XID in it at all, or none before a
\* link, answering a command it has no state for, as Linux net/ax25
\* and JNOS2 do.  C5.2 takes only an FRMR to mean v2.0, and a DM
\* settles nothing, so the station is asked with SABME, tentatively:
\* a UA makes the link at modulo 128 (SabmeTried), and a DM or FRMR to
\* it is the version refused, not the call (ukza-831.105).  Under V22
\* the operator said the station negotiates, so the call fails
\* (ukza-831.96.49).
XidDm ==
    /\ state = "XidSent"
    /\ Tick
    /\ retries' = 0
    /\ IF version = "V22"
       THEN state' = "Disconnected"
       ELSE state' = "SabmeTried"
    /\ UNCHANGED <<version, modulus, agreed, settled, asking, heard_numbered>>

\* XidSent::on_frmr.  To an XID in the figure's order it may be LinBPQ,
\* which reads the HDLC field the other way round and refuses what it
\* then cannot find (L2Code.c, ProcessXIDCommand), so it is asked once
\* more its way.  To that one, the station is older than v2.2
\* (4.3.3.2): the default set stands and the connection is made with
\* SABM.  Under V22 the call fails instead (ukza-831.96.49).
XidFrmr ==
    /\ state = "XidSent"
    /\ Tick
    /\ frmrs' = frmrs + 1
    /\ retries' = 0
    /\ IF order = "Figure"
       THEN /\ order' = "Reversed"
            /\ UNCHANGED <<state, settled>>
       ELSE /\ state' = IF version = "V22" THEN "Disconnected" ELSE "SabmSent"
            /\ settled' = IF version = "V22" THEN settled ELSE 8
            /\ UNCHANGED order
    /\ UNCHANGED <<version, modulus, agreed, heard, expiries, heard_numbered>>

\* XidSent::on_t1_expired: ask again, or take silence for v2.0.  A
\* station the operator called V22 and that will not negotiate is a
\* failed call, not a v2.0 link.
CallSpent == CallTries > 0 /\ expiries + 1 >= CallTries

XidT1Expired ==
    /\ state = "XidSent"
    /\ Tick
    /\ expiries' = expiries + 1
    /\ IF CallSpent
       THEN /\ state' = "Disconnected"
            /\ retries' = 0
            /\ UNCHANGED settled
       ELSE IF retries < XidMaxRetries
       THEN /\ retries' = retries + 1
            /\ UNCHANGED <<state, settled>>
       ELSE IF version = "V22"
       THEN /\ state' = "Disconnected"
            /\ retries' = 0
            /\ UNCHANGED settled
       ELSE /\ state' = "SabmSent"
            /\ settled' = 8
            /\ retries' = 0
    /\ UNCHANGED <<version, modulus, agreed, order, frmrs, heard, heard_numbered>>

\* Asking::on_ua, for SabmSent and SabmeSent.  4.3.3.2: the UA to a SABME is
\* acceptance of modulo 128.
PeerUa ==
    /\ state \in {"SabmSent", "SabmeSent", "SabmeTried", "SabmeRefused"}
    /\ Tick
    /\ LET m == IF state = "SabmSent" THEN 8 ELSE 128 IN
        /\ modulus' = m
        /\ agreed' = m
    /\ state' = "Connected"
    /\ retries' = 0
    /\ UNCHANGED <<version, settled, asking, heard_numbered>>

\* Asking::on_dm and on_frmr, for SabmSent and SabmeSent: the peer refuses the call.
\* Nothing falls back.  Either the negotiation said this station takes
\* what was asked for, so a DM to it refuses the call rather than the
\* version, or the operator said so and was wrong.  Under Fallback a
\* refused SABME is followed by a SABM, as it was before ukza-uug.
\* SabmeTried is the exception: nothing was settled, and a DM or FRMR
\* to the tentative SABME may be the version refused, or a copy of the
\* DM that answered the XID, so the SABME is marked refused
\* (SabmeRefused) and T1 decides: a UA before it is the link at 128,
\* and at T1 the call goes on with SABM, as Direwolf's does for the
\* KPC-3+ (ax25_link.c, dm_frame in state 5).  A DM while refused
\* changes nothing.
PeerDm ==
    /\ state \in {"SabmSent", "SabmeSent", "SabmeTried", "SabmeRefused"}
    /\ Tick
    /\ IF state \in {"SabmeTried", "SabmeRefused"}
       THEN state' = "SabmeRefused"
       ELSE state' = IF Fallback /\ state = "SabmeSent" THEN "SabmSent" ELSE "Disconnected"
    /\ UNCHANGED <<version, modulus, agreed, settled, retries, asking, heard_numbered>>

\* on_t1_expired with a SABM(E) out: ask again, or give up at N2, or,
\* under Fallback, follow the SABME with a SABM.  With the tentative
\* SABME refused, T1 sends the SABM and 6.3.2's default set stands
\* (on_refusal_waited).
T1Expired ==
    /\ state \in {"SabmSent", "SabmeSent", "SabmeTried", "SabmeRefused"}
    /\ Tick
    /\ IF state = "SabmeRefused"
       THEN /\ state' = "SabmSent"
            /\ settled' = 8
            /\ retries' = 0
            /\ UNCHANGED expiries
       ELSE IF retries >= MaxRetries
       THEN /\ state' = IF Fallback /\ state = "SabmeSent" THEN "SabmSent" ELSE "Disconnected"
            /\ retries' = 0
            /\ UNCHANGED <<settled, expiries>>
       ELSE IF CallSpent
       THEN /\ state' = "Disconnected"
            /\ retries' = 0
            /\ expiries' = expiries + 1
            /\ UNCHANGED settled
       ELSE /\ retries' = retries + 1
            /\ expiries' = expiries + 1
            /\ UNCHANGED <<state, settled>>
    /\ UNCHANGED <<version, modulus, agreed, order, frmrs, heard, heard_numbered>>

\* XidSent::on_xid_command: both asked at once.  The answer says what
\* we would bring to a link; ours is still out, and its response is
\* what settles this.
PeerXidWhileAsking ==
    /\ state = "XidSent"
    /\ Tick
    /\ UNCHANGED <<version, state, modulus, agreed, settled, retries, asking, heard_numbered>>

\* XidSent::on_peer_sabm and on_peer_sabme: the peer opened a link
\* while we were still asking.  Nothing of ours is out to collide with
\* it, so it is taken as it stands and at the modulus it asks for.
PeerSabmWhileAsking ==
    /\ state = "XidSent"
    /\ Tick
    /\ \E m \in Moduli :
        /\ m = 128 => SpeaksV22(version)
        /\ state' = "Connected"
        /\ modulus' = m
        /\ agreed' = m
    /\ retries' = 0
    /\ UNCHANGED <<version, settled, asking, heard_numbered>>

\* Asking::on_peer_same (the peer's SABM to our SabmSent, its SABME to
\* our SabmeSent) and Asking::on_peer_other, the two crossed pairs.
\* Section 6.3.6.2: sent and received the same, both
\* send UA and enter the indicated state; different, both enter the
\* disconnected state and send DM.
PeerSabmWhileAwaiting ==
    /\ state \in {"SabmSent", "SabmeSent", "SabmeTried", "SabmeRefused"}
    /\ Tick
    /\ \E m \in Moduli :
        LET ours == IF state = "SabmSent" THEN 8 ELSE 128 IN
        IF m = ours
        THEN /\ state' = "Connected"
             /\ modulus' = m
             /\ agreed' = m
        ELSE /\ state' = "Disconnected"
             /\ UNCHANGED <<modulus, agreed>>
    /\ retries' = 0
    /\ UNCHANGED <<version, settled, asking, heard_numbered>>

\* on_sabm / on_sabme while Disconnected: the peer's request sets the
\* modulus, unless it asks for v2.2 of a link that will not speak it,
\* which is refused (refuse_connection) and changes nothing.  Nothing
\* is negotiated: 4.3.3.2 has the SABM(E) settle the modulus, and the
\* defaults stand for the rest.
PeerSabmWhileDisconnected ==
    /\ state = "Disconnected"
    /\ Tick
    /\ \E m \in Moduli :
        IF m = 128 /\ ~SpeaksV22(version)
        THEN UNCHANGED <<state, modulus, agreed>>
        ELSE /\ state' = "Connected"
             /\ modulus' = m
             /\ agreed' = m
    /\ UNCHANGED <<version, settled, retries, asking, heard_numbered>>

\* Disconnected::answer_command: a command with no link to act on, and
\* answered with DM.
PeerCommandWhileDisconnected ==
    /\ state = "Disconnected"
    /\ Tick
    /\ UNCHANGED <<version, state, modulus, agreed, settled, retries, asking, heard_numbered>>

\* Disconnected::on_xid_command: the peer asks what we will do before it
\* opens a link, which is how LinBPQ opens one.  The answer is the lesser
\* of the two offers (6.3.2), modulo 8 where we speak v2.0 to the peer,
\* and the link waits in XidAnswered with it for the SABM(E)
\* (ukza-831.96.41).  A second XID is answered afresh.
PeerXidWhileDisconnected ==
    /\ state \in {"Disconnected", "XidAnswered"}
    /\ Tick
    /\ state' = "XidAnswered"
    /\ settled' \in IF SpeaksV22(version) THEN Moduli ELSE {8}
    /\ retries' = 0
    /\ UNCHANGED <<version, modulus, agreed, asking, heard_numbered>>

\* XidAnswered's SABM and SABME: the link, at the modulus the peer asks
\* for, which is the SABM(E)'s to settle whatever the answer said; a
\* SABME to a link that will not speak v2.2 is refused.
PeerSabmWhileAnswered ==
    /\ state = "XidAnswered"
    /\ Tick
    /\ \E m \in Moduli :
        IF m = 128 /\ ~SpeaksV22(version)
        THEN /\ state' = "Disconnected"
             /\ UNCHANGED <<modulus, agreed>>
        ELSE /\ state' = "Connected"
             /\ modulus' = m
             /\ agreed' = m
    /\ UNCHANGED <<version, settled, retries, asking, heard_numbered>>

\* XidAnswered and any other command, answered as with no link, or the
\* kill timer: there is no link, and nothing is sent to take one down.
AnswerAbandoned ==
    /\ state = "XidAnswered"
    /\ Tick
    /\ state' = "Disconnected"
    /\ UNCHANGED <<version, modulus, agreed, settled, retries, asking, heard_numbered>>

\* Connected::on_i_frame and on_s_frame: the peer has sent an I or
\* supervisory frame on the link, which it does only once it holds it.
PeerNumbered ==
    /\ state = "Connected"
    /\ Tick
    /\ heard_numbered' = TRUE
    /\ UNCHANGED <<version, state, modulus, agreed, settled, retries, asking>>

\* sabm_on: a SABM(E) of the link's own kind before the peer's first I or
\* supervisory frame is the peer asking again because the UA was lost, answered
\* again; any other is a reset at the modulus the peer asks for (error
\* F).  A SABME the link will not take brings it down instead.
PeerSabmWhileConnected ==
    /\ state = "Connected"
    /\ Tick
    /\ \E m \in Moduli :
        IF m = 128 /\ ~SpeaksV22(version)
        THEN /\ state' = "Disconnected"
             /\ heard_numbered' = FALSE
             /\ UNCHANGED <<modulus, agreed>>
        ELSE IF m = modulus /\ ~heard_numbered
        THEN UNCHANGED <<state, modulus, agreed, heard_numbered>>
        ELSE /\ modulus' = m
             /\ agreed' = m
             /\ heard_numbered' = FALSE
             /\ UNCHANGED state
    /\ UNCHANGED <<version, settled, retries, asking>>

\* Connected::on_xid_command: the peer's proposal on a live link,
\* answered.  The modulus is not reopened, the SABM(E) having settled
\* it, and nothing of ours is ever out here.  Under Reopen it is.
PeerXidWhileConnected ==
    /\ state = "Connected"
    /\ Tick
    /\ IF Reopen
       THEN modulus' \in Moduli
       ELSE UNCHANGED modulus
    /\ UNCHANGED <<version, state, agreed, settled, retries, asking, heard_numbered>>

\* Either side ends the link.
Disconnect ==
    /\ state = "Connected"
    /\ Tick
    /\ state' = "Disconnected"
    /\ retries' = 0
    /\ heard_numbered' = FALSE
    /\ UNCHANGED <<version, modulus, agreed, settled, asking>>

Next ==
    \/ ConnectRequest
    \/ XidResponded
    \/ XidDm
    \/ XidFrmr
    \/ XidT1Expired
    \/ PeerUa
    \/ PeerDm
    \/ T1Expired
    \/ PeerXidWhileAsking
    \/ PeerSabmWhileAsking
    \/ PeerSabmWhileAwaiting
    \/ PeerSabmWhileDisconnected
    \/ PeerCommandWhileDisconnected
    \/ PeerXidWhileDisconnected
    \/ PeerSabmWhileAnswered
    \/ AnswerAbandoned
    \/ PeerNumbered
    \/ PeerSabmWhileConnected
    \/ PeerXidWhileConnected
    \/ Disconnect

Spec == Init /\ [][Next]_vars

\* ================================================================
\* Safety
\* ================================================================

TypeOK ==
    /\ version \in Versions
    /\ state \in States
    /\ modulus \in Moduli
    /\ agreed \in Moduli
    /\ settled \in {0} \cup Moduli
    /\ retries \in 0..(IF MaxRetries > XidMaxRetries THEN MaxRetries ELSE XidMaxRetries)
    /\ order \in {"Figure", "Reversed"}
    /\ frmrs \in 0..2
    /\ heard \in BOOLEAN
    /\ heard_numbered \in BOOLEAN
    /\ expiries \in Nat

\* A connected link runs at the modulus the SABM(E) that made it asked
\* for, which the peer agreed to: nothing said after, an XID least of
\* all, moves it.  ax25_negotiation_reopen.cfg breaks it.
ConnectedAtTheAgreedModulus ==
    state = "Connected" => modulus = agreed

\* V20 never asks for v2.2 and never takes it.
V20IsV20 ==
    version = "V20" =>
        /\ state \notin {"SabmeSent", "SabmeTried", "SabmeRefused"}
        /\ (state = "Connected" => modulus = 8)
        /\ settled \in {0, 8}

\* A station that answered the peer's XID has nothing of its own out.
AnsweringAsksNothing ==
    state = "XidAnswered" => retries = 0

\* A station that negotiates never has a SABM(E) out that its
\* negotiation did not ask for: the request matches what was settled,
\* so a call asks for one modulus and not two.
\* ax25_negotiation_fallback.cfg breaks it.
AsksForWhatWasSettled ==
    /\ (state = "SabmSent" => settled = 8)
    /\ (state = "SabmeSent" => settled = 128)
    /\ (state \in {"SabmeTried", "SabmeRefused"} => settled = 0)

\* Retries are bounded by N2, and the XID's by its own limit.
RetriesBounded ==
    /\ (state = "XidSent" => retries <= XidMaxRetries)
    /\ (state \in {"SabmSent", "SabmeSent", "SabmeTried", "SabmeRefused"}
        => retries <= MaxRetries)

\* The XID in LinBPQ's order is asked only after an FRMR to the one in
\* the figure's, and only once: a station that answered the first is
\* never sent the second, and one that refuses both is called with
\* SABM after two (ukza-831.96.44).
SecondXidFollowsAnFrmr ==
    /\ (order = "Reversed" => frmrs >= 1)
    /\ (state = "XidSent" => frmrs = IF order = "Reversed" THEN 1 ELSE 0)

\* The counterpart of V20IsV20: a station told the peer negotiates asks
\* for a link only on the peer's answer, and one that refuses or cannot
\* be read fails the call rather than being taken for v2.0
\* (ukza-831.96.49).
V22IsV22 ==
    version = "V22" =>
        (state \in {"SabmSent", "SabmeSent", "SabmeTried", "SabmeRefused"} => heard)

V20PlusAsksNothing ==
    version = "V20Plus" => state # "XidSent"

CallGivenUpAtItsTries ==
    CallTries > 0 =>
        (state \in {"XidSent", "SabmSent", "SabmeSent", "SabmeTried", "SabmeRefused"}
            => expiries < CallTries)

SafetyInvariant ==
    /\ TypeOK
    /\ CallGivenUpAtItsTries
    /\ ConnectedAtTheAgreedModulus
    /\ V20IsV20
    /\ AsksForWhatWasSettled
    /\ RetriesBounded
    /\ SecondXidFollowsAnFrmr
    /\ AnsweringAsksNothing
    /\ V22IsV22
    /\ V20PlusAsksNothing

====
