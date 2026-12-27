---- MODULE netrom_circuit ----
\* The NET/ROM circuit: one end against a far end that may do anything
\* a far end can.
\*
\* Matches packetd/protocol/src/netrom/transport.rs: connect, answer, accept,
\* refuse, send, room, disconnect, on_frame, t1_expired, t2_expired,
\* busy_expired.
\* Sequence numbers are naturals here and go on the wire mod SeqMod,
\* so what the code decides from wire values is checked against what
\* was really sent: a frame taken as V(R) is V(R), a frame kept ahead
\* is ahead.  A gap is answered at once with a NAK, once.  A frame from the far end may arrive in any order, more
\* than once, or never, but not later than SeqMod - Window frames
\* behind the newest, which is the sequence space's promise.
\*
\* What is checked is safety: the window holds; a piece waits only
\* when the window is full or the far end said stop; T1 runs exactly
\* while something is unacknowledged, a request is out, or the far
\* end's choke holds a piece back; an acknowledgment owed is on T2
\* or already sent; the far end is never more than a window past what
\* it was told; retries are bounded; the disconnect request waits
\* until the far end has taken everything the session wrote, and a
\* goodbye waits only while something is owed; a closed circuit has
\* no timers and nothing queued.
\*
\* Left out, as not bearing on what is checked: the window is agreed
\* (the smaller of the far end's and ours, from the connect request or
\* its acknowledgment) before anything is sent, so the model has one
\* Window; the session's data is split at paclen, and a piece here is
\* one frame's worth; a connect request repeated while connected (the
\* same user calling the same address, the far end having sent no
\* information and no acknowledgment of ours) is
\* answered with the connect acknowledgment again, which changes
\* nothing; and room() outside Connected records our choke without
\* sending it, so Room is only in Connected.
\*
\* docs/packetd/netrom1.pdf defines the six frames and what each means, and
\* no more.  Where it is silent the model follows a reference
\* implementation, named here per behavior: Linux (net/netrom in
\* reference/mod-orphan), LinBPQ (L4Code.c) and JNOS2 2.0q (nr4*.c).
\*
\*   - A connect acknowledgment forgets the connect request's retries
\*     (PeerConnectAck): Linux nr_in.c:87, LinBPQ L4Code.c:2294-2295.
\*     JNOS2 counts connect and disconnect tries in cdtries
\*     (nr4timer.c:137-153) apart from each frame's retries
\*     (nr4timer.c:100-105).
\*   - A disconnect acknowledgment while connected closes
\*     (PeerDisconnectAck): Linux nr_in.c:167-170, LinBPQ
\*     L4Code.c:2365-2370.  JNOS2 ignores it (nr4.c:254-319).
\*   - A connect acknowledgment with choke once the circuit is made
\*     closes (PeerDisconnectAck): Linux nr_in.c:119-121 and 167-169,
\*     LinBPQ L4Code.c:2268-2276.  Linux calls sending it as a reset
\*     its own failed extension (af_netrom.c:948-955).  JNOS2 ignores
\*     it (nr4.c:254-319).
\*   - The reset, opcode 7, is not in netrom1.pdf.  It is Xrouter's
\*     extension (af_netrom.c:953-959), which LinBPQ
\*     (L4Code.c:2200-2229) and Linux (nr_in.c:99-102, 130-133,
\*     264-267) take.  Closing on it in AwaitingAck (PeerReset)
\*     follows Linux only: LinBPQ finds the circuit by the far end's
\*     pair (L4Code.c:2211-2212), which it learns from the connect
\*     acknowledgment (L4Code.c:2290-2291).  JNOS2 has no reset
\*     (nr4.h:53-59).
\*   - The goodbye waits until the far end has taken everything
\*     before the disconnect request goes out (SessionGoodbye,
\*     PeerAck): LinBPQ's DISCPENDING (L4Code.c:1076-1079,
\*     2723-2728).  Linux (af_netrom.c:538-546) and JNOS2
\*     (nr4user.c:172-205, nr4.c:732-751) send it at once and discard
\*     what was queued.
\*   - T1 runs while the far end's choke holds a piece back, and its
\*     expiry clears the choke (SessionSend, PeerAck, T1Connected):
\*     LinBPQ L4Code.c:677-685 and 1273.  Linux clears it on T4
\*     (nr_in.c:176-182, nr_timer.c:167-176; 180 s), JNOS2 on tchoke
\*     (nr4subr.c:250-252; Nr4choketime, 180 s, nr4.c:42), and XNet
\*     on BSYDelay (docs/packetd/specs/xnet-manual-v138.pdf, 4.3.14.3.1).
\*   - At most N2 NAK-driven resends in a row without progress
\*     (PeerAck) is packetd's own choice, against the class of
\*     linux-netdev/mod-orphan PR 8.  Linux (nr_in.c:186-188,
\*     214-216), LinBPQ (L4Code.c:2744-2763) and JNOS2 (nr4.c:286-287,
\*     310-311) answer every NAK.
\*
\* To check: tlc -deadlock -config netrom_circuit.cfg netrom_circuit

