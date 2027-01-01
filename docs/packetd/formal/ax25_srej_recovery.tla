---- MODULE ax25_srej_recovery ----
\* Recovery from lost I frames by selective reject between two AX.25
\* stations: the peer's sender, which sends again the frames an SREJ
\* names, and our receiver, which holds a frame out of sequence and
\* asks for the ones missing before it (urf-73c.12).  The channel is
\* ax25_rej_recovery.tla's: it keeps each direction in order, loses a
\* run of frames in flight, and copies a frame.
\*
\* That module has go-back-N alone.  This one has the reject mode as a
\* constant, RejectMode, so the same stations recover by REJ, by an
\* SREJ for each missing frame, and by the multi-frame SREJ whose
\* information field lists the frames after the first.  It differs in
\* four more ways.  The sender may set P on an I frame, as LinBPQ does
\* on the last of a window, so a poll can arrive while a frame is
\* missing without T1 having run out.  What the receiver has to say
\* waits in a queue until the link thread sends it, so an SREJ may
\* still be waiting when such a poll arrives.  A frame that fills the
\* receive buffer makes the receiver busy before the session has taken
\* anything, as it does in the code.  And the channel can be held to
\* losing I frames (OnlyLosesI), which is when the cost of recovery
\* can be compared with what was lost.
\*
\* The receiver is packetd's (state.rs): Hear is Connected::on_i_ns and
\* file, Reject is reject_response, Select is select, OutOfSequence is
\* reject_out_of_sequence, Answer is answer_poll, Taken is
\* take_rx_data and T2 is on_t2_expired.  Push is TransmitWindow::push
\* (tx_window.rs) and Flush its take_frames.  The sender is the same
\* file's transmit side: Acknowledges is SFrame::new, OnSFrame is
\* Connected::on_s_frame and on_s_kind with rejected and send_selected,
\* OnFinal is TimerRecovery::on_final_response with resend, and T1 is
\* on_t1_expired.  Selected::read is the sequence an SREJ carries here,
\* N(R) first; a list that cannot be read is not modeled.
\*
\* A sender that has set P on an I frame waits for the answer as
\* packetd waits for the answer to its own enquiry, in timer recovery,
\* until a response with F set acknowledges everything it has sent.
\* packetd itself sets P on no I frame, so this sender is LinBPQ's poll
\* joined to packetd's reading of the answer, which is the one 4.4.4
\* describes: a frame an SREJ has drawn since the poll is not sent
\* again for the next SREJ with F set (sent_since_enquiry).
\*
\* A frame is told from an old copy by its number modulo Modulus.
\* With k past half of that, a frame at least Modulus - k ahead of V(R)
\* may be an old one, and the receiver drops it (InBand) and answers
\* REJ.  Under selective reject k is at most half the modulus, which is
\* an assumption below: packetd settles no larger one with it
\* (Recovery::new, recovery.rs), so InBand holds in REJ mode alone.
\* What is still dropped under selective reject is a frame past the
\* window, which the sender may send while the session lags.  Where that
\* happens while an SREJ stands, the receiver asks for the frame by REJ
\* once every frame asked for by SREJ has arrived (urf-73c.20).
\*
\* What it leaves out.  Apart from that, sequence numbers are counted,
\* not taken modulo M.  Data goes one way, so no I frame of
\* ours carries N(R).  T1 runs out only when nothing is in flight or
\* waiting, as in ax25_rej_recovery.tla.  An I frame sent again has
\* P clear, where LinBPQ sets it.  No window here reaches the limit
\* of eight frames to a gap.
\*
\* A REJ has everything from its N(R) sent again, received or not,
\* so no bound by what was lost holds for it.  What bounds go-back-N
\* is one REJ for each fault (RejectsPerFault), in every reject
\* mode.  AgainPerLoss therefore counts what SREJs have sent again,
\* and what the answer to a poll has sent again while a frame is
\* missing and no REJ stands.
\*
\* What it found.  An SREJ with F clear that acknowledges what comes
\* before its N(R), as packetd once read it, has the sender drop a
\* frame that has not arrived (NothingLost, urf-73c.9).
\*
\* A poll answered RR at V(R) while a frame is missing has every
\* frame from there sent again, after the SREJ had drawn the one
\* that was lost (AgainPerLoss, urf-73c.14).  An SREJ for each
\* missing frame is no answer either where the form is plain: when
\* two frames are lost and the SREJs the gap drew have gone before
\* the poll is heard, 4.4.4 has the sender pass over a second SREJ
\* with F set, but the one for the second frame has F clear, and
\* that frame goes twice (urf-73c.16).  One SREJ at V(R) with F set
\* is what 4.4.4 asks for, and the bound holds with it in both
\* forms.
\*
\* A REJ and an SREJ for the same frames have them sent twice, so
\* 4.3.2.4 lets neither go while the other stands (RejectsApart,
\* urf-73c.17).  A poll heard while a REJ stands is then answered
\* RR, and the sender, which takes that as reason to go back too,
\* sends the same frames again a second time, as it does in REJ
\* mode.  Where the REJ has not gone yet it is itself the answer,
\* with F set, as figure C4.4c has it, and the sender goes back
\* once (urf-73c.21).
\*
\* With k past half the modulus, frames sent again draw a REJ though
\* the channel did nothing wrong (RejectsPerFault, urf-knn.68.562).
\* At modulo 8 with k = 5 the sender polls in frame 0 and sends 1 to 4.
\* The answer to the poll acknowledges frame 0 alone, so the sender
\* sends 1 to 4 again, and the receiver, which has them all by then,
\* cannot tell the second frame 1 from a new frame 9.  This was found in
\* the multi-frame form, which is why selective reject is now held to
\* half the modulus.  In REJ mode the larger window stays, and so does
\* the extra REJ.  It costs one S frame, and no I frame unless the
\* sender has sent new ones since.
\*
\* A sender in timer recovery counts every enquiry until a response
\* acknowledges everything it has sent, so one whose new frames
\* cross each answer gives up at N2 with nothing lost at all
\* (Recovers, urf-73c.11).  packetd counts this way by default, as
\* figures C4.5b and C4.5c of AX.25 2.2 do.  With RestartsOnProgress,
\* its n2_restarts_on_progress, a frame that acknowledges something
\* new starts the count again, and the same sender recovers.  The
\* configurations that check anything else have N2 too large for the
\* count to matter.
\*
\* To check, each with tlc -deadlock -config CONFIG ax25_srej_recovery:
\*   ax25_srej_recovery.cfg                the multi-frame form
\*   ax25_srej_recovery_single.cfg         an SREJ for each frame
\*   ax25_srej_recovery_rej.cfg            REJ
\*   ax25_srej_recovery_session_lags.cfg   a session that lags
\*   ax25_srej_recovery_past_window.cfg    a session that lags, and a
\*                                         frame past the window
\*   ax25_srej_recovery_cost.cfg           the cost, multi-frame form
\*   ax25_srej_recovery_cost_single.cfg    the cost, an SREJ for each
\*   ax25_srej_recovery_progress.cfg       a count progress restarts
\*   ax25_srej_recovery_band.cfg           REJ, k past half the modulus
\* and these, each of which is expected to violate what it names:
\*   ax25_srej_recovery_f_clear.cfg        NothingLost
\*   ax25_srej_recovery_f_past_vr.cfg      FinalSrejIsTrue
\*   ax25_srej_recovery_poll_rr.cfg        AgainPerLoss (urf-73c.14)
\*   ax25_srej_recovery_answer_repeats.cfg AgainPerLoss (urf-73c.16)
\*   ax25_srej_recovery_rejects_together.cfg
\*                                         RejectsApart (urf-73c.17)
\*   ax25_srej_recovery_gives_up.cfg       Recovers (urf-73c.11)
\*   ax25_srej_recovery_band_repeats.cfg   RejectsPerFault
\*                                         (urf-knn.68.562)

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Total,          \* I frames the peer's session writes
    Window,         \* k at both ends: frames outstanding, and room to receive
    Modulus,        \* the modulus of the sequence numbers
    N2,             \* T1 expiries, and REJ bursts in a row, before giving up
    RestartsOnProgress,     \* T1 expiries are counted again from the last
                            \* frame that acknowledged something new
    MaxFaults,      \* fades and copies the channel makes, in all
    OnlyLosesI,     \* the channel loses I frames and does nothing else wrong
    SessionKeepsUp, \* the session takes each frame as it arrives
    RejectMode,     \* "REJ", "SREJ" or "SREJ multiframe", as XID settled it
    PollAnswer,     \* what answers a poll heard while a frame is missing:
                    \*   "RR"        RR at V(R)
                    \*   "all SREJ"  an SREJ for each missing frame, or one
                    \*               that lists them all
                    \*   "SREJ"      one SREJ at V(R), which lists the rest
                    \*               in the multi-frame form alone
    KeepsApart,     \* no SREJ goes while a REJ stands, and no REJ while a
                    \* selectively rejected frame is still missing
    FClearAcknowledges,     \* the rule before urf-73c.9: an SREJ
                            \* acknowledges up to its N(R) with F clear too
    SetsFPastVr             \* every SREJ has F set, wherever its N(R) is

