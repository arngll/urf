# Decisions left open by the TLA+ audit (ukza-831.96)

Dated 2026-10-07. The audit pass for ukza-831.96 landed on 2026-10-07.
Its last comment (2026-10-07 12:02) lists seventeen questions that it
left for the owner. This document takes each question in turn. For
each one it sets out:

- what the code does today;
- what the TLA+ models, the design doc and the protocol texts say;
- what LinBPQ and Linux do;
- the options, and one recommendation with the work it implies.

Research only went into this document. Nothing was built, tested or
model-checked to write it, and no other file was changed. Where a
claim rests on reasoning that TLC has not checked, the text says so.

**Paths used below.**

| Short form | Path |
|---|---|
| `state.rs` | `packetd/protocol/src/ax25/state.rs` |
| `tx_window.rs` | `packetd/protocol/src/ax25/tx_window.rs` |
| `link.rs` | `packetd/protocol/src/ax25/link.rs` |
| `seq.rs` | `packetd/protocol/src/seq.rs` |
| `link_thread.rs` | `packetd/src/link_thread.rs` |
| `rose.rs` | `packetd/src/rose.rs` |
| `served.rs` | `packetd/src/served.rs` |
| `transport.rs` | `packetd/protocol/src/netrom/transport.rs` |
| `formal/` | `docs/packetd/formal/` |
| `arch` | `docs/packetd/design/ax25-netrom-architecture.md` |
| `L/` | `/home/cross/reference/mod-orphan/net/ax25/` (Linux AX.25) |
| `B` | `/home/cross/reference/linbpq/L2Code.c` |
| `nr/` | `/home/cross/reference/mod-orphan/net/netrom/` |
| `rose/` | `/home/cross/reference/mod-orphan/net/rose/` |

"2.2" means `docs/packetd/AX.25.2.2-Sep_2017-1-10Sep2017.pdf`, cited
by its printed page numbers, which match the PDF page numbers. "2.0"
means `docs/packetd/AX25V20.pdf`. That file is a scan with no text
layer, so its pages were read as images. The 2.2 SDL figures were
also read as images.

Line numbers are those at commit 71daafd6.

**Runs the comment listed as not yet done.**

- `ax25_connected.cfg`, `ax25_outbox.cfg` and `rose_transit.cfg` have
  since been run, and all three hold (`formal/results.json`, lines 23,
  34 and 63).
- `ax25_connected.cfg` took 4,884 s for 304M distinct states.
- `tools/tla.sh --traces` has still never been run. `results.json` has
  no trace entry, and `target/tla-traces/` does not exist.

## Summary

| # | Question | Recommendation |
|---|---|---|
| 1 | REJ on duplicates of held frames | Answer any copy below V(R) with RR, whether or not the session has taken it |
| 2 | `is_plain_rr` counts RR P=1 | Narrow the predicate to RR responses with neither P nor F set |
| 3 | Frames held after a final RNR are resent only via T1 | Resend from V(A) as soon as an RR clears the peer's busy condition |
| 4 | An RNR for every I frame while busy | Send one RNR on entering busy, repeat it on T2, and answer each P=1 with RNR F=1 |
| 5 | Compression state not cleared at teardown | Reset it at teardown, and start the parameters over on a bare SABM(E) |
| 6 | Data refused in TimerRecovery | Keep the behaviour and document it as a departure from SDL C4.5a |
| 7 | A final RNR acknowledging all stops T1 | Keep T1 running on a busy peer, as LinBPQ does |
| 8 | No config wraps the sequence space | Add modulus-4 configs |
| 9 | `ax25_combined`'s `reject_exception` and outbox variables | Remove them from the model |
| 10 | Settle waits for empty air, the code waits one L | Bound Settle by time in the model first; move the code to 2L only if TLC finds a trace |
| 11 | Adopt versus 2.2 §6.3.6.2 | Keep Adopt and correct the design doc and the model header |
| 12 | No V22 or V20Plus configs | Add four or five collision configs and one negotiation invariant |
| 13 | A NET/ROM NAK for every out-of-sequence arrival | Send one NAK per gap, as JNOS2 does |
| 14 | ROSE `send_closed` drops acknowledged data | Hand out what was kept, then close (fix it in `served.rs`) |
| 15 | A loop-refusal's confirmation is forwarded | Do not forward it; treat the partner as a dead leg |
| 16 | `CallOnPaired` orphans the partner | Treat the reused channel as a lost leg |
| 17 | Exhausted alternatives carry the original cause | Clear with Out of Order, and mark a neighbour out of order only for a link failure |

Several items touch each other:

- Items 3 and 7 both change what happens after a final RNR. They should
  land together.
- Items 15 and 16 share one helper. Its job is to handle a leg that
  has died: move its partner to the next alternative, or clear the
  partner and hold the channel. `transit_lost` already does this.
- Item 17 revisits a decision made under ukza-831.96.74.

---

## 1. REJ on duplicates of held frames

### What happens now

"Held" here means the receive side. `ReceiveWindow` (`seq.rs:362-440`)
keeps three positions:

- a `read` cursor, marking what the session has taken;
- V(R);
- `high`.

Frames in [read, V(R)) arrived in sequence and have been acknowledged,
but the session has not yet taken them.

`Connected::on_i_ns` (`state.rs:1622-1686`) handles an incoming I frame
as follows:

- A full window draws RNR.
- A frame in the ambiguous band draws REJ.
- A frame at least k past `read`, in the lower half, is treated as a
  copy of a frame already taken and is answered RR(V(R)) (1660-1667).
- A frame above the window draws REJ and error P.
- Anything else goes to `file()`.

In `file()` (1691-1703), `rx.insert` returns false for a copy of a
frame that is still held (`seq.rs:367-368`). In REJ mode the code then
calls `reject_out_of_sequence`, which sends REJ(V(R)) and sets
`reject_exception` (1798-1806). The comment at 1697 says such a copy is
"past V(R)". In fact a copy below V(R) that the session has not yet
taken reaches the same branch.

The result is that the same frame on the air draws a different answer
depending on how far the local session lags:

- If the session has taken the original, the copy draws RR.
- If it has not, the copy draws REJ.

This happens in practice after a go-back-N burst whose originals past
a gap had already arrived. V(R) jumps over the buffered run, so the
rest of the burst consists of copies below V(R).

For a lagging session, this costs one REJ per round trip. Each such
REJ also sets the reject exception with no real gap behind it. Until
frame V(R) arrives, a real loss gets no REJ and is left to the peer's
T1.

The test `a_copy_of_a_buffered_frame_out_of_sequence_is_rejected_when_no_rej_stands`
(`state/tests.rs:1732`) covers only a copy past V(R).

### Spec and references

**Model.**

- `formal/ax25_rej_recovery.tla`:
  - `ReceiveI` (197-244) rejects a copy that is still held (226-233)
    and answers RR to one already read (218-221).
  - `RejectsPerFault == rejected <= faults` is at line 345.
  - The header (25-33) says that `RejectsPerFault` does not hold for a
    lagging session.
- `ax25_rej_recovery_session_lags.cfg` leaves `RejectsPerFault` out on
  purpose.
- `ax25_connected.tla`'s copy branch (354-360) follows the code; it
  came from commit 0016c446246e.

**Design doc.** `arch:3092-3110` answers "N(S) below low" with RR. It
does not mention a copy that is held but not yet taken.

**AX.25 2.2.**

- §4.3.2 (p.28) describes REJ as "Out of Sequence or Duplicate".
- §6.4.4.1 (p.45) says that when N(S) ≠ V(R), the receiver discards
  the frame and sends REJ unless an exception already stands. 2.0
  §2.4.4.3 (p.25) says the same.
- SDL C4.4c (p.93) and C4.5d (p.97):
  - N(S) ≠ V(R) with no exception set: discard, set the exception,
    send REJ.
  - With an exception already set: answer only if P=1.
- Neither the text nor the SDL has a "taken" cursor.

**Linux.** `L/ax25_std_in.c:236-245` (state 3) and 392-400 (state 4)
send REJ for any N(S) ≠ V(R) unless REJECT is already set, whether or
not the frame has been read.

**LinBPQ.**

- A frame with N(S) = V(R)−1 and P set is treated as "IPOLL". It is
  answered with RR(F) only, rate-limited to one per 2.5 s
  (`B:2551-2580`).
- Any other out-of-sequence frame is saved and moves the link to
  state 6. The REJ is deferred by max(T2, 3 s) (`B:2627-2630`) and is
  sent only if state 6 still holds when that time is up
  (`B:4188-4243`).