EXTENDS Integers, FiniteSets

CONSTANTS
    Window,         \* frames unacknowledged at once
    SeqMod,         \* the sequence space (256 on the wire)
    MaxRetries,     \* N2: T1 expiries before giving up
    BusyTimer,
    MaxEvents       \* Bound on total events (for a finite model)

ASSUME Window >= 1
ASSUME 2 * Window <= SeqMod
ASSUME MaxRetries >= 1
ASSUME BusyTimer \in BOOLEAN
ASSUME MaxEvents >= 1

States == {"AwaitingAck", "AwaitingAccept", "Connected", "AwaitingDisconnectAck", "Closed"}

VARIABLES
    state,
    vs,             \* V(S): the next to send
    va,             \* V(A): the oldest unacknowledged
    outbox,         \* pieces the window has not taken
    peer_choked,    \* the far end said stop
    choked,         \* we said stop
    retries,        \* T1 expiries in a row
    naks,           \* NAK-driven resends in a row, bounded as retries are
    naked,
    t1,             \* T1 is running
    t2,             \* T2 is running: an acknowledgment waits for a frame to ride on
    vr,             \* V(R): the next expected from the far end
    last_acked,     \* V(R) as last told to the far end
    reseq,          \* frames kept ahead of V(R)
    peer_vs,        \* the far end has sent 0..peer_vs-1
    misdelivered,   \* a frame was taken as V(R) that was not
    goodbye,        \* the session has said it is done
    events

vars == <<state, vs, va, outbox, peer_choked, choked, retries, naks, naked, t1, t2,
          vr, last_acked, reseq, peer_vs, misdelivered, goodbye, events>>

Hold == vs - va

Min(a, b) == IF a < b THEN a ELSE b

\* What the code computes from wire values: seq.wrapping_sub(vr).
Ahead(n) == ((n % SeqMod) - (vr % SeqMod) + SeqMod) % SeqMod

\* The frames the far end has sent that may still arrive.
Arrivable == {n \in 0..(peer_vs - 1) : n + (SeqMod - Window) >= peer_vs}

\* V(R) after taking a frame and everything kept behind it.
RECURSIVE Drain(_, _)
Drain(v, kept) == IF v \in kept THEN Drain(v + 1, kept) ELSE v

Init ==
    /\ state \in {"AwaitingAck", "AwaitingAccept"}
    /\ vs = 0
    /\ va = 0
    /\ outbox = 0
    /\ peer_choked = FALSE
    /\ choked = FALSE
    /\ retries = 0
    /\ naks = 0
    /\ naked = 0
    /\ t1 = (state = "AwaitingAck")
    /\ t2 = FALSE
    /\ vr = 0
    /\ last_acked = 0
    /\ reseq = {}
    /\ peer_vs = 0
    /\ misdelivered = FALSE
    /\ goodbye = FALSE
    /\ events = 0

Tick == events' = events + 1 /\ events < MaxEvents

\* close(): timers off, nothing queued, the indication given.
Close ==
    /\ state' = "Closed"
    /\ t1' = FALSE
    /\ t2' = FALSE
    /\ outbox' = 0
    /\ reseq' = {}

\* What goes out once a frame is sent: V(R) rides on it, so nothing
\* is owed and T2 is off.
Piggyback ==
    /\ last_acked' = vr
    /\ t2' = FALSE

\* ================================================================
\* Connecting
\* ================================================================

