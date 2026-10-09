---- MODULE ax25_outbox ----
\* TX outbox model for AX.25 connected-mode state machine.
\*
\* Models the outbox as the transmit-side analogue of recv_window.
\* Frames produced by state machine transitions are pushed into the
\* outbox instead of being transmitted immediately.  The link thread
\* drains the outbox after processing a batch of events, except under
\* a DAMA master, where only the turn the master's poll grants sends.
\*
\* Suppression rules (applied at push time):
\*   - I-frame with N(R) supersedes any queued RR with N(R) ≤ that value
\*   - REJ supersedes any queued RR
\*   - Later RR supersedes earlier RR (higher N(R))
\*   - RNR is never suppressed (flow control semantics)
\*   - An RR with F set answers a poll and is never suppressed
\*
\* This is a focused model for the outbox optimization.  It composes
\* with the connected-mode state but models only the frame output path,
\* not the full link state machine.
\*
\* What is modeled here rather than in ax25_tx_window (ukza-48x):
\* anything that needs the outbox to be a sequence -- the order of
\* what is in it, and which frames are already queued.  That is a
\* DAMA master's turn, which answers first and then sends every
\* unacknowledged frame in N(S) order in place of any copy queued,
\* and the F bit that exempts a poll answer from suppression.
\* ax25_tx_window abstracts the outbox to counts and cannot state
\* any of them.
\*
\* To check: tlc -deadlock -config ax25_outbox.cfg ax25_outbox

EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Modulus,        \* 8 or 128
    MaxWindowSize,  \* Upper bound for window size
    MaxOutbox,      \* Bound on outbox length (for finite model)
    MaxFrames       \* Bound on total events

ASSUME Modulus \in {4, 8, 128}
ASSUME MaxWindowSize \in 1..(Modulus - 1)
ASSUME MaxOutbox >= 1

\* Frame types in the outbox.
FrameTypes == {"I", "RR", "REJ", "RNR"}

\* ================================================================
\* Modular arithmetic
\* ================================================================

ModAdd(a, b) == (a + b) % Modulus
ModNext(a) == ModAdd(a, 1)
ModSub(a, b) == (a - b + Modulus) % Modulus

NrInWindow(nr, va_val, vs_val) ==
    LET d_nr == ModSub(nr, va_val)
        d_vs == ModSub(vs_val, va_val)
    IN  d_nr <= d_vs

\* ================================================================
\* Variables
\* ================================================================

VARIABLES
    vs, va,                 \* Send state: V(S) and V(A)
    vr,                     \* Receive state: V(R)
    pending_count,          \* Outstanding I-frames
    window_size,            \* Negotiated window
    outbox,                 \* Sequence of [type, nr] records
    transmitted,            \* Count of frames drained to wire
    mastered,               \* A DAMA master has spoken on the link
    peer_busy,              \* The peer said RNR and has not withdrawn it
    answer_owed,            \* An F-set RR is queued and not yet sent
    turn,                   \* What the step just taken sent as a DAMA turn
    drained,                \* The step just taken drained outside a turn
    told,                   \* The newest N(R) the peer has been sent
    total_events

vars == <<vs, va, vr, pending_count, window_size,
          outbox, transmitted, mastered, peer_busy, answer_owed,
          turn, drained, told,
          total_events>>

\* ================================================================
\* Outbox helpers
\* ================================================================

\* An outbox entry.  Only an I-frame has an N(S); the others carry
\* NoNs so that the record shape is uniform without adding states.
NoNs == -1
Entry(t, nr) == [type |-> t, nr |-> nr, ns |-> NoNs, fin |-> FALSE, poll |-> FALSE]
IEntry(ns_val, nr) == [type |-> "I", nr |-> nr, ns |-> ns_val, fin |-> FALSE, poll |-> FALSE]
\* An RR response with F set answers a poll.
FinalRR(nr) == [type |-> "RR", nr |-> nr, ns |-> NoNs, fin |-> TRUE, poll |-> FALSE]
Enquiry(nr) == [type |-> "RR", nr |-> nr, ns |-> NoNs, fin |-> FALSE, poll |-> TRUE]

\* Filter: keep entries NOT matching a predicate.
FilterOut(seq, pred(_)) == SelectSeq(seq, LAMBDA e : ~pred(e))

\* Predicate: entry is an RR that answers no poll.  An RR with F set
\* answers one, and no later RR, REJ or I-frame supersedes it
\* (is_plain_rr, tx_window.rs; ukza-831.96.40).
IsPlainRR(e) == e.type = "RR" /\ ~e.fin /\ ~e.poll

