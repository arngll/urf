---- MODULE ax25_tx_window ----
\* The transmit window: what is sent and not yet acknowledged, and the
\* output queue with its supervisory-frame suppression.
\*
\* Matches protocol/src/ax25/tx_window.rs: send, acknowledge_up_to,
\* retransmit_from, retransmit_one, hold_at_most, push and its
\* push_iframe, push_rr, push_rej, push_srej and push_rnr, withdraw_rej,
\* and take_frames.  The pieces
\* outstanding are seq::Unacknowledged in the code, a deque from V(A)
\* with V(S) beside it, which numbers what it holds from V(A) and so
\* cannot alias; here they are V(A) and V(S) alone.
\*
\* The output queue is counts: I frames, plain RRs, answers to a poll,
\* REJs, and every other frame.  6.2: "The next response frame returned
\* to an I frame with the P bit set to 1 ... is an RR, RNR or REJ
\* response with the F bit set to 1", and likewise to a supervisory
\* command.  So an RR with F set is never suppressed: a later RR, a REJ
\* or an I frame acknowledges as much but answers nothing
\* (is_plain_rr, push_iframe, ukza-831.96.40).  A plain RR is removed
\* by any of the three.
\*
\* What the queue must do:
\*   AcknowledgmentQueued: an acknowledgment owed stays in the queue,
\*     as an RR, an I frame or a REJ, until the queue is sent.  An SREJ
\*     with the F bit clear is not one: its N(R) "does not indicate
\*     acknowledgement of I frames" (4.3.2.4), which is why it
\*     suppresses no RR.  SrejSuppresses is that rule broken, and
\*     ax25_tx_window_srej.cfg violates this.
\*   PollAnswered: an answer to a poll, once queued, goes out.
\*     AnswerSuppressed is the rule before ukza-831.96.40, a later RR or
\*     REJ removing any RR, and ax25_tx_window_answer_suppressed.cfg
\*     violates this.
\*   SendsWithinWindow: a new piece goes only while fewer than k are
\*     outstanding.  An XID on a link that is up may make k smaller than
\*     what is outstanding, which stays outstanding, so what bounds
\*     every state is the largest k (SendWindowBounded).
\*
\* Not modeled here, and why (ukza-48x):
\*   the N(R) each frame carries -- whether an I frame's N(R) is at
\*     least a queued RR's.  That needs the queue as a sequence, which
\*     is ax25_outbox, and so does AtMostOneRR, which counts cannot
\*     break.
\*   a DAMA turn -- it sends every unacknowledged frame in N(S)
\*     order in place of any copy already in the outbox, after the
\*     outbox's answers: an order, and which frames are queued, which
\*     counts cannot express.  Modeled in ax25_outbox.
\*   the frame lifetime guard -- is_full has a second bound under it
\*     (guard_lifetime).  It only ever makes the window smaller, so
\*     SendWindowBounded holds either way; the guard is modeled on its
\*     own in ax25_frame_lifetime.
\*
\* To check: tlc -deadlock -config ax25_tx_window.cfg ax25_tx_window

EXTENDS Integers

CONSTANTS
    Modulus,            \* 8 or 128
    WindowSize,         \* the largest k an XID may settle
    MaxFrames,          \* Bound on total events
    SrejSuppresses,     \* whether an SREJ removes a queued RR, which it must not
    AnswerSuppressed    \* whether a later RR or REJ removes an answer to a poll

ASSUME Modulus \in {4, 8, 128}
ASSUME WindowSize \in 1..(Modulus - 1)
ASSUME SrejSuppresses \in BOOLEAN
ASSUME AnswerSuppressed \in BOOLEAN

\* ================================================================
\* Modular arithmetic
\* ================================================================

ModAdd(a, b) == (a + b) % Modulus
ModNext(a) == ModAdd(a, 1)
ModSub(a, b) == (a - b + Modulus) % Modulus