\* on_frame ConnectAck in AwaitingAck: connected, the connect request's
\* retries forgotten (as Linux nr_in.c and LinBPQ L4Code.c do), and
\* what the session wrote while connecting sent as the window takes
\* it, on T1.
PeerConnectAck ==
    /\ state = "AwaitingAck"
    /\ Tick
    /\ state' = "Connected"
    /\ retries' = 0
    /\ LET k == Min(outbox, Window)
       IN /\ vs' = vs + k
          /\ outbox' = outbox - k
          /\ t1' = (k > 0)
          /\ IF k > 0 THEN Piggyback ELSE UNCHANGED <<last_acked, t2>>
    /\ UNCHANGED <<va, peer_choked, choked, naks, naked,
                   vr, reseq, peer_vs, misdelivered, goodbye>>

\* on_frame ConnectAck with choke in AwaitingAck: refused.
PeerRefuse ==
    /\ state = "AwaitingAck"
    /\ Tick
    /\ Close
    /\ UNCHANGED <<vs, va, peer_choked, choked, retries, naks, naked,
                   vr, last_acked, peer_vs, misdelivered, goodbye>>

\* accept() in AwaitingAccept.
Accept ==
    /\ state = "AwaitingAccept"
    /\ Tick
    /\ state' = "Connected"
    /\ UNCHANGED <<vs, va, outbox, peer_choked, choked, retries, naks, naked, t1, t2,
                   vr, last_acked, reseq, peer_vs, misdelivered, goodbye>>

\* refuse() in AwaitingAccept, and disconnect() there, which is the same.
Refuse ==
    /\ state = "AwaitingAccept"
    /\ Tick
    /\ Close
    /\ UNCHANGED <<vs, va, peer_choked, choked, retries, naks, naked,
                   vr, last_acked, peer_vs, misdelivered, goodbye>>

\* disconnect() in AwaitingAck with nothing held: given up on.  With
\* pieces held it is SessionGoodbye.
GiveUp ==
    /\ state = "AwaitingAck"
    /\ outbox = 0
    /\ Tick
    /\ Close
    /\ goodbye' = TRUE
    /\ UNCHANGED <<vs, va, peer_choked, choked, retries, naks, naked,
                   vr, last_acked, peer_vs, misdelivered>>

\* ================================================================
\* Sending
\* ================================================================

\* send() while the connect request is out: held until connected.
SessionSendConnecting ==
    /\ state = "AwaitingAck"
    /\ ~goodbye
    /\ Tick
    /\ outbox' = outbox + 1
    /\ UNCHANGED <<state, vs, va, peer_choked, choked, retries, naks, naked, t1, t2,
                   vr, last_acked, reseq, peer_vs, misdelivered, goodbye>>

\* send(): one more piece, and pump().
SessionSend ==
    /\ state = "Connected"
    /\ ~goodbye
    /\ Tick
    /\ LET k == IF peer_choked THEN 0 ELSE Min(outbox + 1, Window - Hold)
       IN /\ vs' = vs + k
          /\ outbox' = outbox + 1 - k
          /\ t1' = (Hold + k > 0 \/ (~BusyTimer /\ peer_choked /\ outbox + 1 - k > 0))
          /\ IF k > 0 THEN Piggyback ELSE UNCHANGED <<last_acked, t2>>
    /\ UNCHANGED <<state, va, peer_choked, choked, retries, naks, naked, vr, reseq, peer_vs, misdelivered, goodbye>>

\* on_ack: the far end's V(R) is anything from V(A) to V(S) (the rest
\* is ignored), with or without NAK and choke; then pump().  A NAK
\* sends the oldest unacknowledged frame again, which acknowledges --
\* at most N2 times in a row without progress, past which the far end
\* waits for T1 (the class of linux-netdev/mod-orphan PR 8).  Progress
\* in the same acknowledgment starts the count again before the NAK
\* is counted, as on_ack does.
PeerAck ==
    /\ state = "Connected"
    /\ Tick
    /\ \E nr \in va..vs, nak \in BOOLEAN, choke \in BOOLEAN :
        LET hold1 == vs - nr
            k == IF choke THEN 0 ELSE Min(outbox, Window - hold1)
            in_a_row == IF nr > va THEN 0 ELSE naks
            resends == nak /\ hold1 > 0 /\ in_a_row < MaxRetries
        IN /\ va' = nr
           /\ retries' = IF nr > va THEN 0 ELSE retries
           /\ naks' = IF resends THEN in_a_row + 1 ELSE in_a_row
           /\ peer_choked' = choke
           /\ vs' = vs + k
           /\ outbox' = outbox - k
           /\ IF goodbye /\ hold1 = 0 /\ outbox = 0
              THEN \* The last acknowledgment the goodbye waited on:
                   \* pump() sends the disconnect request, on T1.
                   /\ state' = "AwaitingDisconnectAck"
                   /\ t1' = TRUE
                   /\ t2' = FALSE
                   /\ UNCHANGED last_acked
              ELSE /\ UNCHANGED state
                   /\ t1' = (hold1 + k > 0 \/ (~BusyTimer /\ choke /\ outbox - k > 0))
                   /\ IF k > 0 \/ resends
                      THEN Piggyback
                      ELSE UNCHANGED <<last_acked, t2>>
    /\ UNCHANGED <<choked, vr, reseq, peer_vs, misdelivered, goodbye, naked>>