\* How far an N(R) lags the receive state.  Every N(R) in the outbox
\* was V(R) when it was pushed, so this orders them without the
\* half-modulus rule's ambiguity at exactly half a modulus.
LagsVr(x) == ModSub(vr, x)

\* The newest N(R) a sequence of frames tells the peer, or what it
\* knew if they are none.
Newest(ob) ==
    IF ob = <<>> THEN told
    ELSE CHOOSE x \in {ob[i].nr : i \in 1..Len(ob)} :
             \A i \in 1..Len(ob) : LagsVr(x) <= LagsVr(ob[i].nr)

\* Push a frame, applying suppression rules.
\* Returns the new outbox.
\*
\* An I-frame supersedes every plain RR queued: each was V(R) when it
\* was pushed, the I-frame's N(R) is V(R) now, and V(R) only advances
\* while anything is queued.  An RR with F set answers a poll, which an
\* I-frame does not, so it stays (push_iframe, tx_window.rs).  The
\* half-modulus test that stood here kept a plain RR lagging by more
\* than half the modulus, as under a DAMA hold (ukza-831.96).
PushI(ob, ns_val, nr) ==
    LET filtered == FilterOut(ob, LAMBDA e : IsPlainRR(e))
    IN Append(filtered, IEntry(ns_val, nr))

\* Later RR supersedes any earlier RR but a poll answer.
PushRR(ob, nr) ==
    LET filtered == FilterOut(ob, LAMBDA e : IsPlainRR(e))
    IN Append(filtered, Entry("RR", nr))

PushFinalRR(ob, nr) ==
    LET filtered == FilterOut(ob, LAMBDA e : IsPlainRR(e))
    IN Append(filtered, FinalRR(nr))

PushEnquiry(ob, nr) ==
    LET filtered == FilterOut(ob, LAMBDA e : IsPlainRR(e))
    IN Append(filtered, Enquiry(nr))

PushREJ(ob, nr) ==
    \* REJ supersedes any queued RR but a poll answer.
    LET filtered == FilterOut(ob, LAMBDA e : IsPlainRR(e))
    IN Append(filtered, Entry("REJ", nr))

PushRNR(ob, nr) ==
    \* RNR is never suppressed and doesn't suppress others.
    Append(ob, Entry("RNR", nr))

\* ================================================================
\* Init
\* ================================================================

Init ==
    /\ vs = 0  /\ va = 0  /\ vr = 0
    /\ pending_count = 0
    /\ window_size \in 1..MaxWindowSize
    /\ outbox = <<>>
    /\ transmitted = 0
    /\ turn = <<>>
    /\ peer_busy = FALSE
    /\ answer_owed = FALSE
    /\ mastered = FALSE
    /\ drained = FALSE
    /\ told = 0
    /\ total_events = 0

\* ================================================================
\* Actions
\* ================================================================

\* A step that sends nothing.  `turn` and `drained` say what the step
\* just taken sent, so that no state remembers an earlier sending.
Quiet == turn' = <<>> /\ drained' = FALSE

\* Send data: produce an I-frame with piggybacked N(R) = V(R).  None
\* goes to a busy peer (on_data_request, state.rs).
SendData ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ ~peer_busy
    /\ ModSub(vs, va) < window_size
    /\ pending_count' = pending_count + 1
    /\ vs' = ModNext(vs)
    /\ outbox' = PushI(outbox, vs, vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<va, vr, window_size, told, mastered, transmitted, peer_busy, answer_owed>>
    /\ Quiet

\* Receive I-frame from peer: advance V(R).  The acknowledgment is
\* owed, and T2 sends it (ProduceRR) unless a frame with N(R) goes
\* first: file() sets ack_pending and starts T2, and on_t2_expired
\* queues the RR, which a DAMA hold may keep past later arrivals.
\* (Simplified: no recv_window, just V(R) advance.)
PeerSendsFrame ==
    /\ total_events < MaxFrames
    \* The peer sends no more than its window past what it has heard
    \* acknowledged.
    /\ ModSub(ModNext(vr), told) <= window_size
    /\ vr' = ModNext(vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, pending_count, window_size, told, mastered, outbox, transmitted, peer_busy, answer_owed>>
    /\ Quiet

\* Peer acks our frames: advance V(A).
PeerAcks ==
    /\ total_events < MaxFrames
    /\ pending_count > 0
    /\ \E nr \in 0..(Modulus - 1) :
        /\ NrInWindow(nr, va, vs)
        /\ nr # va
        /\ LET count == ModSub(nr, va)
               drain == IF count < pending_count THEN count
                        ELSE pending_count
           IN
           /\ pending_count' = pending_count - drain
           /\ va' = nr
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, vr, window_size, told, mastered, outbox, transmitted, peer_busy, answer_owed>>
    /\ Quiet