- An in-sequence frame arriving in the meantime cancels the REJ
  (`B:2651-2680`).

### Options

- **A. Keep the current behaviour.**
  - It matches the 2.2 text and Linux, and it interoperates.
  - The answer still depends on session lag, and a REJ caused only by
    a duplicate masks the next real loss.
- **B. Answer any copy below V(R), taken or not, with RR(V(R)).**
  - With P=1 the answer is RR F=1. No REJ is sent and no exception is
    set.
  - Copies past V(R) and frames that are truly out of sequence still
    draw REJ.
  - This departs from the word "Duplicate" in 2.2 §4.3.2. In effect it
    matches what LinBPQ's IPOLL handling and deferred REJ produce.
  - Linux (`check_iframes_acked`) and LinBPQ both take the RR as a
    plain acknowledgment.
- **C. Defer the REJ as LinBPQ does.**
  - This needs a new timer and a new state, plus changes to the code
    and to both models. It is the most work.

### Recommendation

**B.** It removes both the REJ that depends on session lag and the
exception that masks the next loss, at no cost to interoperation.

Work:

- **Code** (small). In `on_i_ns` and `file`, test for a copy below
  V(R) instead of below `read`. Fix the comment at 1697.
- **Tests.** A held copy that has not been taken draws RR and leaves
  the exception clear. With P=1 it draws exactly one RR F=1.
- **Model.**
  - In `ax25_rej_recovery.tla`, split `ns \in r_buf` on `ns < r_vr`.
  - Add `RejectsPerFault` to the session_lags config. It is expected
    to hold; TLC must confirm that.
  - Make the same change in `ax25_connected.tla`'s copy branch.
- **Doc.** `arch:3092-3110`, stated as a departure from 2.2 §4.3.2.

### Ruling

Dan, 2026-10-09: B, as recommended: answer any copy below V(R) with
RR, whether or not the session has taken it. Bead ukza-831.96.79.

## 2. `is_plain_rr` counts RR P=1

### What happens now

`is_plain_rr` (`tx_window.rs:403-417`) is defined as an RR whose
`poll_final` is not `Final(Final)`. That definition also matches an RR
command with P=1, which is our own enquiry.

`push_iframe`, `push_rr` and `push_rej` each remove every plain RR from
the outbox (`tx_window.rs:364-377`). So if any of them is pushed after
an enquiry, and before the outbox drains, the enquiry is lost. The
link would then wait another T1 in recovery and use up one of its N2
retries.

No path that does this was found today:

- The two pushes of an enquiry are `enquire` (`state.rs:1351`) and
  `TimerRecovery::on_t1_expired` (2075). Neither pushes anything after
  the enquiry.
- When DAMA is off, the outbox drains after every event
  (`link.rs:389-393`, 147-162).
- Under a DAMA master, T1 returns before dispatch and T3 ends the link
  (`link.rs:259-262`).

The hazard is therefore latent. Correctness rests on the outbox being
drained, not on the predicate.

### Spec and references

**Model.** In `formal/ax25_outbox.tla`, `IsPlainRR` (line 102) sees
only RR responses (line 94). Our enquiry never enters the model's
outbox, so the case is not modelled. `ax25_combined.tla` (430-454) does
not queue the enquiry either.

**Design doc.** Rule 6 in `docs/packetd/design/transmit-window.md:86-99`
exempts only "an RR with F set". It says nothing about P.

**AX.25.** A command with P=1 must be answered with F=1 (2.2 §6.4.11,
pp.46-47; 2.0 §2.4.4.9, p.27). Losing our own poll means waiting for T1
(SDL C4.5c, p.96).

**Linux and LinBPQ.** Neither queues the enquiry where it could be
superseded:

- Linux sends it directly (`L/ax25_std_subr.c:52-63`).
- LinBPQ sends it from `SendSupervisCmd` (`B:3614-3641`).

### Options

- **A. Leave it.** It is correct only while the outbox is always
  drained.
- **B. Narrow the predicate to `Final(NotFinal)`**, meaning an RR
  response that neither asks nor answers a poll. A queued enquiry then
  survives any later push.
- **C. Keep the predicate and add a `debug_assert!`** that no RR with
  P set is ever queued.

### Recommendation

**B.** It is a one-line change that makes the code say what rule 6
means, and it removes a latent way to lose a poll.

Work:

- **Code.** One line in `tx_window.rs`, plus its doc comment.
- **Test.** In `tx_window/tests.rs`, an enquiry followed by an RR, a
  REJ or an I frame stays in the outbox.
- **Doc.** One line in rule 6 of `transmit-window.md`.
- **Model.** Either state the omission in `ax25_outbox.tla`'s header
  or add an entry type for a poll command.
- **Size.** Trivial.

### Ruling

Dan, 2026-10-09: B, as recommended: `is_plain_rr` counts only RR
responses with neither P nor F set. Bead ukza-831.96.80.

## 3. Frames held after a final RNR are resent only via T1

### What happens now

`TimerRecovery::on_final_response` (`state.rs:2101-2165`) handles an
RNR F=1 by setting the peer busy. What follows depends on whether
anything is still unacknowledged:

- **Nothing left (V(A) = V(S)).** The link recovers to Connected.
- **Frames left.**
  - Commit 3b18c163f56a stopped anything being sent at this point
    (2150-2158).
  - T1 restarts and T3 stops.
  - The link stays in TimerRecovery.

A later RR from the peer clears the busy condition and acknowledges,
but sends nothing again:

- An RR with F=0, or an RR command, reaches `on_s_frame` (2172) →
  `on_s_kind` → `exit_tx_busy` (1515-1521).
- An RR command with P=1 is answered RR F=1 (1461-1465) and still
  sends nothing.

The held frames go out only when T1 expires: first the enquiry, then
the RR F=1 answer, then `retransmit_from(V(A))`.

The cost of each busy episode is:

- up to one T1 of idle time;
- one N2 retry.

A peer that stays busy is given up on at N2 with error I (2088-2096).

The code comment at 2129-2133 states this as intended: "T1's next
enquiry, answered RR, is what sends it again".

### Spec and references

**Model.**

- `formal/ax25_connected.tla` `FinalResponse` (864-893) leaves
  `outbox_i` unchanged after an RNR.
- `PeerAcks` (435-447) clears TxBusy and queues no I frames.
- `ax25_rej_recovery.tla` `SenderHears` (145-168) and
  `ax25_combined.tla` (460) behave the same way.

**Design doc.** `arch:744-750`: "the frames go again when T1's next
enquiry is answered RR".

**AX.25 2.2.**

- §4.3.2.2 (p.28): frames from N(R) on "must be retransmitted when the
  busy condition clears".
- SDL C4.5b (p.95): any RR, final or not, clears Peer Busy, and a
  final answer that leaves frames outstanding invokes retransmission,
  which queues those frames.
- SDL C4.5a (p.94): a queued I frame is pushed back while the peer is
  busy, and sent once it is not.
- So in the SDL, the queued frames go as soon as any RR clears the
  busy condition.

**AX.25 2.0.** §2.4.4.7 (p.26) does not say what happens when the
busy condition clears.

**Linux.**

- State 4, on a final RR or RNR (`L/ax25_std_in.c:309-319`), calls
  `ax25_requeue_frames`, which moves the ack queue back to the write
  queue (`L/ax25_subr.c:62-73`).
- `ax25_kick` sends nothing while the peer is busy
  (`L/ax25_out.c:257-261`).
- Any later RR clears busy (305-306), and the kick after each frame
  (440) then sends the requeued frames at once, starting from V(A).

**LinBPQ.**

- A final RNR resets LINKNS to N(R) (`B:2491-2496`, 2986-2994) and sets
  RNRSET (2418-2421).
- `SDETX` sends from LINKNS (`B:3195-3200`) as soon as RNRSET clears.
  RNRSET clears on any RR.

### Options

- **A. Keep the current behaviour.**
  - It is safe and interoperates.
  - Every busy episode costs up to one T1 and one N2 retry. The SDL,
    Linux and LinBPQ all resend sooner than that.
- **B. Resend at once in TimerRecovery when an RR clears the busy
  state.**
  - The trigger is an RR that clears a `Busy::TX` set by a final RNR,
    while V(A) ≠ V(S).
  - The response is to retransmit from V(A), restart T1 and stay in
    recovery.
  - A stale or duplicated RR can cause a duplicate burst. Under
    go-back-N that is bounded and harmless.
- **C. B, and also do the same in Connected** after an unsolicited RNR
  followed by an RR.
  - Neither Linux nor LinBPQ does this.
  - It risks duplicates when the RNR crossed frames that the peer did
    in fact take.