NrInWindow(nr, lo, hi) ==
    LET d_nr == ModSub(nr, lo)
        d_hi == ModSub(hi, lo)
    IN  d_nr <= d_hi

\* ================================================================
\* Variables
\* ================================================================

VARIABLES
    low,            \* V(A): oldest unacknowledged
    high,           \* V(S): next to assign
    k,              \* the send window: how many may be outstanding
    outbox_i,       \* I frames queued
    outbox_rr,      \* plain RRs queued, F clear: 0 or 1
    outbox_answers, \* RRs queued with F set, answering a poll
    outbox_rej,     \* REJs queued
    outbox_other,   \* SREJs, RNRs and U frames queued
    owed,           \* an acknowledgment was queued and has not gone out
    answers_lost,   \* answers to a poll taken from the queue unsent
    total_events

vars == <<low, high, k, outbox_i, outbox_rr, outbox_answers, outbox_rej,
          outbox_other, owed, answers_lost, total_events>>

Outstanding == ModSub(high, low)
WindowFull == Outstanding >= k
OutboxLen == outbox_i + outbox_rr + outbox_answers + outbox_rej + outbox_other

\* A later RR or a REJ: the plain RR goes, and under AnswerSuppressed
\* the answers to a poll with it.
RRsRemoved ==
    /\ outbox_rr' = 0
    /\ IF AnswerSuppressed
       THEN /\ outbox_answers' = 0
            /\ answers_lost' = answers_lost + outbox_answers
       ELSE UNCHANGED <<outbox_answers, answers_lost>>

Tick == total_events < MaxFrames /\ total_events' = total_events + 1

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ low = 0
    /\ high = 0
    /\ k \in 1..WindowSize
    /\ outbox_i = 0
    /\ outbox_rr = 0
    /\ outbox_answers = 0
    /\ outbox_rej = 0
    /\ outbox_other = 0
    /\ owed = FALSE
    /\ answers_lost = 0
    /\ total_events = 0

\* ================================================================
\* Actions
\* ================================================================

\* push_iframe: I frames queued; each acknowledges what a plain RR does
\* and more, and answers no poll.
IFramesQueued(n) ==
    /\ outbox_i' = outbox_i + n
    /\ outbox_rr' = 0

\* send: a new piece at V(S), and its I frame queued.
Send ==
    /\ Tick
    /\ ~WindowFull
    /\ high' = ModNext(high)
    /\ IFramesQueued(1)
    /\ UNCHANGED <<low, k, outbox_answers, outbox_rej, outbox_other, owed, answers_lost>>

\* hold_at_most: an XID settles k again, whatever is outstanding.
Resize ==
    /\ Tick
    /\ k' \in 1..WindowSize
    /\ UNCHANGED <<low, high, outbox_i, outbox_rr, outbox_answers, outbox_rej,
                   outbox_other, owed, answers_lost>>

\* acknowledge_up_to: V(A) moves to an N(R) in (V(A), V(S)].
PeerAcks ==
    /\ Tick
    /\ Outstanding > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, low, high)
        /\ nr # low
        /\ low' = nr
    /\ UNCHANGED <<high, k, outbox_i, outbox_rr, outbox_answers, outbox_rej,
                   outbox_other, owed, answers_lost>>

\* retransmit_from: REJ recovery, every piece from N(R) queued again.
Retransmit ==
    /\ Tick
    /\ Outstanding > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, low, high)
        /\ nr # high
        /\ IFramesQueued(ModSub(high, nr))
    /\ UNCHANGED <<low, high, k, outbox_answers, outbox_rej, outbox_other, owed,
                   answers_lost>>

\* retransmit_one: SREJ recovery, one piece queued again.
RetransmitOne ==
    /\ Tick
    /\ Outstanding > 0
    /\ IFramesQueued(1)
    /\ UNCHANGED <<low, high, k, outbox_answers, outbox_rej, outbox_other, owed,
                   answers_lost>>