ASSUME Total \in Nat \ {0}
ASSUME Window \in Nat \ {0}
ASSUME Modulus \in Nat /\ Modulus > Window
ASSUME N2 \in Nat \ {0}
ASSUME RestartsOnProgress \in BOOLEAN
ASSUME MaxFaults \in Nat
ASSUME OnlyLosesI \in BOOLEAN
ASSUME SessionKeepsUp \in BOOLEAN
ASSUME RejectMode \in {"REJ", "SREJ", "SREJ multiframe"}
ASSUME RejectMode # "REJ" => 2 * Window <= Modulus
ASSUME PollAnswer \in {"RR", "all SREJ", "SREJ"}
ASSUME KeepsApart \in BOOLEAN
ASSUME FClearAcknowledges \in BOOLEAN
ASSUME SetsFPastVr \in BOOLEAN

VARIABLES
    s,          \* the sender, a record:
                \*   va, vs      V(A) and V(S)
                \*   busy        the receiver said RNR
                \*   rejects     REJ bursts in a row, nothing acknowledged
                \*   recovering  in timer recovery: a poll is out, or its
                \*               answer left something unacknowledged
                \*   rc          enquiries T1 has sent since it was not,
                \*               since a final RNR, or since the last
                \*               progress where RestartsOnProgress
                \*   resend      when what is unacknowledged goes again:
                \*               on the answer to the poll, when the
                \*               receiver is busy no more, or it has gone
                \*               since the poll
                \*   selected    frames an SREJ has had sent again since
                \*               the last poll
                \*   gaveup      N2 enquiries did not end recovery
    r,          \* the receiver, a record:
                \*   read        the next frame the session takes
                \*   vr          V(R)
                \*   buf         what it holds and the session has not taken
                \*   rej         the reject exception: a REJ stands
                \*   asked       frames asked for by SREJ and still missing
                \*   dropped     frames dropped while `asked` was not empty,
                \*               and not held since
                \*   ack         an acknowledgment is owed, which T2 sends
                \*   busy        its buffer filled, and has had no room since
                \*   out         frames waiting to be sent
    given,      \* the frames the session has taken, in the order it did
    to_r,       \* the channel to the receiver: I frames and enquiries
    to_s,       \* the channel to the sender: RR, RNR, REJ and SREJ
    faults,     \* fades and copies so far
    lost,       \* I frames the channel has lost
    again,      \* I frames sent again for a frame missing among those held
    rejected    \* REJs the receiver has made