### Recommendation

**B.** It is the behaviour that the SDL, Linux and LinBPQ all agree on,
and it closes the delay that 3b18c163f56a introduced.

Work:

- **Code** (about 15 lines). In `TimerRecovery::on_s_frame`, when an
  RR clears TX busy with frames outstanding, call `retransmit_from(va)`
  and start T1.
- **Tests.**
  - RNR F=1 with two frames outstanding, then RR F=0: the frames go.
  - An RR command with P=1: RR F=1 goes, then the frames.
- **Model.** In `ax25_connected.tla`, `PeerAcks` in TimerRecovery adds
  to `outbox_i`. Make the same change in `ax25_rej_recovery.tla`
  `SenderHears` and in `ax25_combined.tla`.
- **Doc.** `arch:744-750`, and the comment at `state.rs:2129-2133`.
- **Size.** Small to medium.
- **Coordination.** Land it together with item 7.

### Ruling

Dan, 2026-10-09: B, as recommended: in TimerRecovery only, when
an RR clears a TX busy condition set by a final RNR while frames
are outstanding, retransmit from V(A) and restart T1. Connected is
unchanged. Lands with item 7. Bead ukza-831.96.81.

## 4. An RNR for every I frame while busy

### What happens now

When the receive window is full, `on_i_ns` calls `enter_rx_busy` and
discards the frame (`state.rs:1633-1636`). `enter_rx_busy` (1195-1201)
pushes an RNR every time, without checking whether `Busy::RX` is
already set. `push_rnr` never suppresses anything (`tx_window.rs:383`;
rule 5 in `transmit-window.md`).

The consequences are:

- Every I frame of a burst in flight draws its own RNR, up to k per
  burst.
- An I frame with P=1 draws two RNRs: F=0 from `enter_rx_busy`, and
  F=1 from `answer_poll` (1471-1485).
- Under a DAMA master, the held outbox collects one RNR per frame for
  the next turn.

The test `recv_window_full_sends_rnr` (`state/tests.rs:1803-1834`)
asserts the two RNRs.

### Spec and references

**Model.**

- `formal/ax25_connected.tla` `InsertIFrame` (324-328): "RNR, whatever
  came, busy or not".
- `ax25_rej_recovery.tla` `ReceiveI` (213-217) behaves the same.
- `ax25_outbox.tla` `RnrSurvives` (431) checks that an RNR is not
  suppressed.

**Design doc.** `arch:3094` and `arch:3312-3314`.

**AX.25 text.** 2.2 §6.4.2.2 (p.45) and 2.0 §2.4.4.2.2 (p.25): a busy
TNC "ignores any received I frames without reporting this condition,
other than repeating the indication of the busy condition".

**SDL** C4.4c (p.93) and C4.5d (p.97):

- When Own Receiver Busy is set, discard the I frame.
- If P=1, answer F=1 with RNR. C4.4c's box reads RR there, which
  appears to be an erratum.
- If P=0, send nothing.

**Linux.**

- Entering busy (`L/ax25_std_in.c:224-235`):
  - With P=1, it sends RNR F=1.
  - Otherwise it sets ACK_PENDING, and T2 later sends one RNR
    (`L/ax25_std_timer.c:83-89`).
- While busy (219-222, 373-377), it discards the I frame and answers
  only P=1, with RNR F=1.

**LinBPQ.**

- It queues the frame, and the delayed acknowledgment goes as RNR
  (`B:4155-4186`, 4250-4253).
- While RNRSENT is set, it does not send that acknowledgment again
  (`B:3511-3550`).
- It answers each P=1 with RNR(F) (`B:2690-2712`).
- So LinBPQ sends one RNR per busy episode.

### Options

- **A. Keep the current behaviour.**
  - Extra RNRs are harmless to Linux (`L/ax25_std_in.c:176-189`) and to
    LinBPQ (`B:2418-2421`).
  - They cost airtime on half-duplex RF, about k frames per burst.
- **B. Follow the SDL and Linux exactly.**
  - Send one RNR on entering busy and discard later frames silently.
    Answer only P=1, with RNR F=1.
  - If our single RNR is lost, the peer keeps sending until its own T1
    polls.
- **C. Send one RNR per burst.**
  - While busy, an I frame with P=0 sets ack-pending and starts T2.
    When T2 expires it sends RNR instead of RR while `Busy::RX` is
    set. P=1 gets a single RNR F=1.
  - A lost RNR is recovered within T2, and this fits "repeating the
    indication" in §6.4.2.2.

### Recommendation

**C.** It removes the RNR per frame and the doubled RNR for an I frame
with P=1, and it recovers from a lost RNR within T2 instead of the
peer's T1. B is the choice if strict agreement with the SDL and Linux
matters more.

Work:

- **Code** (about 15 lines). In `on_i_ns`'s full branch, call
  `enter_rx_busy` only when not already busy. Have `on_t2_expired`
  (`state.rs:1323`) send RNR while busy.
- **Tests.**
  - Rewrite `recv_window_full_sends_rnr`.
  - Add: an I frame with P=1 while busy draws exactly one RNR F=1.
  - Add: a DAMA turn while busy carries exactly one RNR.
- **Model.** In `ax25_connected.tla:324-328` and
  `ax25_rej_recovery.tla:213-217`, set ack-owed instead of queuing an
  RNR, and let T2 emit the RNR. Recheck `RnrSurvives`.
- **Doc.** `arch:3094`, `arch:3312`, and rule 5 in
  `transmit-window.md`.

### Ruling

Dan, 2026-10-09: B, not the recommended C: one RNR per busy episode,
as LinBPQ and Linux send. The RNR goes on entering busy, through T2, or
with F=1 if the frame that filled the window polled. Later I frames are
dropped silently, and each P=1 is answered RNR F=1. Bead ukza-831.96.82.

## 5. Compression state not cleared at teardown in `link_thread.rs`

### What happens now

The compression state lives in `LinkThread.compression`
(`link_thread.rs:70-71`). It starts out `disabled()` (201) and is
replaced only in `link_came_up` (966-969).

`CompressSession::reset()` (`packetd/protocol/src/ax25/compress.rs:156-159`)
says it should be called "on disconnect, link reset, SABM". Nothing in
production calls it. Its only caller is the test
`tla_trace4_disconnect_clears_compress_session`
(`state/tests.rs:3546-3580`), which calls `reset()` itself.

None of the teardown paths clears it:

- `close_session` (1446-1457);
- `close_after_reading` (1462-1469);
- the timer clear at 1331-1339.

The stale fragment buffer cannot be observed. Every way back up goes
through `link_came_up`, which builds a fresh session. A new link to
the same peer gets a new `LinkThread` (180-201).

What can be observed is a stale negotiated parameter:

- `ctx.params.compression == Agreed`, and the k, N1 and T1 that XID
  agreed, survive in a thread that stays alive because the session is
  still reading.
- A bare SABM(E) from the peer then goes through `Disconnected::on_sabm`
  (`state.rs:2496-2511`) to `accept_connection`, which keeps every XID
  value (`ctx.params.at(modulus)`, 2647-2653).
- So the link then compresses to a peer that did not negotiate
  compression this time.
- `on_sabm_while_connected` already calls `ctx.start_over(modulus)`
  (1958-1979). The path from Disconnected does not.

### Spec and references

**Model.** `formal/ax25_connected.tla` has
`DecompressBufClearWhenInactive` (1536-1537), and every teardown action
there sets `decompress_buf' = 0`. `ax25_compress_disconnect.cfg` checks
`Trace4_DisconnectClearsDecompressBuf`. The model states an invariant
that the code does not keep.

**Design doc.**

- `arch:1237` says that link reset and disconnect clear the buffer.
- `arch:1266-1267` (invariant 7) says the buffer is empty whenever the
  link is down.
- `arch:1162-1166` says the link "never compresses to a station that
  took a SABM(E) without negotiating".

**AX.25.** Compression (PI 0x10/0x11) is outside the standard. SDL C4.1
(p.88) sets version defaults on a SABM(E) received in Disconnected
(C4.7b, p.102).

**LinBPQ.**

- It sets `AllowCompress` only from an XID (`B:942-947`, 1186-1191).
- It clears it only in `CLEAROUTLINK` (`B:3912-3923`).
- It decompresses inbound 0xF1/0xF2 whether or not compression was
  agreed (`B:2779-2830`).

**Linux.** It has neither XID nor compression. A PID 0xF1 frame does
not match the socket's protocol and is dropped (`L/ax25_in.c:99`, 142).

### Options

- **A. Change only the doc and the model** to "empty when the link
  comes up". The stale `Agreed` remains.