\* push_rr: an RR, F clear or, answering a poll, set, replaces the
\* plain RR; an answer to a poll already queued stays.
PushRR ==
    /\ Tick
    /\ \E answer \in BOOLEAN :
        /\ outbox_rr' = IF answer THEN 0 ELSE 1
        /\ LET kept == IF AnswerSuppressed THEN 0 ELSE outbox_answers
           IN /\ outbox_answers' = kept + (IF answer THEN 1 ELSE 0)
              /\ answers_lost' = answers_lost + (outbox_answers - kept)
    /\ owed' = TRUE
    /\ UNCHANGED <<low, high, k, outbox_i, outbox_rej, outbox_other>>

\* push_rej: a REJ, which acknowledges up to its N(R), removes the
\* plain RR.
PushREJ ==
    /\ Tick
    /\ RRsRemoved
    /\ outbox_rej' = outbox_rej + 1
    /\ UNCHANGED <<low, high, k, outbox_i, outbox_other, owed>>

\* withdraw_rej, then push_rej: a poll that finds a REJ waiting takes it
\* from the queue and queues it again as the answer, F set.
AnswerWithREJ ==
    /\ Tick
    /\ outbox_rej > 0
    /\ RRsRemoved
    /\ owed' = TRUE
    /\ UNCHANGED <<low, high, k, outbox_i, outbox_rej, outbox_other>>

\* push_srej: an SREJ, which removes no RR.
PushSREJ ==
    /\ Tick
    /\ outbox_other' = outbox_other + 1
    /\ IF SrejSuppresses
       THEN outbox_rr' = 0
       ELSE UNCHANGED outbox_rr
    /\ UNCHANGED <<low, high, k, outbox_i, outbox_answers, outbox_rej, owed,
                   answers_lost>>

\* push_rnr: an RNR, never suppressed and suppressing nothing.
PushRNR ==
    /\ Tick
    /\ outbox_other' = outbox_other + 1
    /\ UNCHANGED <<low, high, k, outbox_i, outbox_rr, outbox_answers, outbox_rej,
                   owed, answers_lost>>

\* take_frames: the link thread sends the queue.
DrainOutbox ==
    /\ Tick
    /\ OutboxLen > 0
    /\ outbox_i' = 0
    /\ outbox_rr' = 0
    /\ outbox_answers' = 0
    /\ outbox_rej' = 0
    /\ outbox_other' = 0
    /\ owed' = FALSE
    /\ UNCHANGED <<low, high, k, answers_lost>>

\* ================================================================
\* Next
\* ================================================================

Next ==
    \/ Send
    \/ Resize
    \/ PeerAcks
    \/ Retransmit
    \/ RetransmitOne
    \/ PushRR
    \/ PushREJ
    \/ AnswerWithREJ
    \/ PushSREJ
    \/ PushRNR
    \/ DrainOutbox

\* ================================================================
\* Safety invariants
\* ================================================================

TypeOK ==
    /\ low \in 0..(Modulus - 1)
    /\ high \in 0..(Modulus - 1)
    /\ k \in 1..WindowSize
    /\ outbox_i \in Nat
    /\ outbox_rr \in {0, 1}
    /\ outbox_answers \in Nat
    /\ outbox_rej \in Nat
    /\ outbox_other \in Nat
    /\ owed \in BOOLEAN
    /\ answers_lost \in Nat

\* No more pieces are ever outstanding than the largest k.
SendWindowBounded == Outstanding <= WindowSize

\* No new piece makes more than k outstanding (6.7.2.3, k).
SendsWithinWindow == [][high' # high => Outstanding' <= k']_vars

\* An acknowledgment owed is in the queue until the queue is sent.
AcknowledgmentQueued ==
    owed => (outbox_rr + outbox_answers + outbox_i + outbox_rej > 0)

\* An answer to a poll is sent, not suppressed.
PollAnswered == answers_lost = 0

SafetyInvariant ==
    /\ TypeOK
    /\ SendWindowBounded
    /\ AcknowledgmentQueued
    /\ PollAnswered

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