\* The peer says its receiver is busy (RNR), or that it is not (RR or
\* REJ).
PeerFlow ==
    /\ total_events < MaxFrames
    /\ peer_busy' = ~peer_busy
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, told, mastered, outbox, transmitted,
                   answer_owed>>
    /\ Quiet

\* Out-of-order frame: produce REJ instead of RR.
ProduceREJ ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ outbox' = PushREJ(outbox, vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, told, mastered, transmitted, peer_busy, answer_owed>>
    /\ Quiet

\* Our receiver is busy: produce RNR.
ProduceRNR ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ outbox' = PushRNR(outbox, vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, told, mastered, transmitted, peer_busy, answer_owed>>
    /\ Quiet

\* T2 runs out with an acknowledgment owed: a standalone RR at V(R).
ProduceRR ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ outbox' = PushRR(outbox, vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, told, mastered, transmitted, peer_busy, answer_owed>>
    /\ Quiet

\* A poll whose answer waits in the outbox: an RR with F set.  Off
\* DAMA the next drain sends it; under a master it waits for the turn
\* when the poll is not the master's, a P-command with the master bit
\* set (ukza-831.96.40).
AnswerPoll ==
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ outbox' = PushFinalRR(outbox, vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, told, mastered, transmitted, peer_busy>>
    /\ answer_owed' = TRUE
    /\ Quiet

Enquire ==
    /\ ~mastered
    /\ total_events < MaxFrames
    /\ Len(outbox) < MaxOutbox
    /\ \A i \in 1..Len(outbox) : ~outbox[i].poll
    /\ outbox' = PushEnquiry(outbox, vr)
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, told, mastered, transmitted, peer_busy,
                   answer_owed>>
    /\ Quiet

\* A DAMA master's first frame on the link: from then on it holds what
\* it would send until a turn (mastered, link.rs).
MasterSpeaks ==
    /\ ~mastered
    /\ total_events < MaxFrames
    /\ mastered' = TRUE
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, told, outbox,
                   transmitted, peer_busy, answer_owed>>
    /\ Quiet

\* The unacknowledged frames from V(A), the first k of n, pushed in
\* N(S) order, each applying the suppression a first send would.
RECURSIVE PushPieces(_, _, _)
PushPieces(ob, k, n) ==
    IF k >= n
    THEN ob
    ELSE PushPieces(PushI(ob, ModAdd(va, k), vr), k + 1, n)