- **B. Reset compression at teardown, and call `ctx.start_over` in
  `Disconnected::on_sabm` and `on_sabme`**, as SDL C4.1 and
  `on_sabm_while_connected` already do.
  - LinBPQ is unaffected, since it decompresses either way.
  - This removes the one case where a station that never negotiated
    could be sent 0xF1 frames, which Linux drops silently.
- **C. B, and also drop or re-cut `queued.held` on a reset.** After an
  Error F reset, `queued.held` may hold pieces compressed or cut at the
  old N1. This has not been tested; it is a separate change.

### Recommendation

**B.** It makes the code keep its own invariant 7, the model and SDL
C4.1, at almost no interoperation risk.

Work:

- **Code.** About 10 lines.
- **Tests.**
  - An agreed link, then the peer's DISC while the session is still
    reading, then a bare SABM: no 0xF1 frame goes out.
  - The buffer is empty after teardown.
  - Rewrite `tla_trace4` to drive the link thread.
- **Doc.** `arch:1237`, `arch:1266`, and the comment at
  `compress.rs:156`.
- **Model.** No change; it is already right.
- **Follow-up.** Open a separate bead for option C.

### Ruling

Dan, 2026-10-09: B, as recommended: reset the compression state
at teardown, and start the parameters over on a bare SABM(E). Bead
ukza-831.96.83.

## 6. Data refused in TimerRecovery

### What happens now

TimerRecovery has no `DataRequest` arm. A request there falls through
to `unanswered`, which returns `DataRequestRejected` (`link.rs:870`,
970-984; documented at `state.rs:224-227`).

In practice that arm is never reached:

- `offer_held` offers data only while the link is Connected
  (`link_thread.rs:669-681`).
- The session's channel is read only while `queued.held` is empty
  (380-384).

So during recovery, the session gets one write in and then waits.
Nothing is lost.

### Spec and references

**Model.** All three models agree with the code:

- `ax25_connected.tla:410-413` guards `SendData` on Connected.
- `ax25_combined.tla:266-268` has the same guard.
- `ax25_rej_recovery.tla:132-133` requires `s_rc = 0`.

**Design doc.** It says nothing explicit. `arch:3655-3661` says the
session is read only while nothing is held.

**AX.25 SDL.** C4.5a (p.94) queues a DL-DATA request in Timer Recovery
and sends new I frames while the window is open and the peer is not
busy. This differs from the code.

**AX.25 text.** 2.2 §6.4.11 (p.47) and 2.0 §2.4.4.9 (p.27) say that
after the F response the TNC "may then resume with I frame
transmission or retransmission". This implies that transmission is
suspended until then, which agrees with the code.

**Linux.** `ax25_kick` runs in state 3 or 4 (`L/ax25_out.c:256-261`),
so Linux sends new data during recovery.

**LinBPQ.** It sends nothing while a poll is outstanding: "dont send
while poll outstanding" (`B:3368-3370`). That matches ukza.

### Options

- **A. Keep the behaviour, and document it** as a departure from SDL
  C4.5a and Linux.
- **B. Follow the SDL and Linux.**
  - Take data in TimerRecovery and offer held data there.
  - The models' `SendData` would then admit TimerRecovery, so the
    state space grows.
  - It sends more frames into a link that is already losing them. The
    gain is one round trip of latency during recovery.
- **C. Take the data into the window but hold it until recovery
  ends.** This has no observable gain over A.

### Recommendation

**A.** Recovery is rare and short, and the current behaviour matches
LinBPQ and the text of both versions.

Work:

- **Doc.** A paragraph near `arch:734-748` stating the departure and
  its sources.
- **Code.** Correct the wording at `state.rs:224`.
- **Model.** No change.

### Ruling

Dan, 2026-10-09: B, against the recommendation: follow the SDL.
As C4.5a has it, a DL-DATA request in Timer Recovery is queued, and
the new I frame goes while the window is open and the peer is not
busy. Bead ukza-831.96.84.

## 7. A final RNR acknowledging all stops T1 (versus ukza-831.51)

### What happens now

`on_final_response` treats an RNR F=1 with V(A) = V(S) like any other
final answer that acknowledges everything:

- it stops T1 and starts T3;
- it resets RC;
- the link goes to Connected (`state.rs:2134-2142`).

The busy peer is then probed only when T3 expires. `on_t3_expired`
(1370-1377) sends RR P=1, and T3 defaults to 180 s (576).

ukza-831.51 made a non-final RNR with nothing outstanding start T1
(`peer_busy`, 1486-1505). That rule therefore applies only until the
first RNR F=1. After that, polling falls to T3's cadence.

### Spec and references

**Model.**

- `formal/ax25_connected.tla` `T1ExpiredConnected` (824-829) is
  enabled while the peer is busy with nothing outstanding, which cites
  ukza-831.51.
- `FinalResponse`'s comment at 876 says "T1 runs on".
- So the model admits a T1 expiry that the code cannot produce. It
  over-approximates the code, and its comments describe something the
  code does not do.
- There is no timer variable and no liveness property, so the model
  cannot tell the two rules apart.

**Design doc.** `arch:1430-1431` gives the ukza-831.51 rule, and
`arch:744-748` gives the final-RNR text.

**AX.25 2.2.**

- SDL C4.5b (p.95): a final response that acknowledges all → stop T1,
  start T3, go to Connected. This is the code.
- SDL C4.7a (p.101), "check I frame acknowledged", with peer busy →
  start T1 if it is not running. This is ukza-831.51.
- §6.4.9 (p.46): T3 polls a busy peer, and "if an RNR frame is
  received in response to this poll, T1 is stopped and T3 is started
  again".

**AX.25 2.0.**

- §2.4.4.7 (p.26): "If timer T1 runs out after the RNR was received,
  the waiting acknowledgement procedure ... should be performed."
- §2.4.4.2.2 (p.25): the sender "should poll ... periodically until
  the busy condition disappears".

**Linux.**

- It stops T1 and starts T3 on a final answer that acknowledges all
  (`L/ax25_std_in.c:303-322`), and in state 3 as well
  (`L/ax25_out.c:381-398`).
- When Linux clears its own busy condition, it sends an unpolled RR
  F=0 (`L/ax25_std_timer.c:56-70`).
- If that RR is lost, a ukza link that took a final RNR waits up to T3
  (180 s).

**LinBPQ.**

- `B:2515-2522`: "Dont Clear timer on receipt of RNR(F), spec says
  should poll for clearing of busy, and loss of subsequent RR will
  cause hang". It restarts T1.
- Each F answer resets the retry count (`B:2491-2497`), so a busy peer
  is polled every T1 indefinitely.
- When LinBPQ clears its own busy condition, it sends RR with P set
  and retries it (`B:3511-3530`). So a ukza–LinBPQ link cannot stall
  in either direction.

### Options

- **A. Keep the current rule** (SDL C4.5b, 2.2 §6.4.9, Linux).
  - The risk is a stall of up to 180 s against Linux when its RR is
    lost.
  - Fix the model's comments, and reconcile `arch:1430` with
    `arch:744`.
- **B. Keep T1 running on a busy peer** (LinBPQ, 2.0 §2.4.4.7, SDL
  C4.7a, ukza-831.51).
  - On RNR F=1 with V(A) = V(S): go to Connected with RC = 0, T1
    running and T3 stopped.
  - The peer is then polled every T1 until it clears, at the cost of
    one RR(P)/RNR(F) pair per T1.
  - A Linux peer answers each poll with RNR F=1.
- **C. Poll on T1 a few times, then back off to T3.** This adds
  complexity, and no reference does it.

### Recommendation

**B.** It is what LinBPQ does on purpose to avoid this exact hang. It
agrees with 2.0, SDL C4.7a, ukza-831.51 and the model's existing guard,
and it removes a stall of up to 180 s against Linux.

Work:

- **Code** (about 5 lines). In the all-acknowledged branch of
  `on_final_response`. Optionally, also stop T3 in `peer_busy` (C4.7a,
  2017 edition).
- **Tests.**
  - A final RNR that acknowledges all starts T1 and leaves T3 off.
  - T1 expiry then polls.
- **Model.** Comments only, since the guard already matches B.
- **Doc.** `arch:744-748` and `arch:1430-1431`, noting the departure
  from 2.2 §6.4.9 and Linux.
- **Coordination.** Land it together with item 3.

### Ruling

Dan, 2026-10-09: B, as recommended: keep T1 running on a busy peer,
as LinBPQ does. Lands with item 3. Bead ukza-831.96.81.

## 8. No config wraps the sequence space

### What happens now

