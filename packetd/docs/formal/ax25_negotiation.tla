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
\* on_peer_sabme and on_t1_expired; SabmSent's and SabmeSent's on_ua,
\* on_dm, on_frmr, on_peer_same, on_peer_other and on_t1_expired
\* (one Asking<M>, the command and its modulus being the type M);
\* Disconnected's on_sabm, on_sabme, refuse_connection, on_xid_command
\* and answer_command; Connected's on_sabm_while_connected and
\* on_xid_command.
\*
\* Which request is out is the state here, as it is the type there:
\* XidSent, SabmSent and SabmeSent -- the last two Asking<Sabm> and
\* Asking<Sabme>, the modulus a constant of the marker -- rather than
\* one state with the modulus in a field.  There is no fallback: a station asks for one
\* thing, and a DM to it refuses the call rather than the version.
\* That is what ax25_collision.tla's negotiated configuration says
\* closes the modulus hazard.
\*
\* The peer is unconstrained: at every step it may answer anything a
\* peer could, or nothing, so every interleaving the code can meet is
\* explored.  What is checked is safety: the link never runs at a
\* modulus the peer did not agree to, V20 never asks for or takes v2.2,
\* a station that negotiates never has a SABM(E) out that its
\* negotiation did not ask for, and retries are bounded.
\*
\* To check: tlc -deadlock -config ax25_negotiation.cfg ax25_negotiation

EXTENDS Integers

CONSTANTS
    MaxRetries,         \* N2: attempts before giving up
    XidMaxRetries,      \* unanswered XIDs before a station is taken for v2.0
    MaxEvents           \* Bound on total events (for a finite model)

ASSUME MaxRetries >= 1
ASSUME XidMaxRetries >= 0
ASSUME MaxEvents >= 1

Versions == {"Auto", "V20", "V20Plus", "V22"}
Moduli == {8, 128}
States == {"Disconnected", "XidSent", "SabmSent", "SabmeSent", "Connected"}

VARIABLES
    version,        \* the operator's word for this peer, fixed for a run
    state,          \* link state: which request, if any, is out
    modulus,        \* the link's modulus, in Connected
    agreed,         \* the modulus the peer agreed to by UA, or we took
                    \* from its SABM(E)
    settled,        \* the modulus the negotiation settled on, 0 for a
                    \* call that has not negotiated
    retries,        \* T1 retries of whatever is out
    events

vars == <<version, state, modulus, agreed, settled, retries, events>>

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
    /\ events = 0

Tick == events' = events + 1 /\ events < MaxEvents

\* on_connect_request: the XID under Auto and V22, and under the other
\* two the request the operator has already chosen.
ConnectRequest ==
    /\ state = "Disconnected"
    /\ Tick
    /\ retries' = 0
    /\ IF NegotiatesFirst(version)
       THEN /\ state' = "XidSent"
            /\ settled' = 0
       ELSE /\ state' = IF version = "V20" THEN "SabmSent" ELSE "SabmeSent"
            /\ settled' = IF version = "V20" THEN 8 ELSE 128
    /\ UNCHANGED <<version, modulus, agreed>>

\* XidSent::on_xid_response: both stations are v2.2, and what they
\* agree to is what the connection is made with.  A response asking for
\* modulo 8 gets a SABM; one agreeing to 128 gets a SABME.
XidAnswered ==
    /\ state = "XidSent"
    /\ Tick
    /\ \E m \in Moduli :
        /\ settled' = m
        /\ state' = IF m = 128 THEN "SabmeSent" ELSE "SabmSent"
    /\ retries' = 0
    /\ UNCHANGED <<version, modulus, agreed>>

\* XidSent::on_frmr and on_dm: a station older than v2.2 (4.3.3.2), or
\* one with no XID in it at all.  Section 6.3.2's default set stands,
\* modulo 8 among it, and the connection is made with SABM.  LinBPQ
\* says it with FRMR; Linux net/ax25 says it with DM.
XidRefused ==
    /\ state = "XidSent"
    /\ Tick
    /\ state' = "SabmSent"
    /\ settled' = 8
    /\ retries' = 0
    /\ UNCHANGED <<version, modulus, agreed>>

\* XidSent::on_t1_expired: ask again, or take silence for v2.0.  A
\* station the operator called V22 and that will not negotiate is a
\* failed call, not a v2.0 link.
XidT1Expired ==
    /\ state = "XidSent"
    /\ Tick
    /\ IF retries < XidMaxRetries
       THEN /\ retries' = retries + 1
            /\ UNCHANGED <<state, settled>>
       ELSE IF version = "V22"
       THEN /\ state' = "Disconnected"
            /\ retries' = 0
            /\ UNCHANGED settled
       ELSE /\ state' = "SabmSent"
            /\ settled' = 8
            /\ retries' = 0
    /\ UNCHANGED <<version, modulus, agreed>>

\* Asking::on_ua, for SabmSent and SabmeSent.  4.3.3.2: the UA to a SABME is
\* acceptance of modulo 128.
PeerUa ==
    /\ state \in {"SabmSent", "SabmeSent"}
    /\ Tick
    /\ LET m == IF state = "SabmeSent" THEN 128 ELSE 8 IN
        /\ modulus' = m
        /\ agreed' = m
    /\ state' = "Connected"
    /\ retries' = 0
    /\ UNCHANGED <<version, settled>>

