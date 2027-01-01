---- MODULE ax25_rej_recovery ----
\* Go-back-N recovery between two AX.25 stations in REJ mode: the
\* peer's sender, which sends again from N(R) on a REJ and from V(A)
\* on the answer to its enquiry, and our receiver, over a channel that
\* keeps each direction in order but fades, losing a run of frames in
\* flight, and copies a frame.
\*
\* ax25_connected.tla's peer chooses its frames freely and has no
\* channel: what it sends arrives at once or not at all.  That is how a
\* REJ storm lived there unseen (urf-vrs): after the frame a REJ asked
\* for arrived, a frame buffered past a second gap had the receiver
\* reject again at the new V(R), once for each frame of the go-back-N
\* burst in flight, and each REJ sent the peer back for the whole
\* window.  One fade of r frames ahead of a buffered one cost r REJs
\* and r bursts of up to k frames each: about a thousand frames at
\* k = 32, which is where the paired property test's settle phase gave
\* up.  It is quadratic, not endless, so no property that asks only
\* whether the link goes quiet in the end can tell the two rules
\* apart.  What does is what recovery costs: one REJ for each fault
\* the channel makes (RejectsPerFault).  Under the rule of before
\* (RejectsAGapLeft) TLC violates it with one fade
\* (ax25_rej_recovery_gap.cfg).  That recovery ends at all is
\* Recovers, under fairness, with the channel's faults bounded.
\*
\* RejectsPerFault holds for a session that takes each frame as it
\* arrives (SessionKeepsUp), and not for one that lags
\* (ax25_rej_recovery_session_lags.cfg checks the rest).
\*
\* Our receiver is state.rs's (Connected::on_i_ns, file,
\* reject_response, take_rx_data, on_t2_expired, answer_poll): the
\* receive buffer is measured from what the session has read, a full
\* one is RNR, a frame outside the window V(R) to V(R)+k-1 is
\* discarded and draws nothing (the draft of AX.25 2.3 4.4.2, as X.25
\* 2.4.6.4(a); urf-knn.68.615), one in the window that is out of
\* sequence, or past the room the session has left, or a copy of one
\* buffered past V(R), is REJ unless one stands, and the frame V(R)
\* waits for ends the exception and is never rejected (4.3.2.3, SDL
\* C4.4c).  The sender is the same file's
\* transmit side (on_s_frame, on_s_kind, on_final_response,
\* TimerRecovery::on_t1_expired): a REJ sends again from its N(R) at
\* most N2 times in a row with nothing acknowledged, a
\* final RR that leaves frames unacknowledged sends them again
\* from V(A) (SDL C4.5b), once for each enquiry (urf-knn.68.671), and T1
\* asks with RR P=1 up to N2 times, which a final RNR starts counting
\* again (urf-knn.68.670).
\*
\* A sender over a channel that makes no fault never gives up, however
\* long the session leaves the receiver full, where the count starts over
\* on progress too (UnfaultedStaysUp, ax25_rej_recovery_busy.cfg).
\*
\* What it leaves out: sequence numbers are counted, not taken modulo
\* M, which is exact while k <= M/2, as ax25_connected.tla's
\* configurations keep it (the ambiguous band is empty); data goes one
\* way; T1 runs out only when nothing is in flight and T2 has answered,
\* T1 being longer than the round trip, which the retransmissions of
\* AX.25 assume (ax25_collision_stale.cfg has a frame that outlives
\* it); SREJ is ax25_srej_recovery.tla's; the session above the receive
\* buffer, the link coming and going, and DAMA are ax25_connected.tla's
\* and ax25_outbox.tla's.
\*
\* To check:
\*   tlc -deadlock -config ax25_rej_recovery.cfg ax25_rej_recovery
\*   tlc -deadlock -config ax25_rej_recovery_session_lags.cfg ax25_rej_recovery
\*   tlc -deadlock -config ax25_rej_recovery_busy.cfg ax25_rej_recovery
\*   tlc -deadlock -config ax25_rej_recovery_gap.cfg ax25_rej_recovery
\*   (the rule of before: RejectsPerFault is violated)

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Total,          \* I frames the peer's session writes
    Window,         \* k at both ends: frames outstanding, and room to receive
    N2,             \* T1 expiries, and REJ bursts in a row, before giving up
    MaxFaults,      \* fades and copies the channel makes, in all
    SessionKeepsUp, \* the session takes each frame as it arrives
    RestartsOnProgress, \* packetd's n2_restarts_on_progress: a frame
                    \* newly acknowledged starts the count toward N2 over
    RejectsAGapLeft \* the rule before urf-vrs: a frame that leaves a gap
                    \* past V(R) is rejected, in sequence or not, and a
                    \* copy of one buffered is not