None of the AX.25 connected-link configs lets V(S) and V(R) travel far
enough to act across the wrap. The table is a hand count from each
config's constants and its actions' guards. It has not been confirmed
by TLC.

| Config | Modulus / window / events | Wraps |
|---|---|---|
| `ax25_connected.cfg` | 8 / 4 / 10 | V(S) reaches 0 only on the last event; nothing acts across the wrap |
| `ax25_connected_*` fault and compress configs | window 2–3, 6–8 events | No |
| every `*_mod128.cfg` | 128 | No; each header says so |
| `ax25_combined*.cfg` | 8 / 2 / 8 | No (`ax25_combined_mod128.cfg:4`) |
| `ax25_tx_window*.cfg` | 8 / 4 / 12 | Yes, with 3 events to spare; it has no receive side |
| `ax25_outbox.cfg` | 8 / 4 / 12 | Probably yes; not verified |
| `ax25_rej_recovery*.cfg` | none | Sequence numbers are naturals, so it cannot wrap by construction (`.tla:48-50`) |
| `ax25_frame_lifetime*.cfg` | 4 | Yes, on purpose |

Each connected-link model assumes `Modulus \in {8, 128}`:

- `ax25_connected.tla:137`
- `ax25_combined.tla:73`
- `ax25_outbox.tla:40`
- `ax25_tx_window.tla:59`

`docs/packetd/audit-2026-09.md:208-213` already noted that the modulus
128 run does not wrap.

### Spec and references

**Precedent.** NET/ROM solved the same problem in commit 41f44c481edf:

- `netrom_circuit.cfg` went to a sequence modulus of 4, window 2 and 16
  events.
- `Arrivable` was loosened so that a frame a whole space late can
  arrive.
- `RetriesBounded` and `NaksBounded` were made non-trivial.
- The distinct state count barely changed (289,644 → 289,647).

**What a wrap config catches.**

- comparisons not done modulo M;
- ring-slot aliasing;
- rules written in terms of half the modulus (the RR supersession of
  f3dee9d845eb, the stale-copy test, the ambiguous band);
- N(R) validity across 0.

The Rust code funnels sequence arithmetic through `seq::Seq`
(`docs/packetd/design/sequence-windows.md:1-30`). So a wrap config
mainly checks the models themselves, and checks the code only through
trace validation, which has never been run (see the introduction).

### Options

- **A. Add modulus-4 configs** for `ax25_connected` and
  `ax25_combined` (window 2), and for `ax25_outbox` and
  `ax25_tx_window` (window 2–3).
  - Relax each ASSUME to admit 4.
  - Keep the window at or below M/2 where the ambiguous band is out of
    scope (`ax25_connected.tla:80-84`).
  - Branching over N(R) halves, so the state counts should be at or
    below those of the modulus-8 configs. This is an expectation, not
    a measurement.
- **B. Raise the event bound at modulus 8.** This is impractical for
  `ax25_connected`, which already takes 4,884 s. It is feasible only
  for `ax25_tx_window`.
- **C. Leave the configs and document the hand count.**

### Recommendation

**A.** It is the established, cheap approach (NET/ROM and
`ax25_frame_lifetime` already do it), and it reaches the wrap with
events to spare.

Work:

- **Model.**
  - Relax four ASSUMEs.
  - Add about four `*_mod4.cfg` files with entries in `manifest.json`.
  - Check that every rule written in terms of `Modulus \div 2` still
    means something at 4.
  - Optionally add a config that is broken on purpose, so that a
    property must catch it.
- **Doc.** Each new header says that modulus 4 is an abstraction the
  code never runs. Add one paragraph to the formal-methods section.
- **Run.** One TLC batch in the daily run to size the configs.

### Ruling

Dan, 2026-10-09: A, as recommended: add modulus-4 configs. Bead
ukza-831.96.85.

## 9. `ax25_combined`'s `reject_exception` and unread outbox variables

### What happens now

In `formal/ax25_combined.tla`, `reject_exception` (declared at 127) is
only ever written:

- `NoLink` (219);
- `PeerSendsFrameAboveWindow` (403);
- `Receive` (553).

Nothing reads it:

- `PushREJ` (350-358) pushes a REJ without testing it.
- `SafetyInvariant` (648-656) does not mention it.

The counters `outbox_i`, `outbox_rr` and `outbox_other` (122) are read
only in two guards: `DrainOutbox` (365) and `XidNegotiate` (495). No
invariant reads them. Commit d51630df0e84 deleted `AtMostOneRR`, so
the RR suppression that the same commit modelled is never checked.

The header (35-40) already defers what the exception does to
`ax25_connected`.

On the code side:

- `Conditions.reject_exception` is at `state.rs:1121`.
- The outbox is `TransmitWindow::push` (`tx_window.rs:294`).

The properties these variables would carry are checked elsewhere:

- `ax25_connected.tla:1486` and :1524 check the exception.
- `ax25_rej_recovery.tla:345` has `RejectsPerFault`.
- `ax25_outbox.tla` checks the outbox as a real sequence.

`ax25_combined.cfg` takes 183 s for 1.98M distinct states, and its
modulus-128 twin takes 251 s (`results.json`, lines 14 and 16).

### Spec and references

The design doc rule at `arch:3108-3113` is that N(S) = V(R) clears the
exception, and that a REJ is sent only when no exception stands. That
rule is checked in `ax25_connected.tla`, not here.

The combined model exists to check how routing and the link interact.

### Options

- **A. Remove `reject_exception`, and collapse the three counters into
  one count of queued frames.**
  - The header names the models that carry these properties.
  - Nothing that is checked today is lost, and the state space shrinks.
- **B. Wire them up.**
  - Make the REJ follow from `Receive` and
    `PeerSendsFrameAboveWindow`, guarded by the exception.
  - Add invariants. These would repeat `ax25_connected`'s and hold
    almost by construction here.
- **C. Leave them.** They cost states, and the next audit will flag
  them again.

### Recommendation

**A.** These variables repeat checks that other models already make,
and they verify nothing here.

Work:

- **Model.** About 30–40 lines: the variables, the `UNCHANGED` lists,
  the header, and `PushRR` and `PushREJ`.
- **Run.** Re-run the four `ax25_combined*.cfg` configs.
- **Code and tests.** None.

### Ruling

Dan, 2026-10-09: A, as recommended: remove `reject_exception` and
the outbox counters from `ax25_combined`. Bead ukza-831.96.86.

## 10. Settle waits for empty air versus the code's one lifetime L

### What happens now

`settle()` (`link.rs:515-524`) runs when an asking state gives up
(411-431), and only if the port has a frame lifetime L. It starts the
`Lifetime` timer for one L and enters `Link::Settling`.

`Settling` (526-539) does three things:

- drops every frame it receives;
- holds a connect request;
- when the timer expires, places the held call or goes to
  Disconnected.

L is the port setting `frame-lifetime` (`packetd/src/config.rs:158-163`,
1581-1583). It has no default (186). A port without it does not settle
at all.

### Spec and references

**Model.** In `formal/ax25_collision.tla`:

- `Settle(x)` (646-653) is enabled only when `air` is empty in both
  directions. That includes frames sent after the give-up.
- The model has no clock: frames age only on T1 expiries (286-288).
- The configs with `Hold` (`_stale`, `_misread`, `_copies`) pass at
  `MaxDelay` 2. The header (182-190) says they also pass at 3.

**Design doc.**

- `arch:3177-3205`: the link "settles for one frame lifetime".
- The same passage says "the wait covers both directions".
- `arch:3138-3142` defines L as how long the medium may hold a copy of
  a frame.
- The SABM(E) copy record already waits for two lifetimes
  (`arch:3207-3209`, ukza-831.49).

**Whether one L is enough.** This is reasoning, not a TLC result.

1. Suppose our request goes out at t0 and we give up at g.
2. The far end can receive it as late as t0+L and answer just before
   that.
3. That answer can then live until nearly t0+2L.
4. The settle ends at g+L. If g−t0 < L, the answer can outlive the
   settle.

The early give-ups make g−t0 small. Both of these are the paths in the
ukza-831.96.71 trace:

- `collided_differently` (`state.rs:2710-2720`) gives up on the peer's
  different SABM(E).
- `Asking::on_dm` gives up on a DM.

The model's empty-air condition covers this case, and it also covers
frames the far end sends after our give-up. A fixed L covers neither.
So the model over-approximates the code, and a passing config does not
show that one L is enough.

**Linux and LinBPQ.** Neither keeps a frame lifetime (`arch:3171`).
Linux disconnects at once on N2 (`L/ax25_std_timer.c:123-127`). No
settle after a give-up was found in LinBPQ, though that search was not
exhaustive.