vars == <<s, r, given, to_r, to_s, faults, lost, again, rejected>>

IFrame(n, p) == [k |-> "I", n |-> n, p |-> p]
Enquiry == [k |-> "Poll", n |-> 0, p |-> TRUE]

\* A supervisory response.  `names` is what an SREJ asks for, N(R)'s
\* frame first.  `gap` is no part of the frame: it marks an RR that
\* answered a poll while the receiver held a frame past V(R) and no REJ
\* stood, so that what the RR has sent again is counted as the cost of
\* that gap.
S(kind, nr, f) == [k |-> kind, n |-> nr, f |-> f, names |-> <<>>, gap |-> FALSE]
Srej(names, f) ==
    [k |-> "SREJ", n |-> Head(names), f |-> f, names |-> names, gap |-> FALSE]

Selective == RejectMode # "REJ"

\* The frames of a set of numbers in ascending order.
InOrder(set) ==
    [i \in 1..Cardinality(set) |->
        CHOOSE n \in set : Cardinality({m \in set : m < n}) = i - 1]

Init ==
    /\ s = [va |-> 0, vs |-> 0, busy |-> FALSE, rejects |-> 0,
            recovering |-> FALSE, rc |-> 0, resend |-> "on answer",
            selected |-> {}, gaveup |-> FALSE]
    /\ r = [read |-> 0, vr |-> 0, buf |-> {}, rej |-> FALSE, asked |-> {},
            dropped |-> {}, ack |-> FALSE, busy |-> FALSE, out |-> <<>>]
    /\ given = <<>>
    /\ to_r = <<>> /\ to_s = <<>>
    /\ faults = 0 /\ lost = 0 /\ again = 0 /\ rejected = 0

\* ================================================================
\* The sender
\* ================================================================