ASSUME Total \in Nat \ {0}
ASSUME Window \in Nat \ {0}
ASSUME N2 \in Nat \ {0}
ASSUME MaxFaults \in Nat
ASSUME SessionKeepsUp \in BOOLEAN
ASSUME RejectsAGapLeft \in BOOLEAN
ASSUME RestartsOnProgress \in BOOLEAN

VARIABLES
    s_va,       \* sender: V(A)
    s_vs,       \* sender: V(S)
    s_busy,     \* sender: the receiver said RNR
    s_rejects,  \* sender: REJ bursts in a row with nothing acknowledged
    s_rc,       \* sender: enquiries since recovery began or a final RNR
    s_gaveup,   \* sender: N2 enquiries went unanswered, and the link is down
    s_recovering, \* sender: TimerRecovery, and otherwise Connected
    s_resend,   \* sender: when what is unacknowledged goes again: on the
                \* answer to the enquiry, when the receiver is busy no
                \* more, or it has gone since the enquiry
    r_read,     \* receiver: the next frame the session takes
    r_vr,       \* receiver: V(R)
    r_buf,      \* receiver: what it holds that the session has not taken
    r_rej,      \* receiver: the reject exception
    r_ack,      \* receiver: an acknowledgment is owed, which T2 sends
    r_busy,     \* receiver: it said RNR
    to_r,       \* the channel to the receiver: I frames and enquiries
    to_s,       \* the channel to the sender: RR, RNR and REJ
    faults,     \* fades and copies so far
    rejected    \* REJs the receiver has sent

vars == <<s_va, s_vs, s_busy, s_rejects, s_rc, s_gaveup, s_recovering, s_resend,
          r_read, r_vr, r_buf, r_rej, r_ack, r_busy,
          to_r, to_s, faults, rejected>>
sender == <<s_va, s_vs, s_busy, s_rejects, s_rc, s_gaveup, s_recovering, s_resend>>
receiver == <<r_read, r_vr, r_buf, r_rej, r_ack, r_busy>>

IFrame(n) == [k |-> "I", n |-> n]
Enquiry == [k |-> "Poll", n |-> 0]
S(kind, nr, f) == [k |-> kind, n |-> nr, f |-> f]

\* V(R): the first frame from the read cursor not yet held.
VrOf(buf) ==
    CHOOSE n \in r_read..(r_read + Window) :
        n \notin buf /\ \A m \in r_read..(n - 1) : m \in buf

\* The frames from `from` up to V(S), in order: what goes again.
From(from) == [i \in 1..(s_vs - from) |-> IFrame(from + i - 1)]

Init ==
    /\ s_va = 0 /\ s_vs = 0 /\ s_busy = FALSE /\ s_rejects = 0
    /\ s_rc = 0 /\ s_gaveup = FALSE
    /\ s_recovering = FALSE /\ s_resend = "on answer"
    /\ r_read = 0 /\ r_vr = 0 /\ r_buf = {} /\ r_rej = FALSE
    /\ r_ack = FALSE /\ r_busy = FALSE
    /\ to_r = <<>> /\ to_s = <<>>
    /\ faults = 0 /\ rejected = 0

\* ================================================================
\* The sender
\* ================================================================

\* The session's next frame, while the link is up, the
\* receiver not busy and the window open.
Send ==
    /\ ~s_gaveup /\ ~s_busy
    /\ s_vs < Total /\ s_vs - s_va < Window
    /\ to_r' = Append(to_r, IFrame(s_vs))
    /\ s_vs' = s_vs + 1
    /\ UNCHANGED <<s_va, s_busy, s_rejects, s_rc, s_gaveup, s_recovering, s_resend, receiver,
                   to_s, faults, rejected>>

