---- MODULE ax25_negotiation ----
\* AX.25 version negotiation: how a link comes to be at a modulus.
\*
\* ax25_connected models data transfer at a constant modulus.  This
\* module models how that modulus is agreed: SABME first and SABM on
\* fallback (or SABM only under ForceV20), the peer's UA or DM, T1
\* retries with the SABME retry limit, the XID exchange on a v2.2 link
\* and the peer's FRMR to it, an incoming SABM or SABME and the
\* refusal of a SABME the link will not take, and the reset of a
\* connected link by the peer's SABM(E).
\*
\* Matches protocol/src/ax25/state.rs: on_connect_request, on_ua,
\* on_dm, on_frmr, on_t1_expired (AwaitingConnection), on_xid_response,
\* on_xid_command, on_frmr, on_sabm, on_sabme, refuse_sabme,
\* on_sabm_while_connected, on_peer_sabm, settle_xid_on_traffic.
\*
\* The peer is unconstrained: at every step it may answer anything a
\* peer could, or nothing, so every interleaving the code can meet is
\* explored.  What is checked is safety: the link never runs at a
\* modulus the peer did not agree to, ForceV20 never tries or takes
\* v2.2, a fallback is never undone, and retries are bounded.
\*
\* To check: tlc -deadlock -config ax25_negotiation.cfg ax25_negotiation

EXTENDS Integers

CONSTANTS
    MaxRetries,         \* N2: attempts before giving up
    SabmeMaxRetries,    \* unanswered SABMEs before falling back to SABM
    MaxEvents           \* Bound on total events (for a finite model)

ASSUME MaxRetries >= 1
ASSUME SabmeMaxRetries >= 1
ASSUME MaxEvents >= 1

Overrides == {"Auto", "ForceV20", "NoXid"}
Moduli == {8, 128}
States == {"Disconnected", "AwaitingConnection", "Connected"}

VARIABLES
    override,       \* the operator's word for this peer, fixed for a run
    state,          \* link state
    attempt,        \* modulus of the outstanding SABM(E), in AwaitingConnection
    modulus,        \* the link's modulus, in Connected
    agreed,         \* the modulus the peer agreed to by UA, or we accepted from its SABM(E)
    retries,        \* T1 retries of the outstanding SABM(E)
    fell_back,      \* a SABME was given up on and SABM sent instead
    xid_pending,    \* our XID is out, unanswered
    events

vars == <<override, state, attempt, modulus, agreed, retries, fell_back, xid_pending, events>>

\* What a connect request tries first.
FirstAttempt(o) == IF o = "ForceV20" THEN 8 ELSE 128

\* Whether a link under `o` speaks v2.2 (VersionOverride::speaks_v22).
SpeaksV22(o) == o # "ForceV20"

Init ==
    /\ override \in Overrides
    /\ state = "Disconnected"
    /\ attempt = 8
    /\ modulus = 8
    /\ agreed = 8
    /\ retries = 0
    /\ fell_back = FALSE
    /\ xid_pending = FALSE
    /\ events = 0

Tick == events' = events + 1 /\ events < MaxEvents

\* on_connect_request: SABME under Auto and NoXid, SABM under ForceV20.
ConnectRequest ==
    /\ state = "Disconnected"
    /\ Tick
    /\ state' = "AwaitingConnection"
    /\ attempt' = FirstAttempt(override)
    /\ retries' = 0
    /\ fell_back' = FALSE
    /\ UNCHANGED <<override, modulus, agreed, xid_pending>>

\* on_ua: the peer took what we sent; XID follows on a v2.2 link
\* unless the operator said NoXid.
PeerUa ==
    /\ state = "AwaitingConnection"
    /\ Tick
    /\ state' = "Connected"
    /\ modulus' = attempt
    /\ agreed' = attempt
    /\ xid_pending' = (attempt = 128 /\ override # "NoXid")
    /\ UNCHANGED <<override, attempt, retries, fell_back>>

\* on_frmr in AwaitingConnection: a peer that answers our SABM(E)
\* with FRMR refuses it as a DM does, and is answered the same way.
\* LinBPQ does this to a SABME it will not take.
PeerFrmrWhileAwaiting ==
    /\ state = "AwaitingConnection"
    /\ Tick
    /\ IF attempt = 128
       THEN /\ attempt' = 8
            /\ retries' = 0
            /\ fell_back' = TRUE
            /\ UNCHANGED state
       ELSE /\ state' = "Disconnected"
            /\ UNCHANGED <<attempt, retries, fell_back>>
    /\ UNCHANGED <<override, modulus, agreed, xid_pending>>