\* What goes again from V(A), or from a REJ's N(R): every frame up to
\* V(S).
From(st, nr) == [i \in 1..(st.vs - nr) |-> IFrame(nr + i - 1, FALSE)]

\* The frames of `names` that are outstanding, in the order named.
Outstanding(st, names) == SelectSeq(names, LAMBDA n : n >= st.va /\ n < st.vs)

\* The session's next frame, while the link is up, the receiver not
\* busy and the window open.  P may be set on it unless a poll is out
\* already, and a poll clears the record of what an SREJ has drawn.
Send ==
    /\ ~s.gaveup /\ ~s.busy
    /\ s.vs < Total /\ s.vs - s.va < Window
    /\ \E p \in BOOLEAN :
        /\ p => ~s.recovering
        /\ to_r' = Append(to_r, IFrame(s.vs, p))
        /\ s' = [s EXCEPT !.vs = @ + 1,
                          !.recovering = @ \/ p,
                          !.selected = IF p THEN {} ELSE @]
    /\ UNCHANGED <<r, given, to_s, faults, lost, again, rejected>>

\* An S frame acknowledges what comes before its N(R), except that an
\* SREJ does so only with F set.
Acknowledges(fr) == fr.k # "SREJ" \/ fr.f \/ FClearAcknowledges

Acknowledge(st, nr) ==
    [st EXCEPT !.va = nr,
               !.rejects = IF nr > st.va THEN 0 ELSE @,
               !.rc = IF RestartsOnProgress /\ nr > st.va THEN 0 ELSE @,
               !.selected = {n \in @ : n >= nr}]

\* What hearing an S frame comes to: the sender after it, the frames
\* that go again, and how many of them were sent for a gap.
Heard(st, frames, cost) == [st |-> st, frames |-> frames, cost |-> cost]

\* An SREJ has the outstanding frames it names sent again, once each.
SendSelected(st, names) ==
    LET ns == Outstanding(st, names)
    IN Heard([st EXCEPT !.selected = @ \cup {ns[i] : i \in 1..Len(ns)}],
             [i \in 1..Len(ns) |-> IFrame(ns[i], FALSE)],
             Len(ns))

\* What was held back while the receiver was busy is held back no more.
NotHeld(resend) == IF resend = "when not busy" THEN "on answer" ELSE resend

\* The answer to a poll, a response with F set heard in timer recovery.
\* It ends recovery if it leaves nothing unacknowledged.  Otherwise an
\* SREJ has the frames it names sent again, passing over those sent
\* since the poll, an RNR sends nothing and starts the count of polls
\* over (urf-knn.68.670), and an RR or a REJ sends everything from V(A),
\* once for each poll (urf-knn.68.671).
OnFinal(fr) ==
    LET st == [Acknowledge(s, fr.n) EXCEPT !.busy = (fr.k = "RNR")]
        sent == st.selected
        rest == From(st, st.va)
    IN
    IF st.va = st.vs
    THEN Heard([st EXCEPT !.recovering = FALSE, !.rc = 0,
                          !.resend = "on answer"],
               <<>>, 0)
    ELSE CASE fr.k = "RNR" -> 
                Heard([st EXCEPT !.resend = "when not busy", !.rc = 0], <<>>, 0)
           [] fr.k = "SREJ" ->
                SendSelected([st EXCEPT !.resend = NotHeld(@)],
                             SelectSeq(fr.names, LAMBDA n : n \notin sent))
           [] fr.k \in {"RR", "REJ"} /\ st.resend = "done" ->
                Heard(st, <<>>, 0)
           [] OTHER -> Heard([st EXCEPT !.resend = "done"], rest,
                             IF fr.gap THEN Len(rest) ELSE 0)

\* Any other S frame.  An SREJ has the frames it names sent again and
\* leaves a busy receiver busy.  A REJ has everything from its N(R)
\* sent again, unless N2 have in a row.  In timer recovery the RR that
\* withdraws an RNR has sent what the RNR held back.
OnSFrame(fr) ==
    LET st == IF Acknowledges(fr) THEN Acknowledge(s, fr.n) ELSE s
        busy == IF fr.k = "SREJ" THEN st.busy ELSE fr.k = "RNR"
        next == [st EXCEPT !.busy = busy, 
                            !.resend = IF busy THEN @ ELSE NotHeld(@)]
        held == st.resend = "when not busy" /\ st.va < st.vs
    IN
    CASE fr.k = "SREJ" -> SendSelected(next, fr.names)
      [] fr.k = "REJ" /\ st.rejects < N2 /\ st.va < st.vs ->
            Heard([next EXCEPT !.rejects = @ + 1], From(next, fr.n), 0)
      [] fr.k = "RR" /\ held ->
            Heard([next EXCEPT !.resend = "done"], From(next, next.va), 0)
      [] OTHER -> Heard(next, <<>>, 0)