\* An S frame arrives.  An N(R) outside [V(A), V(S)] is error J and
\* changes nothing.  One that moves V(A) ends a run of REJs.  The final
\* response to an enquiry ends recovery if it leaves nothing
\* unacknowledged, and otherwise, unless it is RNR, has the rest sent
\* again from V(A), if it has not been since the enquiry.
\* A REJ has the rest sent again from its N(R), unless N2 have in a row.
SenderHears ==
    /\ to_s # <<>>
    /\ to_s' = Tail(to_s)
    /\ LET fr == Head(to_s)
           nr == fr.n
           rejects == IF nr > s_va THEN 0 ELSE s_rejects
           rc == IF RestartsOnProgress /\ nr > s_va THEN 0 ELSE s_rc
       IN
       IF s_gaveup \/ nr < s_va \/ nr > s_vs
       THEN UNCHANGED <<sender, to_r>>
       ELSE
           /\ s_va' = nr
           /\ IF fr.f /\ s_recovering
              THEN /\ s_busy' = (fr.k = "RNR")
                   /\ s_rejects' = rejects
                   /\ s_recovering' = (nr # s_vs)
                   /\ s_rc' = IF nr = s_vs \/ fr.k = "RNR" THEN 0 ELSE rc
                   /\ s_resend' = CASE nr = s_vs -> "on answer"
                                    [] nr # s_vs /\ fr.k = "RNR" -> "when not busy"
                                    [] OTHER -> "done"
                   /\ to_r' = IF nr = s_vs \/ fr.k = "RNR" \/ s_resend = "done"
                              THEN to_r
                              ELSE to_r \o From(nr)
              ELSE /\ s_busy' = (fr.k = "RNR")
                   /\ s_rc' = rc
                   /\ UNCHANGED s_recovering
                   /\ s_resend' =
                        CASE s_resend # "when not busy" \/ fr.k = "RNR" -> s_resend
                          [] s_resend = "when not busy" /\ fr.k = "RR"
                                /\ nr # s_vs -> "done"
                          [] OTHER -> "on answer"
                   /\ IF fr.k = "REJ" /\ rejects < N2
                      THEN s_rejects' = rejects + 1 /\ to_r' = to_r \o From(nr)
                      ELSE IF fr.k = "RR" /\ s_resend = "when not busy"
                      THEN s_rejects' = rejects /\ to_r' = to_r \o From(nr)
                      ELSE s_rejects' = rejects /\ UNCHANGED to_r
           /\ UNCHANGED <<s_vs, s_gaveup>>
    /\ UNCHANGED <<receiver, faults, rejected>>

\* T1 runs out, with nothing in flight and nothing owed by T2: in
\* Connected while frames are outstanding or the receiver is busy, and
\* in recovery always.  It asks with RR P=1, up to N2 times, and then
\* gives up.
T1 ==
    /\ ~s_gaveup
    /\ to_r = <<>> /\ to_s = <<>> /\ ~r_ack
    /\ s_va < s_vs \/ s_busy \/ s_recovering
    /\ IF s_rc >= N2
       THEN s_gaveup' = TRUE /\ UNCHANGED <<s_rc, s_recovering, s_resend, to_r>>
       ELSE /\ s_rc' = s_rc + 1 /\ s_recovering' = TRUE
            /\ s_resend' = IF s_resend = "done" THEN "on answer" ELSE s_resend
            /\ to_r' = Append(to_r, Enquiry)
            /\ UNCHANGED s_gaveup
    /\ UNCHANGED <<s_va, s_vs, s_busy, s_rejects, receiver, to_s, faults, rejected>>

\* ================================================================
\* The receiver
\* ================================================================

\* What a frame out of sequence calls for: REJ at V(R), unless one
\* stands.  It says what an acknowledgment owed would, so none is owed
\* after it (urf-knn.68.672).
RejectOutOfSequence ==
    IF r_rej
    THEN UNCHANGED <<r_rej, r_ack, to_s, rejected>>
    ELSE /\ r_rej' = TRUE
         /\ r_ack' = FALSE
         /\ to_s' = Append(to_s, S("REJ", r_vr, FALSE))
         /\ rejected' = rejected + 1