\* on_dm: a refused SABME falls back to SABM; a refused SABM gives up.
PeerDm ==
    /\ state = "AwaitingConnection"
    /\ Tick
    /\ IF attempt = 128
       THEN /\ attempt' = 8
            /\ retries' = 0
            /\ fell_back' = TRUE
            /\ UNCHANGED state
       ELSE /\ state' = "Disconnected"
            /\ UNCHANGED <<attempt, retries, fell_back>>
    /\ UNCHANGED <<override, modulus, agreed, xid_pending>>

\* on_t1_expired in AwaitingConnection: give up at N2; otherwise a
\* SABME that has gone unanswered SabmeMaxRetries times becomes a
\* SABM, else the same frame goes out again.
T1Expired ==
    /\ state = "AwaitingConnection"
    /\ Tick
    /\ IF retries >= MaxRetries
       THEN /\ state' = "Disconnected"
            /\ UNCHANGED <<attempt, retries, fell_back>>
       ELSE IF attempt = 128 /\ retries >= SabmeMaxRetries
            THEN /\ attempt' = 8
                 /\ retries' = 0
                 /\ fell_back' = TRUE
                 /\ UNCHANGED state
            ELSE /\ retries' = retries + 1
                 /\ UNCHANGED <<state, attempt, fell_back>>
    /\ UNCHANGED <<override, modulus, agreed, xid_pending>>

\* on_xid_response: parameters are negotiated, the modulus among
\* them, and both sides apply what the exchange says, so what it says
\* is agreed.
PeerXid ==
    /\ state = "Connected" /\ xid_pending
    /\ Tick
    /\ xid_pending' = FALSE
    /\ \E m \in Moduli :
        /\ modulus' = m
        /\ agreed' = m
    /\ UNCHANGED <<override, state, attempt, retries, fell_back>>

\* on_peer_sabm: the peer's SABM(E) while ours is out.  At the modulus
\* we asked for it is answered with UA and is the link: ours is
\* abandoned rather than retransmitted, which ax25_collision.tla
\* decided (ukza-7fy.9.31).  A v2.2 link negotiates from there as it
\* would have on the peer's UA.  At another modulus the two asked each
\* other for different things, and section 6.3.6.2 has both ends enter
\* the disconnected state and send DM, so ours goes with it.
PeerSabmWhileAwaiting ==
    /\ state = "AwaitingConnection"
    /\ Tick
    /\ \E m \in Moduli :
        IF m = attempt
        THEN /\ state' = "Connected"
             /\ modulus' = attempt
             /\ agreed' = attempt
             /\ xid_pending' = (attempt = 128 /\ override # "NoXid")
        ELSE /\ state' = "Disconnected"
             /\ UNCHANGED <<modulus, agreed, xid_pending>>
    /\ UNCHANGED <<override, attempt, retries, fell_back>>

\* on_xid_command on a connected link: the peer's proposal, answered
\* with what both agree on.  The modulus is not reopened: SABM(E)
\* settled it, so nothing the model tracks changes, and our own XID,
\* if out, is still awaited.
PeerXidCommand ==
    /\ state = "Connected"
    /\ Tick
    /\ UNCHANGED <<override, state, attempt, modulus, agreed, retries, fell_back, xid_pending>>

\* settle_xid_on_traffic: the peer's I- or S-frame while our XID is
\* out, or T1 running out on it, says the peer runs without XID; the
\* defaults apply at the modulus it agreed to by taking SABME, and the
\* link is up.
PeerTrafficWhileXidPending ==
    /\ state = "Connected" /\ xid_pending
    /\ Tick
    /\ xid_pending' = FALSE
    /\ UNCHANGED <<override, state, attempt, modulus, agreed, retries, fell_back>>

\* on_frmr while our XID is out: the peer does not do XID, so default
\* parameters apply, at the modulus it agreed to by taking SABME.
PeerFrmrToXid ==
    /\ state = "Connected" /\ xid_pending
    /\ Tick
    /\ xid_pending' = FALSE
    /\ UNCHANGED <<override, state, attempt, modulus, agreed, retries, fell_back>>