\* An N(R) outside [V(A), V(S)] is error J and changes nothing.
SenderHears ==
    /\ to_s # <<>>
    /\ to_s' = Tail(to_s)
    /\ LET fr == Head(to_s)
           heard == IF fr.f /\ s.recovering THEN OnFinal(fr) ELSE OnSFrame(fr)
       IN IF s.gaveup \/ fr.n < s.va \/ fr.n > s.vs
          THEN UNCHANGED <<s, to_r, again>>
          ELSE /\ s' = heard.st
               /\ to_r' = to_r \o heard.frames
               /\ again' = again + heard.cost
    /\ UNCHANGED <<r, given, faults, lost, rejected>>

\* T1 runs out, with nothing in flight, nothing waiting to be sent and
\* nothing owed by T2.  It asks with RR P=1, up to N2 times, and then
\* gives up.
T1 ==
    /\ ~s.gaveup
    /\ to_r = <<>> /\ to_s = <<>> /\ r.out = <<>> /\ ~r.ack
    /\ s.va < s.vs \/ s.busy \/ s.recovering
    /\ IF s.rc >= N2
       THEN s' = [s EXCEPT !.gaveup = TRUE] /\ UNCHANGED to_r
       ELSE /\ s' = [s EXCEPT !.recovering = TRUE, !.rc = @ + 1, !.selected = {},
                            !.resend = IF @ = "done" THEN "on answer" ELSE @]
            /\ to_r' = Append(to_r, Enquiry)
    /\ UNCHANGED <<r, given, to_s, faults, lost, again, rejected>>

\* ================================================================
\* The receiver
\* ================================================================