\* A DAMA master's poll, on this link or on another of the port's,
\* is the turn (turn, tx_window.rs): the answer to a poll on this
\* link, then every unacknowledged frame from V(A) in N(S) order in
\* place of any copy already queued, all transmitted together.  To a
\* busy peer the answers go alone (answers, tx_window.rs), as Linux's
\* ax25_ds_enquiry_response requeues nothing while it is busy
\* (ukza-831.96.46).
Turn ==
    /\ mastered
    /\ total_events < MaxFrames
    /\ \E own \in BOOLEAN :
        LET polled == IF own THEN PushFinalRR(outbox, vr) ELSE outbox
            answers == SelectSeq(polled, LAMBDA e : e.type # "I")
            sent == IF peer_busy THEN answers
                    ELSE PushPieces(answers, 0, pending_count)
        IN /\ turn' = sent
           /\ transmitted' = transmitted + Len(sent)
           /\ told' = Newest(sent)
    /\ outbox' = <<>>
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, mastered, peer_busy>>
    /\ answer_owed' = FALSE
    /\ drained' = FALSE

\* Link thread drains the outbox: all queued frames transmitted.  A
\* link under a DAMA master drains only in a turn (unheld_frames and
\* under_dama, link.rs).
DrainOutbox ==
    /\ ~mastered
    /\ outbox # <<>>
    /\ transmitted' = transmitted + Len(outbox)
    /\ told' = Newest(outbox)
    /\ outbox' = <<>>
    /\ total_events' = total_events + 1
    /\ UNCHANGED <<vs, va, vr, pending_count, window_size, mastered, peer_busy>>
    /\ answer_owed' = FALSE
    /\ turn' = <<>>
    /\ drained' = TRUE

\* ================================================================
\* Next
\* ================================================================

Next ==
    \/ SendData
    \/ PeerSendsFrame
    \/ PeerAcks
    \/ PeerFlow
    \/ ProduceREJ
    \/ ProduceRNR
    \/ ProduceRR
    \/ AnswerPoll
    \/ Enquire
    \/ MasterSpeaks
    \/ Turn
    \/ DrainOutbox

\* ================================================================
\* Safety invariants
\* ================================================================

TypeOK ==
    /\ vs \in 0..(Modulus - 1)
    /\ va \in 0..(Modulus - 1)
    /\ vr \in 0..(Modulus - 1)
    /\ pending_count \in 0..MaxWindowSize
    /\ window_size \in 1..MaxWindowSize
    /\ peer_busy \in BOOLEAN
    /\ answer_owed \in BOOLEAN
    /\ mastered \in BOOLEAN
    /\ drained \in BOOLEAN
    /\ told \in 0..(Modulus - 1)
    /\ Len(outbox) <= MaxOutbox
    /\ \A i \in 1..Len(outbox) :
        /\ outbox[i].type \in FrameTypes
        /\ outbox[i].nr \in 0..(Modulus - 1)
        /\ outbox[i].ns \in {NoNs} \cup 0..(Modulus - 1)
        /\ (outbox[i].type = "I") <=> (outbox[i].ns # NoNs)
        /\ outbox[i].fin => outbox[i].type = "RR"
        /\ outbox[i].poll => outbox[i].type = "RR" /\ ~outbox[i].fin

\* Send window bounded.
SendWindowBounded ==
    ModSub(vs, va) <= window_size

\* Pending count matches window.
PendingCountMatchesWindow ==
    ModSub(vs, va) = pending_count

\* No redundant RR: at most one RR that answers no poll in the outbox
\* at any time.  (Every push of an RR removes those before it.)
AtMostOneRR ==
    LET rr_count == Cardinality({i \in 1..Len(outbox) : IsPlainRR(outbox[i])})
    IN rr_count <= 1

\* No stale RR: an RR in the outbox never acknowledges less than a
\* queued I-frame does.  PushI removes every plain RR queued, and
\* V(R) only advances, so an RR that outlives an I-frame was
\* pushed after it and acknowledges at least as much.
\*
\* Stated over the whole outbox rather than over position.  The
\* positional form broke when a DAMA turn reordered the outbox in
\* place: an I-frame and a later RR with the same N(R) were
\* reordered to put the RR first, which that form read as a
\* superseded RR (ukza-48x).  An F-set RR is exempt here as it is in
\* the suppression: it answers a poll, which no I-frame does.
NoStaleRR ==
    \A i, j \in 1..Len(outbox) :
        /\ IsPlainRR(outbox[i])
        /\ outbox[j].type = "I"
        => LagsVr(outbox[i].nr) <= LagsVr(outbox[j].nr)

\* A turn answers before it sends data: nothing follows an I-frame
\* but I-frames.
TurnAnswersFirst ==
    \A i, j \in 1..Len(turn) :
        i < j /\ turn[i].type = "I" => turn[j].type = "I"

\* A turn's I-frames go in N(S) order from V(A), which a turn leaves
\* as it was (ukza-831.96.45), as Linux's ax25_ds_enquiry_response
\* requeues the unacknowledged frames ahead of the new ones.
TurnInOrder ==
    LET is == SelectSeq(turn, LAMBDA e : e.type = "I")
    IN  \A k \in 1..Len(is) : is[k].ns = ModAdd(va, k - 1)

\* A turn sends no I-frame to a busy peer (ukza-831.96.46).  A turn
\* leaves the flow state as it was.
NothingToBusyPeer ==
    peer_busy => \A i \in 1..Len(turn) : turn[i].type # "I"

\* Under a DAMA master nothing is sent outside a turn: the link holds
\* what it would send until the master polls (ukza-831.96.47).
HeldUntilPolled ==
    mastered => ~drained

\* A queued poll answer is sent, not suppressed (ukza-831.96.40).
AnswerSurvives ==
    answer_owed => \E i \in 1..Len(outbox) : outbox[i].fin

\* The RNRs queued.
RnrCount(ob) == Cardinality({i \in 1..Len(ob) : ob[i].type = "RNR"})

\* RNR is never removed by suppression: only a step that sends takes
\* one out of the outbox (ukza-831.96).
RnrSurvives ==
    [][RnrCount(outbox') < RnrCount(outbox) => transmitted' > transmitted]_vars

PollCount(ob) == Cardinality({i \in 1..Len(ob) : ob[i].poll})

EnquirySurvives ==
    [][PollCount(outbox') < PollCount(outbox) => transmitted' > transmitted]_vars

SafetyInvariant ==
    /\ TypeOK
    /\ SendWindowBounded
    /\ PendingCountMatchesWindow
    /\ AtMostOneRR
    /\ NoStaleRR
    /\ TurnAnswersFirst
    /\ TurnInOrder
    /\ NothingToBusyPeer
    /\ AnswerSurvives
    /\ HeldUntilPolled

\* ================================================================
\* Spec
\* ================================================================

Spec == Init /\ [][Next]_vars

====