\* on_sabm / on_sabme while Disconnected: the peer's request sets the
\* modulus, unless it asks for v2.2 of a link that will not speak it,
\* which is refused (refuse_sabme) and changes nothing.
PeerSabmWhileDisconnected ==
    /\ state = "Disconnected"
    /\ Tick
    /\ \E m \in Moduli :
        IF m = 128 /\ ~SpeaksV22(override)
        THEN UNCHANGED <<state, modulus, agreed>>
        ELSE /\ state' = "Connected"
             /\ modulus' = m
             /\ agreed' = m
    /\ xid_pending' = FALSE
    /\ UNCHANGED <<override, attempt, retries, fell_back>>

\* answer_command: a command with no link to act on (DISC, or an I,
\* RR, RNR or REJ command) is answered with DM and changes nothing.
PeerCommandWhileDisconnected ==
    /\ state = "Disconnected"
    /\ Tick
    /\ UNCHANGED <<override, state, attempt, modulus, agreed, retries, fell_back, xid_pending>>

\* on_sabm_while_connected: a reset, at the modulus the peer asks
\* for, which settles an XID still out (the link is confirmed by
\* the reset, with the defaults at that modulus); a SABME the link
\* will not take brings it down instead (refuse_sabme in Connected).
PeerSabmWhileConnected ==
    /\ state = "Connected"
    /\ Tick
    /\ \E m \in Moduli :
        IF m = 128 /\ ~SpeaksV22(override)
        THEN /\ state' = "Disconnected"
             /\ UNCHANGED <<modulus, agreed>>
        ELSE /\ modulus' = m
             /\ agreed' = m
             /\ UNCHANGED state
    /\ xid_pending' = FALSE
    /\ UNCHANGED <<override, attempt, retries, fell_back>>

\* Either side ends the link.
Disconnect ==
    /\ state = "Connected"
    /\ Tick
    /\ state' = "Disconnected"
    /\ xid_pending' = FALSE
    /\ UNCHANGED <<override, attempt, modulus, agreed, retries, fell_back>>

Next ==
    \/ ConnectRequest
    \/ PeerUa
    \/ PeerDm
    \/ PeerFrmrWhileAwaiting
    \/ T1Expired
    \/ PeerXid
    \/ PeerSabmWhileAwaiting
    \/ PeerXidCommand
    \/ PeerTrafficWhileXidPending
    \/ PeerFrmrToXid
    \/ PeerSabmWhileDisconnected
    \/ PeerCommandWhileDisconnected
    \/ PeerSabmWhileConnected
    \/ Disconnect

Spec == Init /\ [][Next]_vars

\* ================================================================
\* Safety
\* ================================================================

TypeOK ==
    /\ override \in Overrides
    /\ state \in States
    /\ attempt \in Moduli
    /\ modulus \in Moduli
    /\ agreed \in Moduli
    /\ retries \in 0..MaxRetries
    /\ fell_back \in BOOLEAN
    /\ xid_pending \in BOOLEAN

\* A connected link runs at the modulus the peer agreed to.  A peer
\* that took SABME is at 128 whatever it thinks of XID.
ConnectedAtTheAgreedModulus ==
    state = "Connected" => modulus = agreed

\* ForceV20 never tries v2.2 and never takes it.
ForceV20IsV20 ==
    override = "ForceV20" =>
        /\ (state = "AwaitingConnection" => attempt = 8)
        /\ (state = "Connected" => modulus = 8)

\* Once a SABME has been given up on, SABME is not tried again
\* without a new connect request.
FallbackIsOneWay ==
    (state = "AwaitingConnection" /\ fell_back) => attempt = 8

\* XID is only ever out on a v2.2 link, and never under NoXid.
XidOnlyOnV22 ==
    xid_pending => (state = "Connected" /\ agreed = 128 /\ override # "NoXid")

RetriesBounded == retries <= MaxRetries

SafetyInvariant ==
    /\ TypeOK
    /\ ConnectedAtTheAgreedModulus
    /\ ForceV20IsV20
    /\ FallbackIsOneWay
    /\ XidOnlyOnV22
    /\ RetriesBounded

====