\* t1_expired in Connected: the far end's choke no longer waited on
\* either way; give up at N2 with a disconnect request; otherwise
\* everything unacknowledged again (which acknowledges), and pump().
T1Connected ==
    /\ state = "Connected" /\ t1
    /\ Tick
    /\ retries' = retries + 1
    /\ naks' = naks
    /\ UNCHANGED naked
    /\ peer_choked' = (BusyTimer /\ peer_choked)
    /\ IF retries + 1 > MaxRetries
       THEN /\ Close
            /\ UNCHANGED <<vs, va, last_acked>>
       ELSE LET k == IF peer_choked' THEN 0 ELSE Min(outbox, Window - Hold)
            IN /\ vs' = vs + k
               /\ outbox' = outbox - k
               /\ t1' = (Hold + k > 0)
               /\ Piggyback
               /\ UNCHANGED <<state, va, reseq>>
    /\ UNCHANGED <<choked, vr, peer_vs, misdelivered, goodbye>>

BusyExpired ==
    /\ BusyTimer
    /\ state = "Connected" /\ peer_choked
    /\ Tick
    /\ peer_choked' = FALSE
    /\ LET k == Min(outbox, Window - Hold)
       IN /\ vs' = vs + k
          /\ outbox' = outbox - k
          /\ t1' = (Hold + k > 0)
          /\ IF k > 0 THEN Piggyback ELSE UNCHANGED <<last_acked, t2>>
    /\ UNCHANGED <<state, va, choked, retries, naks, naked, vr, reseq, peer_vs, misdelivered, goodbye>>

\* ================================================================
\* Receiving
\* ================================================================

\* The far end sends another frame, within the window it was told.
PeerSends ==
    /\ state = "Connected"
    /\ Tick
    /\ peer_vs - last_acked < Window
    /\ peer_vs' = peer_vs + 1
    /\ UNCHANGED <<state, vs, va, outbox, peer_choked, choked, retries, naks, naked, t1, t2,
                   vr, last_acked, reseq, misdelivered, goodbye>>

\* on_data: a frame the far end sent arrives.  Taken as V(R) when its
\* wire number says so, and what was kept behind it with it; then an
\* acknowledgment at once when the window is full, else on T2.  Kept
\* and answered with a NAK when ahead within the window.  Answered
\* with an acknowledgment when behind.
PeerData ==
    /\ state = "Connected"
    /\ Tick
    /\ \E n \in Arrivable :
        LET ahead == Ahead(n)
        IN IF ahead = 0
           THEN LET v == Drain(vr + 1, reseq)
                    kept == {m \in reseq : m >= v}
                IN /\ vr' = v
                   /\ reseq' = kept
                   /\ naked' = 0
                   /\ misdelivered' = misdelivered \/ (n # vr)
                   /\ IF v - last_acked >= Window
                      THEN /\ last_acked' = v
                           /\ t2' = FALSE
                      ELSE /\ t2' = TRUE
                           /\ UNCHANGED last_acked
           ELSE IF ahead < Window
           THEN /\ reseq' = reseq \cup {n}
                /\ IF naked = 0
                   THEN /\ last_acked' = vr
                        /\ t2' = FALSE
                        /\ naked' = 1
                   ELSE UNCHANGED <<last_acked, t2, naked>>
                /\ UNCHANGED <<vr, misdelivered>>
           ELSE /\ last_acked' = vr
                /\ t2' = FALSE
                /\ UNCHANGED <<vr, reseq, misdelivered, naked>>
    /\ UNCHANGED <<state, vs, va, outbox, peer_choked, choked, retries, naks, t1, peer_vs, goodbye>>