### Options

- **A. Bound Settle by time in the model.**
  - Mark each frame as sent before or after the station's give-up.
  - Enable `Settle` once no frame sent before the give-up remains in
    flight.
  - Re-run `_stale`, `_misread` and `_copies`. The result either
    confirms one L or produces a trace.
- **B. Settle for 2L in the code**, as the SABM(E) copy record already
  does.
  - This costs one more L of delay after a failed call, and only on
    ports that set a lifetime.
- **C. Document `Settle` as an over-approximation** and leave the code.

### Recommendation

**A first, then B only if TLC finds a trace.** The code should not
change on an argument TLC has not checked, and this argument shows the
model is too generous to settle the question.

Work:

- **Model.** About 20–30 lines, plus a `_settle_l` config or a switch
  of the `Hold` configs to the new guard. A few minutes of TLC each.
- **If a trace appears.**
  - Code: two lifetime turns in `settle()` and `Settling`.
  - Tests: one link test and one `link_thread` test.
  - Doc: `arch:3183-3200`, including the "both directions" sentence.

### Ruling

Dan, 2026-10-09: As recommended: bound Settle by time in the model
first, and change the code to 2L only if TLC finds a trace. Bead
ukza-831.96.87.

## 11. Adopt versus AX.25 2.2 §6.3.6.2: a three-way disagreement

### What happens now

The code handles a crossed request while it is asking for a link:

- **Same request.** `Asking::on_peer_same` (`state.rs:3022-3036`) calls
  `collided_alike` (2722-2736). It sends UA and comes up at once at its
  own modulus, abandoning its own request. This is the policy called
  Adopt. If the session has already hung up, it sends UA and keeps
  asking.
- **Different request.** `on_peer_other` (3050-3053) calls
  `collided_differently` (2710-2720). It sends DM and goes to
  Disconnected.

The comment on `collided_alike` (2722-2728) cites §6.3.6.2's "both
devices enter the indicated state" as support for Adopt.

### Spec and references

**2.2 §6.3.6.2** (p.43 in 2017, p.42 in 1998):

- For the same command: "both TNCs send a UA response at the earliest
  opportunity, and both devices enter the indicated state."
- For different commands: "both TNCs enter the disconnected state and
  transmit a DM frame".

**2.2 SDL** C4.2 (p.89) and C4.6b:

- For the same command: send UA, stay asking, and let T1 resend.
- For a different command: change modulus or version and keep asking.

**Model.**

- `formal/ax25_collision.tla` offers three policies: `Sdl`, `Adopt` and
  `AdoptOnT1` (76-83). Same requests are handled at 507-516 and
  different ones at 517-523.
- `ax25_collision_adopt.cfg` is the code's policy, and it holds.
- `_adopt_recovers.cfg` violates `NoQuietRecovery` on purpose. That
  violation is Adopt's benefit: the link comes up after a lost
  SABM(E) without waiting for T1.
- `_sdl.cfg` and `_adopt_on_t1.cfg` also hold.

**Design doc.**

- `arch:850-859` and the model header (72-75) say that Adopt "departs
  from both the text and the SDL".
- `arch:864-868` says Adopt cuts the time to come up after a lost first
  SABME from about 6 s to about 0.2 s.

**Linux.** `ax25_std_state1_machine` (`L/ax25_std_in.c:42-52`) answers
either SABM or SABME with UA, takes the peer's modulus, and stays
asking. It does neither Adopt nor DM-on-different.

**LinBPQ.** With its SABM out (state 2) and the session not active, it
repeats UA and stays (`B:1284-1288`). That is the SDL behaviour. With
its XID out (state 1), it takes the peer's SABM as the link
(`B:1252-1259`).

| Case | §6.3.6.2 text | SDL C4.2/C4.6b | Code |
|---|---|---|---|
| Same request | UA, enter the indicated state | UA, keep asking | UA, up at once |
| Different request | DM, disconnected | Keep asking | DM, disconnected |

**The disagreement.** The three parties are the text, the SDL and the
code. A fourth record, the design doc and the model header, contradicts
the code's own comment about which of them Adopt follows.

Read plainly, "enter the indicated state" means the state the command
indicates. On that reading the text supports Adopt. The actual split is
then the text and the code on one side, and the SDL and both reference
implementations on the other.

### Options

- **A. Keep Adopt and correct the record.**
  - The design doc and the model header should say that Adopt is the
    text's reading, and that the SDL and LinBPQ differ.
  - A Linux or LinBPQ peer keeps resending its request. ukza is already
    up, so it answers that resend as a copy with UA, not as a reset.
    The `ax25_collision_copies*` configs cover this.
- **B. Switch the code to Sdl.**
  - This matches the SDL and LinBPQ, and the model shows it is safe.
  - It brings back a full T1 after a lost SABM(E), and reopens
    ukza-7fy.9.31.
- **C. Switch to AdoptOnT1.** This is safe, but it waits for T1 anyway,
  so it gives up Adopt's speed for no matching gain.

### Recommendation

**A.** The text supports Adopt and the model shows it is safe and
faster. What is wrong is only that the comment, the design doc and the
model header contradict each other.

Work:

- **Doc.** About 10–20 lines across `arch:850-859` and
  `ax25_collision.tla:72-75`.
- **Run.** Only the hash refresh in `results.json` that a header edit
  implies.

### Ruling

Dan, 2026-10-09: A, as recommended: keep Adopt, and correct the design
doc and the model header. Bead ukza-831.96.88.

## 12. No V22 or V20Plus configs

### What happens now

`Version` has four values: `Auto` (the default), `V20`, `V20Plus` and
`V22` (`state.rs:2379-2399`). `on_connect_request` (2475-2495) differs
by mode:

- `Auto` and `V22` send XID first.
- `V20` sends SABM.
- `V20Plus` sends a bare SABME.

`V22` alone fails the call in three cases:

- on FRMR or an unreadable answer (2830-2839);
- on a DM to its XID (2898-2903);
- when the XID's retries run out (2978-2982).

Each of these give-ups settles (`link.rs:428-431`).

### Spec and references

**Model coverage.**

- `formal/ax25_negotiation.tla` draws the version from all four modes
  in `Init` (146).
- It has `V20IsV20` (489) and `V22IsV22` (526). `V20Plus` has no
  invariant of its own.
- That model's peer is unconstrained, so it cannot show whether two
  stations agree (header, 71-74).
- `ax25_collision.tla` takes `VersionA` and `VersionB` as constants
  (192-193). Every collision config is Auto/Auto except
  `ax25_collision_v20.cfg`, which is Auto/V20.

**Behaviour with two stations that no config checks.**

- **V22.** A DM to the XID, and the XID running out, each give up and
  settle. Under `Hold` these are new ways into `Settling`. That
  includes the ukza-831.96.71 pattern of a stale DM, which now fails
  the call instead of falling back to SABM.
- **V20Plus.**
  - A bare SABME crosses the peer's XID.
  - A V20Plus SABME meets a V20 station's SABM. These are different
    requests, so the result is DM and a give-up.

### Options

- **A. Add a few collision configs and one negotiation invariant.**
  - Pairings: Auto/V22, V22/V22, V20Plus/Auto and V20Plus/V20, each
    with `Hold`, `Adopt` and `MaxDelay` 1.
  - Run one of them again at `MaxDelay` 2.
  - Add a `V20PlusAsksNothing` invariant to `ax25_negotiation`.
  - The current configs of this size take about 30–60 s each.
- **B. Let TLC choose both versions in `Init`.** One config, with about
  16 times the states.
- **C. Leave it.** The single-station model covers each mode alone, but
  not two stations together.

### Recommendation

**A.** It is cheap, it follows the existing pattern, and it reaches
exactly the paths that are new since ukza-831.96.49 and .71.

Work:

- **Model.**
  - Four or five `.cfg` files, with entries in `manifest.json` and
    `results.json`.
  - About 5 lines of invariant in `ax25_negotiation`.
  - The list in `ax25_collision`'s header (153-198).
- **Code.** None, unless a run fails.

### Ruling

Dan, 2026-10-09: A, as recommended: add V22 and V20Plus collision
configs and the `V20PlusAsksNothing` invariant. Bead ukza-831.96.89.

## 13. NET/ROM NAK per out-of-sequence arrival

### What happens now

`on_data` (`transport.rs:939-970`) sends an acknowledgment with the
NAK flag set (962) every time a frame arrives ahead of V(R) and
nothing can be delivered. Nothing records that a NAK has already gone
out, so a duplicate of a frame already held also draws one.