\* An I frame arrives (on_i_ns, file).
ReceiveI(ns) ==
    LET buf == r_buf \cup {ns}
        vr == VrOf(buf)
        read == IF SessionKeepsUp THEN vr ELSE r_read
        kept == {m \in buf : m >= read}
        full == Cardinality(kept) = Window
        inseq == ns = r_vr
        \* What the exception is once the frame is taken, and whether a
        \* REJ goes, under each rule.
        exc == IF inseq THEN FALSE ELSE r_rej
        rej == IF RejectsAGapLeft
               THEN ~exc /\ \E m \in buf : m > vr
               ELSE ~inseq /\ ~r_rej
        rejs == IF rej THEN <<S("REJ", vr, FALSE)>> ELSE <<>>
    IN
    CASE Cardinality(r_buf) = Window ->
            /\ r_busy' = TRUE
            /\ r_ack' = (r_ack \/ ~r_busy)
            /\ UNCHANGED <<r_read, r_vr, r_buf, r_rej, to_s, rejected>>
      [] ns < r_vr \/ ns >= r_vr + Window ->
            \* Outside the window: a duplicate.  It is discarded, and
            \* nothing is sent for it.
            UNCHANGED <<receiver, to_s, rejected>>
      [] ns >= r_read + Window ->
            \* In the window by V(R), and past the room the session has
            \* left: rejected as out of sequence.
            /\ RejectOutOfSequence
            /\ UNCHANGED <<r_read, r_vr, r_buf, r_busy>>
      [] ns \in r_buf ->
            \* A copy of one held past V(R): a duplicate, rejected under
            \* the rule since urf-vrs and dropped under the rule of before.
            /\ IF RejectsAGapLeft
               THEN UNCHANGED <<r_rej, r_ack, to_s, rejected>>
               ELSE RejectOutOfSequence
            /\ UNCHANGED <<r_read, r_vr, r_buf, r_busy>>
      [] OTHER ->
            \* Taken, and, where it moves V(R) or fills the buffer, so
            \* acknowledged when T2 runs out or a REJ or RNR goes.
            \* A session that keeps up takes what is in sequence at once.
            /\ r_buf' = kept
            /\ r_read' = read
            /\ r_vr' = vr
            /\ r_rej' = (exc \/ rej)
            /\ to_s' = to_s \o rejs
            /\ rejected' = rejected + Len(rejs)
            /\ r_busy' = (r_busy \/ full)
            /\ r_ack' = (full \/ ((r_ack \/ inseq) /\ ~rej))

\* An enquiry arrives: answered at once, RR or RNR with F set at V(R),
\* which says all an owed acknowledgment would (answer_poll).
ReceivePoll ==
    /\ r_ack' = FALSE
    /\ to_s' = Append(to_s, S(IF r_busy THEN "RNR" ELSE "RR", r_vr, TRUE))
    /\ UNCHANGED <<r_read, r_vr, r_buf, r_rej, r_busy, rejected>>

ReceiverHears ==
    /\ to_r # <<>>
    /\ to_r' = Tail(to_r)
    /\ IF Head(to_r).k = "I"
       THEN ReceiveI(Head(to_r).n)
       ELSE ReceivePoll
    /\ UNCHANGED <<sender, faults>>

\* The session takes the next frame.  Where the buffer was full this
\* makes room, and the RNR is withdrawn with RR (take_rx_data).
Take ==
    /\ r_read < r_vr
    /\ r_buf' = r_buf \ {r_read}
    /\ r_read' = r_read + 1
    /\ IF r_busy
       THEN /\ r_busy' = FALSE /\ r_ack' = FALSE
            /\ to_s' = Append(to_s, S("RR", r_vr, FALSE))
       ELSE UNCHANGED <<r_busy, r_ack, to_s>>
    /\ UNCHANGED <<sender, r_vr, r_rej, to_r, faults, rejected>>

\* T2 runs out with an acknowledgment owed: RR at V(R).
T2 ==
    /\ r_ack
    /\ r_ack' = FALSE
    /\ to_s' = Append(to_s, S(IF r_busy THEN "RNR" ELSE "RR", r_vr, FALSE))
    /\ UNCHANGED <<sender, r_read, r_vr, r_buf, r_rej, r_busy, to_r, faults, rejected>>