\* The queue of frames waiting to be sent: an RR or a REJ takes the
\* place of an RR that answers no poll, and nothing else is removed.
Push(out, fr) ==
    IF fr.k \in {"RR", "REJ"}
    THEN Append(SelectSeq(out, LAMBDA q : q.k # "RR" \/ q.f), fr)
    ELSE Append(out, fr)

Say(rx, fr) == [rx EXCEPT !.out = Push(@, fr)]

\* One past the last frame held, or V(R) where none is held past it.
High(rx) ==
    IF \E n \in rx.buf : n > rx.vr
    THEN 1 + CHOOSE n \in rx.buf : \A m \in rx.buf : m <= n
    ELSE rx.vr

Missing(rx) == {n \in rx.vr..(High(rx) - 1) : n \notin rx.buf}

Full(rx) == Cardinality(rx.buf) = Window

\* V(R) once `buf` is held: the first frame from the read cursor that
\* is not.
VrOf(rx, buf) ==
    CHOOSE n \in rx.read..(rx.read + Window) :
        n \notin buf /\ \A m \in rx.read..(n - 1) : m \in buf

\* Ask for each frame of `missing`, in order: one SREJ that lists them
\* where the multi-frame form was settled, and otherwise one for each.
\* F is set where N(R) is V(R).  The frames are asked for until they
\* arrive.
Select(rx, missing) ==
    LET ns == InOrder(missing)
        f(n) == n = rx.vr \/ SetsFPastVr
        srejs == IF RejectMode = "SREJ multiframe"
                 THEN <<Srej(ns, f(ns[1]))>>
                 ELSE [i \in 1..Len(ns) |-> Srej(<<ns[i]>>, f(ns[i]))]
    IN [rx EXCEPT !.out = @ \o srejs, !.asked = @ \cup missing]

\* A REJ says what an acknowledgment owed would, so none is owed after
\* it (urf-knn.68.672).
SayRej(rx) ==
    Say([rx EXCEPT !.rej = TRUE, !.ack = FALSE], S("REJ", rx.vr, FALSE))

\* What a frame out of sequence calls for where REJ is the answer: REJ
\* at V(R), unless one stands or a frame asked for by SREJ is missing.
OutOfSequence(rx) ==
    IF rx.rej \/ (KeepsApart /\ rx.asked # {}) THEN rx ELSE SayRej(rx)

\* Whether frame `ns` is outside the receive window, by its number.
Outside(rx, ns) == (ns - rx.vr) % Modulus >= Window

\* Whether frame `ns` may be an old one come again, by its number.
InBand(rx, ns) ==
    LET ahead == (ns - rx.vr) % Modulus
    IN ahead >= Modulus - Window /\ ahead < Window

\* A frame out of sequence that is not held.
Drop(rx, ns) ==
    OutOfSequence([rx EXCEPT !.dropped =
        IF rx.asked # {} THEN @ \cup {ns} ELSE @])

\* Once every frame asked for by SREJ has arrived, those dropped in the
\* meantime are asked for by REJ.
AskForDropped(rx) ==
    IF rx.asked = {} /\ rx.dropped # {}
    THEN OutOfSequence([rx EXCEPT !.dropped = {}])
    ELSE rx

\* What frame `ns`, now held, calls for.  Under selective reject that
\* is the gap it revealed between the last frame held before it, `high`
\* being one past that, and itself; a frame that fills a gap draws
\* nothing.  While a REJ stands the gap draws nothing either, since
\* what the REJ has sent again fills it.  A gap of more than half the
\* window draws REJ if no frame asked for by SREJ is missing, and
\* otherwise it is asked for as a narrower one is.
Reject(rx, ns, inseq, high) ==
    LET wide == ns - high > Window \div 2
    IN
    CASE ~Selective -> IF inseq THEN rx ELSE OutOfSequence(rx)
      [] Selective /\ ns <= high -> rx
      [] Selective /\ ns > high ->
            CASE KeepsApart /\ rx.rej -> rx
              [] ~(KeepsApart /\ rx.rej) /\ wide
                    /\ ~(KeepsApart /\ rx.asked # {}) -> SayRej(rx)
              [] OTHER -> Select(rx, high..(ns - 1))

\* An I frame arrives.  A full receiver drops it.  One outside the
\* window V(R) to V(R)+k-1, by its number, is a duplicate: it is
\* discarded and nothing is sent for it (the draft of AX.25 2.3 4.4.2;
\* urf-knn.68.615).  One the receiver cannot tell from an old one, or
\* past the room the session has left, is out of sequence, and a copy
\* of one held past V(R) is out of sequence in REJ mode and draws
\* nothing otherwise.  An acknowledgment is owed for a frame that moves
\* V(R) or fills the buffer.
Hear(rx, ns) ==
    LET buf == rx.buf \cup {ns}
        inseq == ns = rx.vr
        held == [rx EXCEPT !.buf = buf, !.vr = VrOf(rx, buf),
                           !.ack = @ \/ inseq,
                           !.rej = @ /\ ~inseq, !.asked = @ \ {ns},
                           !.dropped = @ \ {ns}]
        asked == Reject(AskForDropped(held), ns, inseq, High(rx))
    IN
    CASE Full(rx) -> rx
      [] ~Full(rx) /\ Outside(rx, ns) -> rx
      [] ~Full(rx) /\ ~Outside(rx, ns) /\ InBand(rx, ns) -> Drop(rx, ns)
      [] ~Full(rx) /\ ~Outside(rx, ns) /\ ~InBand(rx, ns)
                  /\ ns >= rx.read + Window ->
            Drop(rx, ns)
      [] ~Full(rx) /\ ~Outside(rx, ns) /\ ~InBand(rx, ns)
                  /\ ns \in rx.buf /\ ns > rx.vr ->
            IF Selective THEN rx ELSE OutOfSequence(rx)
      [] OTHER -> [asked EXCEPT !.busy = @ \/ Full(asked),
                                 !.ack = @ \/ Full(asked)]

\* A poll is answered at once with F set, and says all that an owed
\* acknowledgment would.  A busy receiver answers RNR at V(R).  A REJ
\* at V(R) still waiting to be sent goes as the answer.  A receiver
\* that holds a frame past V(R), with no REJ standing, asks again with
\* an SREJ at V(R), as 4.4.4 has it.  In the multi-frame form that SREJ
\* lists every other missing frame, and so takes the place of every
\* SREJ still waiting to be sent; in the plain form it takes the place
\* of one for the same frame.  Otherwise the answer is RR at V(R).
Answer(rx) ==
    LET told == [rx EXCEPT !.ack = FALSE]
        gap == Selective /\ Missing(rx) # {} /\ ~(KeepsApart /\ rx.rej)
        listed == PollAnswer = "all SREJ" \/ RejectMode = "SREJ multiframe"
        waiting(fr) == fr.k = "SREJ" /\ (listed \/ fr.n = rx.vr)
        others == [told EXCEPT !.out = SelectSeq(@, LAMBDA q : ~waiting(q))]
        unsent(q) == q.k = "REJ" /\ q.n = rx.vr
        rest == SelectSeq(rx.out, LAMBDA q : ~unsent(q))
    IN
    IF rx.busy THEN Say(told, S("RNR", rx.vr, TRUE))
    ELSE IF rest # rx.out
    THEN Say([told EXCEPT !.out = rest], S("REJ", rx.vr, TRUE))
    ELSE IF gap /\ PollAnswer # "RR"
    THEN Select(others, IF listed THEN Missing(rx) ELSE {rx.vr})
    ELSE Say(told, [S("RR", rx.vr, TRUE) EXCEPT !.gap = gap])

\* The answer to the poll of an I frame outside the window: RR or RNR at
\* V(R) with F set, whatever else is outstanding.
AnswerOutside(rx) ==
    Say([rx EXCEPT !.ack = FALSE],
        S(IF rx.busy THEN "RNR" ELSE "RR", rx.vr, TRUE))

\* The session takes the frames before `upto`.  Where that makes room
\* in a buffer that was full, RR withdraws the RNR.
Taken(rx, upto) ==
    LET room == [rx EXCEPT !.read = upto, !.buf = {n \in @ : n >= upto}]
    IN IF rx.busy /\ upto > rx.read
       THEN Say([room EXCEPT !.busy = FALSE, !.ack = FALSE],
                S("RR", rx.vr, FALSE))
       ELSE room

Take(rx, upto) ==
    /\ r' = Taken(rx, upto)
    /\ given' = given \o [i \in 1..(upto - rx.read) |-> rx.read + i - 1]

Rejs(out) == Len(SelectSeq(out, LAMBDA q : q.k = "REJ"))

ReceiverHears ==
    /\ to_r # <<>>
    /\ to_r' = Tail(to_r)
    /\ LET fr == Head(to_r)
           heard == IF fr.k = "I" THEN Hear(r, fr.n) ELSE r
           answered == IF ~fr.p THEN heard
                       ELSE IF fr.k = "I" /\ Outside(r, fr.n)
                       THEN AnswerOutside(heard)
                       ELSE Answer(heard)
       IN /\ Take(answered, IF SessionKeepsUp THEN answered.vr ELSE answered.read)
          /\ rejected' = rejected + Rejs(heard.out) - Rejs(r.out)
    /\ UNCHANGED <<s, to_s, faults, lost, again>>

\* The session takes the next frame, when it will.
SessionTakes ==
    /\ r.read < r.vr
    /\ Take(r, r.read + 1)
    /\ UNCHANGED <<s, to_r, to_s, faults, lost, again, rejected>>

\* T2 runs out with an acknowledgment owed: RR or RNR at V(R).
T2 ==
    /\ r.ack
    /\ r' = Say([r EXCEPT !.ack = FALSE],
                S(IF r.busy THEN "RNR" ELSE "RR", r.vr, FALSE))
    /\ UNCHANGED <<s, given, to_r, to_s, faults, lost, again, rejected>>

\* The link thread sends what is waiting.
Flush ==
    /\ r.out # <<>>
    /\ to_s' = to_s \o r.out
    /\ r' = [r EXCEPT !.out = <<>>]
    /\ UNCHANGED <<s, given, to_r, faults, lost, again, rejected>>

\* ================================================================
\* The channel
\* ================================================================

Without(ch, i, j) == SubSeq(ch, 1, i - 1) \o SubSeq(ch, j + 1, Len(ch))

IFrames(ch) == Len(SelectSeq(ch, LAMBDA fr : fr.k = "I"))

\* A fade: a run of frames in flight one way is lost.
Fade ==
    /\ faults < MaxFaults
    /\ \/ \E i \in 1..Len(to_r) : \E j \in i..Len(to_r) :
            LET run == SubSeq(to_r, i, j)
            IN /\ OnlyLosesI => IFrames(run) = Len(run)
               /\ to_r' = Without(to_r, i, j)
               /\ lost' = lost + IFrames(run)
               /\ UNCHANGED to_s
       \/ /\ ~OnlyLosesI
          /\ \E i \in 1..Len(to_s) : \E j \in i..Len(to_s) :
                to_s' = Without(to_s, i, j)
          /\ UNCHANGED <<to_r, lost>>
    /\ faults' = faults + 1
    /\ UNCHANGED <<s, r, given, again, rejected>>

\* A copy: the frame next to arrive one way arrives twice.
Copy ==
    /\ faults < MaxFaults /\ ~OnlyLosesI
    /\ \/ to_r # <<>> /\ to_r' = <<Head(to_r)>> \o to_r /\ UNCHANGED to_s
       \/ to_s # <<>> /\ to_s' = <<Head(to_s)>> \o to_s /\ UNCHANGED to_r
    /\ faults' = faults + 1
    /\ UNCHANGED <<s, r, given, lost, again, rejected>>

Next ==
    \/ Send \/ SenderHears \/ T1
    \/ ReceiverHears \/ SessionTakes \/ T2 \/ Flush
    \/ Fade \/ Copy

\* Every station does what it can; the channel need not fault.
Fairness ==
    /\ WF_vars(Send) /\ WF_vars(SenderHears) /\ WF_vars(T1)
    /\ WF_vars(ReceiverHears) /\ WF_vars(SessionTakes)
    /\ WF_vars(T2) /\ WF_vars(Flush)

Spec == Init /\ [][Next]_vars /\ Fairness

\* ================================================================
\* Properties
\* ================================================================

TypeOK ==
    /\ s.va \in 0..Total /\ s.vs \in 0..Total
    /\ s.rejects \in 0..N2 /\ s.rc \in 0..N2
    /\ s.resend \in {"on answer", "when not busy", "done"}
    /\ s.selected \subseteq s.va..(s.vs - 1)
    /\ r.read \in 0..r.vr /\ r.vr \in 0..s.vs
    /\ r.buf \subseteq r.read..(r.read + Window - 1)
    /\ r.asked \subseteq Missing(r)
    /\ r.read = Len(given)
    /\ s.vs - s.va <= Window
    /\ faults \in 0..MaxFaults

\* A frame leaves the sender's window only when the receiver holds it
\* or has handed it up.  Were this to fail, the sender would have
\* dropped a frame the receiver is still waiting for: nothing could
\* send it again, and the link would stop there until it was reset.
NothingLost == \A n \in 0..(s.va - 1) : n < r.read \/ n \in r.buf

\* The session has had the first frames written, in order and each
\* once.  Were this to fail, a file sent over the link would arrive
\* with a line twice, missing or out of place, and no error.
ReadInOrder == \A i \in 1..Len(given) : given[i] = i - 1

\* An SREJ with F set says that every frame before its N(R) has been
\* received.  Were this to fail, a peer that reads the bit as 4.3.2.4
\* has it would drop a frame that never arrived.
FinalSrejIsTrue ==
    \A ch \in {r.out, to_s} : \A i \in 1..Len(ch) :
        ch[i].k = "SREJ" /\ ch[i].f =>
            \A n \in 0..(ch[i].n - 1) : n < r.read \/ n \in r.buf

\* A REJ and an SREJ never stand together (4.3.2.4): no SREJ is made
\* while a REJ stands, and no REJ while a frame asked for by SREJ is
\* missing.  Were this to fail, the sender would go back for a frame
\* and everything after it, and send the same frame for the SREJ too.
RejectsApart == ~(r.rej /\ r.asked # {})

\* A frame is remembered as dropped only while a frame asked for by SREJ
\* is missing: after that the REJ has asked for it.  Were this to fail, a
\* dropped frame that was the last sent would wait for the sender's T1.
DroppedAskedFor == r.dropped # {} => r.asked # {}

\* Selective reject sends again no more I frames than the channel lost,
\* where I frames are all it loses.  What counts is each frame an SREJ
\* has sent again and each frame sent again on the answer to a poll
\* that was heard while a frame was missing.  Were this to fail, one
\* lost frame would cost the channel two or more, which is what
\* selective reject is there to avoid.  Frames that go again for a
\* REJ, or because the last of a window was lost and nothing arrived
\* past it, are go-back-N's and are not counted.
AgainPerLoss == Selective => again <= lost

\* ax25_rej_recovery.tla's bound: one REJ for each fault.  It holds
\* under selective reject too, where only a wide gap draws REJ, and in
\* REJ mode while k is at most half the modulus.  Were this to fail, one
\* fade would have the sender go back again and again, each time with up
\* to a window of frames.
RejectsPerFault == rejected <= faults

\* With the channel's faults bounded, recovery ends: every frame
\* written is acknowledged and read, and nothing is in flight.  Were
\* this to fail, a link would stall, or give up on a peer that can
\* hear it, after a fade that had passed.
Done ==
    /\ s.va = Total /\ r.read = Total
    /\ to_r = <<>> /\ to_s = <<>> /\ r.out = <<>>

Recovers == <>[]Done

====