The module doc states this outright (`transport.rs:12-14`): "a lost
NAK is T1's to recover from". The test at `transport/tests.rs:777-790`
pins it.

When ukza sends and receives a NAK, `on_ack` (889-934) resends only the
oldest unacknowledged frame. It does so at most N2 times without
progress.

### Spec and references

**Model.** `formal/netrom_circuit.tla:10-11` says "a gap is answered at
once with a NAK, and nothing is remembered of it". The NAK bit itself
is not modelled. `PeerAck` lets the far end send any NAK, bounded only
by `NaksBounded` (516). No property counts NAKs per gap.

**Design doc.**

- `arch:1803-1806` matches the code.
- `docs/packetd/interop-gaps.md`, until 2026-12-17, credited JNOS2's `naksent` with
  "NAK flood prevention", which ukza does not do.

**`netrom1.pdf`.** It says only that "Selective NAKing is supported"
(p.2), and describes the NAK flag (pp.4-5). It says nothing about when
to send a NAK.

**LinBPQ.**

- It NAKs every out-of-sequence arrival (`L4Code.c:2426-2432`).
- It keeps the NAK bit set on every acknowledgment until the gap fills
  (2796, 362, 2469).
- It resends the head of its queue on every NAK, without a bound
  (2744-2763).

**Linux.**

- It never NAKs on arrival. An out-of-sequence frame only starts T2
  (`nr/nr_in.c:253-260`).
- The NAK rides on the delayed acknowledgment while the resequencing
  queue is not empty (`nr/nr_out.c:240-256`).
- On receiving a NAK it resends the head of its queue
  (`nr/nr_out.c:99-121`).

**JNOS2.** It NAKs once per gap. `naksent` is set after the first NAK
(`nr4.c:400-423`) and cleared when data is delivered in order (451).

**Cost.** For one lost frame with window W, ukza sends W−1 NAKs.

- A LinBPQ or Linux sender answers each one, which means W−1 copies.
  An ukza sender sends min(W−1, N2) copies.
- Each copy after the first draws its own acknowledgment.
- That is roughly 3(W−1) extra frames per loss. The cost is bounded,
  not a storm that feeds itself, and LinBPQ costs the same.

### Options

- **A. Keep the behaviour.** It matches LinBPQ.
- **B. Send one NAK per gap, as JNOS2 does.**
  - Add a flag that is cleared when V(R) advances.
  - A lost NAK is left to the sender's T1, as the module doc already
    says.
  - Every peer still answers the one NAK.
- **C. Send the NAK only on the delayed acknowledgment, as Linux
  does.** This sends the fewest frames, but recovery is slower by
  about the T2 delay.

### Recommendation

**B.** It is the smallest change that removes the repeats per arrival,
and it needs nothing new from any peer.

Work:

- **Code.** Small: one field in `transport.rs`.
- **Tests.**
  - Change the test at `tests.rs:777-790`.
  - Add a test that a new gap after progress is NAKed again.
- **Model.** A `naksent` variable and a property that no NAK goes out
  while it is set.
- **Doc.** `arch:1803` and the module header.

### Ruling

Dan, 2026-10-09: B, as recommended: one NAK per gap, as JNOS2
sends. Bead ukza-831.96.90.

## 14. ROSE `send_closed` drops acknowledged data

### What happens now

`Served::send_closed` (`served.rs:62-67`) consumes the `Served` and
drops `pending`. Its comment says: "what was kept for a session that is
being closed has nowhere to go".

`pending` holds data the circuit delivered while the session had no
room for it (`served.rs:94-113`). In ROSE that data has already been
acknowledged:

- V(R) advances on arrival (`packetd/protocol/src/rose/state.rs:560`).
- The RNR carries that P(R) (`rose/state.rs:399-410`).

Every way a call ends reaches this drop through `call_closed`
(`rose.rs:1314`) → `end_call` (1340-1344) →
`Serving::session_closed` (`served.rs:197-201`). The ways in are:

- a peer CLEAR REQUEST;
- T1, T2 or T3 expiring;
- `call_lost`;
- a CALL REQUEST arriving on our own call's channel.

The NET/ROM router reaches the same drop (`packetd/src/router.rs:1054`).

`tell_the_user_why` (`rose.rs:1330-1337`) puts the failure line into
`pending` when the session is full. `end_call` then drops that line
too.

A session that has itself gone away (`rose.rs:277-286`) discards on
purpose, which is correct.

### Spec and references

**AX.25 precedent.** The AX.25 link thread already waits:

- `close_after_reading` (`link_thread.rs:1462-1470`) parks the close.
- `flush_pending` (723-757) sends Closed only after the data has been
  delivered.

This is the rule from ukza-831.96.22 and .70: hand out what the peer
was told had arrived before any teardown.

**Model.** `formal/rose_splice.tla` `Disconnect` (205-213) waits for
`toUser = <<>>`, so the model delivers everything. Nothing checks it,
though:

- `InOrder` (251) is a prefix property only.
- No config drops `toUser` on purpose.

**Design doc.** `arch:2606-2608` says nothing about close.
`arch:1044-1051` and `arch:1447` set out the AX.25 rule.

**Protocol text.** X.25 allows a clear to lose data. The W2VY paper
(`docs/packetd/specs/rose-cnc1989-w2vy.pdf`) is silent.

**Linux.** `rose_disconnect` purges only the write and ack queues
(`rose/rose_subr.c:32-36`, 530-556). The receive queue stays readable,
including after a CLEAR in state 3 (`rose/rose_in.c:123-127`).

**LinBPQ.** It has no ROSE.

### Options

- **A. Keep the behaviour.** X.25 allows it, but Linux and ukza's own
  AX.25 rule both deliver the data.
- **B. Drain, then close.**
  - `session_closed` parks a `Served` that is waiting, together with
    the reason for the close.
  - Closed is sent once the kept data has been delivered.
  - If the session goes away, the kept data is dropped.
  - The amount kept is bounded by the window and the RNR.
- **C. B with a deadline.** This is only needed if a stuck session
  holding memory is a worry, and the bound above makes it unnecessary.

### Recommendation

**B, in `served.rs`.** It fixes ROSE and NET/ROM at once, and it
matches Linux and ukza's AX.25 rule.

Work:

- **Code.** Small to medium.
- **Tests.**
  - In `served/tests.rs` and `rose/tests.rs`: close a call while data
    is kept, and expect the data before Closed.
  - The same for the refusal line.
- **Model.** A `rose_splice` property that the user's link closes only
  after it has received everything the far end wrote, plus a fault
  config that breaks it.
- **Doc.** One sentence at `arch:2606`.

### Ruling

Dan, 2026-10-09: C, not the recommended B: hand out the kept data,
then close, with a deadline. Bead ukza-831.96.91.

## 15. A loop-refusal confirmation is forwarded

### What happens now

`call_on_switched` (`rose.rs:624-641`) handles a call that comes back
on its own paired channel k (`comes_back`, 646-662). It refuses the
call with Not Obtainable on k and marks k as clearing. The pairing is
kept; that was the fix for ukza-831.96.10.

The neighbour's CLEAR CONFIRMATION then follows this path:

1. `onward` (537-553);
2. `forward` (665-683), which sends a CLEAR CONFIRMATION to the
   partner even though the partner never sent a CLEAR REQUEST;
3. `end_transit`, which frees the partner's channel (`forget_side`,
   1077-1083).

The test at `rose/tests.rs:566-598` pins this behaviour (the assertion
is at 597).

The effects are:

- The caller's leg is forgotten with no clear sent to it.
- The CLEAR on k has already cleared that channel at the neighbour.
- A Linux end ignores a stray CLEAR CONFIRMATION in states 1, 3 and 4
  (`rose/rose_in.c:37-72`, 105-160).
- A duplicated CALL REQUEST from the caller's side, such as one resent
  after an AX.25 reset, takes the same path. It clears the caller and
  leaves the called side orphaned.

### Spec and references

**Model.** `formal/rose_transit.tla` `LoopOnPaired` (193-200) keeps the
pairing. `Answers` (384-401, Paired branch at 390) forwards the
confirmation to `pair[k]`. No property says that a CLEAR CONFIRMATION
goes only on a channel that was actually cleared.

**Design doc.** `arch:2087-2089` says nothing about the confirmation.

**W2VY paper** (p.149): "If a loop is detected the second call request
is cleared with a network level error and the preceding switch will
then try the next alternative."

**Linux.** mod-orphan does the same:

- Commit a7e8082 (F6BVP, 2026-09-04) keeps the route on a loop
  (`rose/rose_route.c:1002-1017`, 1037-1052).