\* t2_expired: the acknowledgment goes on its own.
T2Expired ==
    /\ state = "Connected" /\ t2
    /\ Tick
    /\ last_acked' = vr
    /\ t2' = FALSE
    /\ UNCHANGED <<state, vs, va, outbox, peer_choked, choked, retries, naks, naked, t1,
                   vr, reseq, peer_vs, misdelivered, goodbye>>

\* room(): a change of our choke goes out at once on an acknowledgment.
Room ==
    /\ state = "Connected"
    /\ Tick
    /\ choked' = ~choked
    /\ last_acked' = vr
    /\ t2' = FALSE
    /\ UNCHANGED <<state, vs, va, outbox, peer_choked, retries, naks, naked, t1,
                   vr, reseq, peer_vs, misdelivered, goodbye>>

\* ================================================================
\* Disconnecting
\* ================================================================

\* disconnect() in Connected or AwaitingAck with something owed: the
\* goodbye waits for the far end to take it all, and nothing the
\* session writes after it is taken.
SessionGoodbye ==
    /\ state \in {"AwaitingAck", "Connected"}
    /\ Hold > 0 \/ outbox > 0
    /\ ~goodbye
    /\ Tick
    /\ goodbye' = TRUE
    /\ UNCHANGED <<state, vs, va, outbox, peer_choked, choked, retries, naks, naked, t1, t2,
                   vr, last_acked, reseq, peer_vs, misdelivered>>

\* disconnect() in Connected with nothing owed: the request is out on
\* T1.
Disconnect ==
    /\ state = "Connected"
    /\ Hold = 0 /\ outbox = 0
    /\ Tick
    /\ state' = "AwaitingDisconnectAck"
    /\ goodbye' = TRUE
    /\ retries' = 0
    /\ naks' = naks
    /\ UNCHANGED naked
    /\ t1' = TRUE
    /\ t2' = FALSE
    /\ UNCHANGED <<vs, va, outbox, peer_choked, choked,
                   vr, last_acked, reseq, peer_vs, misdelivered>>

\* on_frame DisconnectRequest: acknowledged and closed, wherever the
\* circuit was but Closed.  In AwaitingAck the far end's connect
\* acknowledgment was lost, and the answer is a reset naming our own
\* pair, the far end's being unknown.
PeerDisconnectRequest ==
    /\ state \in {"AwaitingAck", "Connected", "AwaitingAccept", "AwaitingDisconnectAck"}
    /\ Tick
    /\ Close
    /\ UNCHANGED <<vs, va, peer_choked, choked, retries, naks, naked,
                   vr, last_acked, peer_vs, misdelivered, goodbye>>

\* A reset, the far end having no such circuit: closed wherever the
\* circuit was but Closed, and not answered.  cut_off(), once the link
\* has gone and no other route is left, is the same step.
PeerReset ==
    /\ state \in {"AwaitingAck", "Connected", "AwaitingAccept", "AwaitingDisconnectAck"}
    /\ Tick
    /\ Close
    /\ UNCHANGED <<vs, va, peer_choked, choked, retries, naks, naked,
                   vr, last_acked, peer_vs, misdelivered, goodbye>>

\* Circuits::requested, a connect request with the far end's name for
\* this circuit that is not a repeat of the one it was made for: the
\* far end has restarted and forgotten the circuit, which is closed as
\* on a reset.  The call the request makes is another circuit.
PeerAsksAnew ==
    /\ state \in {"Connected", "AwaitingAccept", "AwaitingDisconnectAck"}
    /\ Tick
    /\ Close
    /\ UNCHANGED <<vs, va, peer_choked, choked, retries, naks, naked,
                   vr, last_acked, peer_vs, misdelivered, goodbye>>

\* on_frame DisconnectAck, or ConnectAck with choke, once the circuit
\* is made: closed, whether or not we asked.
PeerDisconnectAck ==
    /\ state \in {"Connected", "AwaitingDisconnectAck"}
    /\ Tick
    /\ Close
    /\ UNCHANGED <<vs, va, peer_choked, choked, retries, naks, naked,
                   vr, last_acked, peer_vs, misdelivered, goodbye>>

\* t1_expired while a connect or disconnect request is out: again,
\* or given up at N2.
T1Request ==
    /\ state \in {"AwaitingAck", "AwaitingDisconnectAck"} /\ t1
    /\ Tick
    /\ retries' = retries + 1
    /\ naks' = naks
    /\ UNCHANGED naked
    /\ IF retries + 1 > MaxRetries
       THEN Close
       ELSE UNCHANGED <<state, t1, t2, outbox, reseq>>
    /\ UNCHANGED <<vs, va, peer_choked, choked, vr, last_acked, peer_vs, misdelivered, goodbye>>