\* ================================================================
\* The channel
\* ================================================================

\* A fade: a run of frames in flight one way is lost.
Fade ==
    /\ faults < MaxFaults
    /\ \E c \in {"to_r", "to_s"} :
        LET ch == IF c = "to_r" THEN to_r ELSE to_s
        IN \E i \in 1..Len(ch), j \in 1..Len(ch) :
            /\ i <= j
            /\ LET left == SubSeq(ch, 1, i - 1) \o SubSeq(ch, j + 1, Len(ch))
               IN IF c = "to_r"
                  THEN to_r' = left /\ UNCHANGED to_s
                  ELSE to_s' = left /\ UNCHANGED to_r
    /\ faults' = faults + 1
    /\ UNCHANGED <<sender, receiver, rejected>>

\* A copy: the frame next to arrive one way arrives twice.
Copy ==
    /\ faults < MaxFaults
    /\ \/ to_r # <<>> /\ to_r' = <<Head(to_r)>> \o to_r /\ UNCHANGED to_s
       \/ to_s # <<>> /\ to_s' = <<Head(to_s)>> \o to_s /\ UNCHANGED to_r
    /\ faults' = faults + 1
    /\ UNCHANGED <<sender, receiver, rejected>>

Next ==
    \/ Send \/ SenderHears \/ T1
    \/ ReceiverHears \/ Take \/ T2
    \/ Fade \/ Copy

\* Every station does what it can; the channel need not fault.
Fairness ==
    /\ WF_vars(Send) /\ WF_vars(SenderHears) /\ WF_vars(T1)
    /\ WF_vars(ReceiverHears) /\ WF_vars(Take) /\ WF_vars(T2)

Spec == Init /\ [][Next]_vars /\ Fairness

\* ================================================================
\* Properties
\* ================================================================

TypeOK ==
    /\ s_va \in 0..Total /\ s_vs \in 0..Total
    /\ s_busy \in BOOLEAN /\ s_rejects \in 0..N2
    /\ s_rc \in 0..N2 /\ s_gaveup \in BOOLEAN /\ s_recovering \in BOOLEAN
    /\ s_resend \in {"on answer", "when not busy", "done"}
    /\ r_read \in 0..Total /\ r_vr \in 0..Total
    /\ r_buf \subseteq 0..(Total - 1)
    /\ r_rej \in BOOLEAN /\ r_ack \in BOOLEAN /\ r_busy \in BOOLEAN
    /\ faults \in 0..MaxFaults /\ rejected \in Nat

\* Nothing is acknowledged that the receiver does not hold or has not
\* handed up, nothing held is past what was sent, and neither end has
\* more than its window.
Acknowledged ==
    /\ s_va <= r_vr /\ r_vr <= s_vs
    /\ r_read <= r_vr
    /\ s_vs - s_va <= Window
    /\ r_buf \subseteq r_read..(r_read + Window - 1)
    /\ \A n \in r_read..(r_vr - 1) : n \in r_buf

\* Recovery costs one REJ for each fault of the channel: a REJ asks
\* for what a fade lost or what a copy put out of sequence, and a
\* frame of the burst it draws, arriving in sequence, does not ask
\* again (urf-vrs).  ax25_rej_recovery_gap.cfg violates it.
RejectsPerFault == rejected <= faults

\* A sender gives up only on a channel that has lost or copied
\* something: one whose receiver hears every poll and answers that it is
\* busy keeps the link (urf-knn.68.670).
UnfaultedStaysUp == faults = 0 => ~s_gaveup

\* The frame V(R) waits for is never answered with REJ, whatever gap
\* the frames held past it leave (4.3.2.3, SDL C4.4c; urf-vrs).
InSequenceNeverRejected ==
    [][ReceiverHears /\ Head(to_r).k = "I" /\ Head(to_r).n = r_vr
       => rejected' = rejected]_vars

\* With the channel's faults bounded, recovery ends: everything the
\* session wrote is acknowledged and handed up and nothing is in
\* flight, or the sender gave up after N2 enquiries.
Done ==
    /\ s_va = Total /\ r_read = Total
    /\ to_r = <<>> /\ to_s = <<>>

Recovers == <>[](Done \/ s_gaveup)

====