- The later confirmation is forwarded and the route removed
  (1020-1031, 1055-1066).
- So ukza shares this defect with Linux.

**LinBPQ.** It has no ROSE.

### Options

- **A. Keep the behaviour, for parity with Linux.** Stray confirmations
  and orphaned half-calls remain.
- **B. Do not forward the confirmation of our own refusal.**
  - Mark the transit at k as refused.
  - When its confirmation arrives, end k and treat the partner as a
    dead leg:
    - If k was the called side, not yet accepted, and alternatives
      remain, move to the next alternative (as W2VY describes).
    - Otherwise send the partner a CLEAR REQUEST (Not Obtainable) and
      hold its channel.
  - The pairing keeps its identity until the confirmation, so the loop
    scan in `switch_call` (940-948) still catches later copies.
- **C. Unpair when refusing.** This loses the identity that the loop
  scan relies on.

### Recommendation

**B.** It removes the stray confirmation without losing loop detection,
and it shares the dead-leg helper with item 16.

Work:

- **Code.** Medium: about 30 lines plus the helper.
- **Tests.**
  - Change `rose/tests.rs:597`.
  - Add a case for the duplicate from the caller's side.
- **Model.** A `looped` set in `rose_transit.tla`, a change to
  `Answers`, and a property such as "confirm only what was cleared".
- **Doc.** `arch:2087-2089`.
- **Optional.** Offer the fix to mod-orphan.

### Ruling

Dan, 2026-10-09: B, as recommended: do not forward the confirmation
of our own refusal; treat the partner as a dead leg, with the handling
shared with `transit_lost`. Bead ukza-831.96.92.

## 16. `CallOnPaired` orphans the partner

### What happens now

A CALL REQUEST can arrive on a channel that is paired and not
clearing, and not be the same call. In that case `call_on_switched`
calls `end_transit(key)` (`rose.rs:638-640`) and places the new call.

`forget_side` (1069-1083) holds the partner's channel only if a clear
has already gone to it. Otherwise the channel is freed and nothing is
sent.

The partner neighbour therefore still believes its call is live:

- Its data is dropped as "packet for no call" (792-794).
- The next call placed on that channel lands on an LCI the partner
  still holds live.

By contrast, `transit_lost` (1091-1106) handles a lost leg properly.
It moves to the next alternative, or refuses Out of Order and holds the
channel.

### Spec and references

**Model.** `formal/rose_transit.tla` `CallOnPaired` (204-209) runs
`EndPairing(k)` with `out` unchanged. `EndsOnlyOnClearOrCallOrLoss`
(515-525) explicitly allows this. `LossTellsPartners` (492-514) covers
only lost links and restarts. So the orphaning is modelled as intended.

**Design doc.** `arch:2089-2090`: "any other drops the old pairing
first, as F6FBB's kernel patch does".

**W2VY paper.** Silent.

**X.25.** X.25 treats a CALL REQUEST on a channel in data transfer as
a procedure error. There is no X.25 text in the repository, so the
clause and its diagnostic code could not be checked.

**Linux.** `rose/rose_route.c:1018-1019` and 1053-1054 call
`rose_remove_route` (261-286), which sends nothing to the other
neighbour. Linux orphans the partner the same way.

### Options

- **A. Keep the behaviour, for parity with Linux and F6FBB.**
  Partners hang; a Linux partner with no idle timer can hang
  indefinitely.
- **B. Treat the reused channel as a lost leg.**
  - Run the `transit_lost` handling for the old pairing, then place the
    new call.
  - The partner receives the clear it would receive if the link were
    lost.
  - This keeps F6FBB's recovery of a stale LCI.
- **C. Strict X.25.** Refuse the new CALL REQUEST as a procedure error.
  This breaks the stale-LCI recovery that Linux neighbours depend on.

### Recommendation

**B.** It reuses the existing path for a lost link and costs nothing in
interoperation.

Work:

- **Code.** Small: one call, plus the helper shared with item 15.
- **Tests.** In `rose/tests.rs`:
  - The partner hears the clear.
  - A call still pending moves to an alternative.
- **Model.**
  - `CallOnPaired` reuses the partner handling from `CallsLost`.
  - `LossTellsPartners` widens to every way a pairing ends.
  - `EndsOnlyOnClearOrCallOrLoss` keeps its case for a CALL REQUEST
    landing.
- **Doc.** `arch:2089-2090`.
- **Run.** `rose_transit.cfg` takes 347 s, so it belongs in the daily
  batch.

### Ruling

Dan, 2026-10-09: B, as recommended: treat the reused channel as a lost
leg, with the handling shared with `transit_lost`. Bead ukza-831.96.92.

## 17. Exhausted alternatives carry the original cause, not Out of Order

### What happens now

**Switched call.** In `onward` (`rose.rs:537-553`), when
`switch_to_next` finds no alternative left, the clear falls through to
`forward` unchanged. The caller gets the cause from the last neighbour
downstream, with that neighbour's facility saying where the call
failed.

`tries_next` (1563-1565) retries on Not Obtainable and on Out of Order.
`switch_to_next` (559-576) marks the refusing neighbour out of order
whenever the cause it received is Out of Order.

**Placed call.** `place_next` (718-736) returns false, and the session
gets `closed_for` the last cause (1537-1552).

The ways a call ends are not uniform:

- A lost link on the last alternative refuses with Out of Order
  (`transit_lost`, 1104).
- When no leg can be had at all, `next_leg` (1019-1039) gives the cause
  of the last neighbour it passed over.

### Spec and references

**Model.** `formal/rose_transit.tla` carries no cause (`Kinds`, 92).
`NetClearOnlyWhenNoAlternative` (527-528) checks when a refusal
crosses back to the caller, not what it says.

**Design doc.**

- `arch:2055-2056`: "Only when none is left does the refusal cross to
  the caller, as it came, with where it failed."
- `arch:2075-2076` marks a neighbour that "answers a call out of
  order".

**W2VY paper** (p.149, lines 95-99 of the text):

- "If it runs out of alternatives the call will be cleared with a
  cause of 'Out of Order'."
- A switch marks a neighbour Out of Order only "if it can not establish
  network level communications" with it.

This conflicts with the design doc on both points.

**Linux.** It tries no alternatives for a switched call.

- `rose_get_neigh` (`rose/rose_route.c:684-729`) returns Out of Order
  only for a call it places, and only when every candidate's failure
  timer is running.
- A transit with no neighbour available clears Not Obtainable
  (1093-1097).
- The failure timer starts only on a link failure (782), never on a
  cause received in a clear.

**LinBPQ.** It has no ROSE. FPAC's behaviour is not documented in this
repository.

**Consequence of the current marking.** An upstream ukza marks us out
of order whenever our final clear says Out of Order. That blocks every
route through a working node for the out-of-order period (120 s by
default).

- Today this happens only when the last refusal downstream was itself
  Out of Order.
- If W2VY's cause were adopted without changing the marking rule, it
  would happen on every exhausted call.

### Options

- **A. Keep "as it came".**
  - The diagnostic from downstream survives.
  - It contradicts W2VY, and the ways a call ends stay inconsistent.
- **B. Follow W2VY.** Clear with Out of Order when the alternatives
  run out. Also restrict marking to failures at the link level (a link
  that never comes up, or is lost before the call is accepted), not to
  a cause received in a clear, as both W2VY and Linux do. Keep the
  downstream facility that says where the call failed.
- **C. Split as Linux does.** Out of Order if an alternative was tried
  and failed; Not Obtainable if no route existed.

### Recommendation

**B.** The paper is the only protocol text available. Dropping the
marking on a received cause stops a working ukza node from being
marked out of order by a neighbour.

Both changes must land together, because the change of cause alone
makes the marking problem worse. This revisits a decision made under
ukza-831.96.74, so the owner should rule on it explicitly.

Work:

- **Code.** Small to medium:
  - the cause in `onward`'s fallthrough and in `place_next`;
  - remove the Out of Order marking in `switch_to_next` and
    `place_next`.
- **Tests.**
  - An exhausted clear says Out of Order.
  - A refusal with Out of Order does not mark the neighbour.
- **Model.**
  - Add a cause, or a variable recording it, to `NetRefusal`'s
    crossing clear, plus an invariant on it.
  - Derive `marked` only from `LinkDown` and from a failure to place a
    call.
- **Doc.** `arch:2055` and `arch:2075`.

### Ruling

Dan, 2026-10-09: B, as recommended: clear with Out of Order when the
alternatives run out, and mark a neighbour out of order only on a
link failure. Both changes land together. Bead ukza-831.96.93.