Next ==
    \/ PeerConnectAck
    \/ PeerRefuse
    \/ Accept
    \/ Refuse
    \/ GiveUp
    \/ SessionSendConnecting
    \/ SessionSend
    \/ PeerAck
    \/ T1Connected
    \/ BusyExpired
    \/ PeerSends
    \/ PeerData
    \/ T2Expired
    \/ Room
    \/ SessionGoodbye
    \/ Disconnect
    \/ PeerDisconnectRequest
    \/ PeerReset
    \/ PeerAsksAnew
    \/ PeerDisconnectAck
    \/ T1Request

Spec == Init /\ [][Next]_vars

\* ================================================================
\* Safety
\* ================================================================

TypeOK ==
    /\ state \in States
    /\ vs \in Nat
    /\ va \in 0..vs
    /\ outbox \in Nat
    /\ peer_choked \in BOOLEAN
    /\ choked \in BOOLEAN
    /\ retries \in Nat
    /\ naks \in Nat
    /\ naked \in Nat
    /\ t1 \in BOOLEAN
    /\ t2 \in BOOLEAN
    /\ vr \in Nat
    /\ last_acked \in 0..vr
    /\ reseq \subseteq Nat
    /\ peer_vs \in Nat
    /\ misdelivered \in BOOLEAN
    /\ goodbye \in BOOLEAN

\* Never more than a window unacknowledged.
WindowHolds == Hold <= Window

\* A piece waits only when it cannot go.
QueueOnlyWhenBlocked ==
    (state = "Connected" /\ outbox > 0) => (Hold = Window \/ peer_choked)

\* T1 runs exactly while something is unacknowledged, or the far end's
\* choke holds a piece back, or a request is out.
T1RunsWhileWaiting ==
    /\ (state = "Connected" => (t1 <=> (Hold > 0 \/ (~BusyTimer /\ peer_choked /\ outbox > 0))))
    /\ (state \in {"AwaitingAck", "AwaitingDisconnectAck"} => t1)

\* What is kept is ahead of V(R), within the window, and was sent.
ReseqAhead ==
    \A m \in reseq : m > vr /\ m < vr + Window /\ m < peer_vs

\* An acknowledgment owed is on T2, and never a window's worth.
AckOwedIsTimed ==
    /\ (state = "Connected" /\ vr > last_acked) => t2
    /\ vr - last_acked < Window
    /\ (t2 => (state = "Connected" /\ vr > last_acked))

\* Every frame taken as V(R) was V(R).
NoMisdelivery == ~misdelivered

\* The far end never gets more than a window past what it was told.
PeerWithinWindow == peer_vs - last_acked <= Window

\* N2 retries and the circuit closes: only a closed one has counted
\* past N2.
RetriesBounded ==
    /\ retries <= MaxRetries + 1
    /\ state # "Closed" => retries <= MaxRetries

\* A NAK is answered at once only N2 times in a row.
NaksBounded == naks <= MaxRetries

OneNakPerGap == naked <= 1

\* The disconnect request goes only once the far end has taken
\* everything the session wrote, since it would never see the rest.
NothingOwedAtDisconnect ==
    state = "AwaitingDisconnectAck" => (Hold = 0 /\ outbox = 0)

\* A goodbye waits only while something is owed, and never once the
\* circuit is closing.
GoodbyeWaitsOnlyWhileOwed ==
    (goodbye /\ state \in {"AwaitingAck", "Connected"}) => (Hold > 0 \/ outbox > 0)

\* Gone means gone: no timers, nothing queued or kept.
ClosedIsFinal ==
    state = "Closed" => (~t1 /\ ~t2 /\ outbox = 0 /\ reseq = {})

SafetyInvariant ==
    /\ TypeOK
    /\ WindowHolds
    /\ QueueOnlyWhenBlocked
    /\ T1RunsWhileWaiting
    /\ ReseqAhead
    /\ AckOwedIsTimed
    /\ NoMisdelivery
    /\ PeerWithinWindow
    /\ RetriesBounded
    /\ NaksBounded
    /\ OneNakPerGap
    /\ NothingOwedAtDisconnect
    /\ GoodbyeWaitsOnlyWhileOwed
    /\ ClosedIsFinal

====