\* Asking::on_dm and on_frmr, for SabmSent and SabmeSent: the peer refuses the call.
\* Nothing falls back.  Either the negotiation said this station takes
\* what was asked for, so a DM to it refuses the call rather than the
\* version, or the operator said so and was wrong.
PeerDm ==
    /\ state \in {"SabmSent", "SabmeSent"}
    /\ Tick
    /\ state' = "Disconnected"
    /\ retries' = 0
    /\ UNCHANGED <<version, modulus, agreed, settled>>

\* on_t1_expired with a SABM(E) out: ask again, or give up at N2.
T1Expired ==
    /\ state \in {"SabmSent", "SabmeSent"}
    /\ Tick
    /\ IF retries < MaxRetries
       THEN /\ retries' = retries + 1
            /\ UNCHANGED state
       ELSE /\ state' = "Disconnected"
            /\ retries' = 0
    /\ UNCHANGED <<version, modulus, agreed, settled>>

\* XidSent::on_xid_command: both asked at once.  The answer says what
\* we would bring to a link; ours is still out, and its response is
\* what settles this.
PeerXidWhileAsking ==
    /\ state = "XidSent"
    /\ Tick
    /\ UNCHANGED <<version, state, modulus, agreed, settled, retries>>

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
    /\ UNCHANGED <<version, settled>>

\* Asking::on_peer_same (the peer's SABM to our SabmSent, its SABME to
\* our SabmeSent) and Asking::on_peer_other, the two crossed pairs.
\* Section 6.3.6.2: sent and received the same, both
\* send UA and enter the indicated state; different, both enter the
\* disconnected state and send DM.
PeerSabmWhileAwaiting ==
    /\ state \in {"SabmSent", "SabmeSent"}
    /\ Tick
    /\ \E m \in Moduli :
        LET ours == IF state = "SabmeSent" THEN 128 ELSE 8 IN
        IF m = ours
        THEN /\ state' = "Connected"
             /\ modulus' = m
             /\ agreed' = m
        ELSE /\ state' = "Disconnected"
             /\ UNCHANGED <<modulus, agreed>>
    /\ retries' = 0
    /\ UNCHANGED <<version, settled>>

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
    /\ UNCHANGED <<version, settled, retries>>

\* Disconnected::on_xid_command and answer_command: the peer asking
\* what we can do before it opens a link, which is how LinBPQ opens
\* one, and any other command with no link to act on.  Both are
\* answered and settle nothing.
PeerCommandWhileDisconnected ==
    /\ state = "Disconnected"
    /\ Tick
    /\ UNCHANGED <<version, state, modulus, agreed, settled, retries>>

\* on_sabm_while_connected: a reset, at the modulus the peer asks for
\* (error F); a SABME the link will not take brings it down instead.
PeerSabmWhileConnected ==
    /\ state = "Connected"
    /\ Tick
    /\ \E m \in Moduli :
        IF m = 128 /\ ~SpeaksV22(version)
        THEN /\ state' = "Disconnected"
             /\ UNCHANGED <<modulus, agreed>>
        ELSE /\ modulus' = m
             /\ agreed' = m
             /\ UNCHANGED state
    /\ UNCHANGED <<version, settled, retries>>

\* Connected::on_xid_command: the peer's proposal on a live link,
\* answered.  The modulus is not reopened, the SABM(E) having settled
\* it, and nothing of ours is ever out here.
PeerXidWhileConnected ==
    /\ state = "Connected"
    /\ Tick
    /\ UNCHANGED <<version, state, modulus, agreed, settled, retries>>

\* Either side ends the link.
Disconnect ==
    /\ state = "Connected"
    /\ Tick
    /\ state' = "Disconnected"
    /\ retries' = 0
    /\ UNCHANGED <<version, modulus, agreed, settled>>

Next ==
    \/ ConnectRequest
    \/ XidAnswered
    \/ XidRefused
    \/ XidT1Expired
    \/ PeerUa
    \/ PeerDm
    \/ T1Expired
    \/ PeerXidWhileAsking
    \/ PeerSabmWhileAsking
    \/ PeerSabmWhileAwaiting
    \/ PeerSabmWhileDisconnected
    \/ PeerCommandWhileDisconnected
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
    /\ retries \in 0..MaxRetries

\* A connected link runs at the modulus the peer agreed to.  A peer
\* that took SABME is at 128 whatever it thinks of XID.
ConnectedAtTheAgreedModulus ==
    state = "Connected" => modulus = agreed

\* V20 never asks for v2.2 and never takes it.
V20IsV20 ==
    version = "V20" =>
        /\ state # "SabmeSent"
        /\ (state = "Connected" => modulus = 8)

\* The property this module exists for.  A station that negotiates
\* never has a SABM(E) out that its negotiation did not ask for: the
\* request matches what was settled, so one modulus is in the session
\* and not two, and no stale answer has a second one to complete.
\* This is what ax25_collision.tla's negotiated configuration measures
\* the worth of.
AsksForWhatWasSettled ==
    /\ (state = "SabmSent" => settled = 8)
    /\ (state = "SabmeSent" => settled = 128)

\* Retries are bounded by N2, and the XID's by its own limit.
RetriesBounded ==
    /\ (state = "XidSent" => retries <= XidMaxRetries)
    /\ (state \in {"SabmSent", "SabmeSent"} => retries <= MaxRetries)

SafetyInvariant ==
    /\ TypeOK
    /\ ConnectedAtTheAgreedModulus
    /\ V20IsV20
    /\ AsksForWhatWasSettled
    /\ RetriesBounded

====
