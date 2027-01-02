# Channel access

This document describes how a channel of timberwolf, the software modem,
decides when to key its transmitter: carrier detect, p-persistent CSMA,
PTT with TXDELAY and TXTAIL, full duplex, and the collisions that
remain.  It is also the rationale for the TLA+ specification,
[docs/timberwolf/formal/channel_access.tla](../formal/channel_access.tla).

## Problem

If a station keys while it can hear another transmission, it destroys
both, so timberwolf must not key PTT as soon as a transmit request
arrives.  Nothing upstream of timberwolf makes that decision for it:
packetd reads the DCD stream only to pause its link timers.

## Decision

Channel access is the responsibility of the channel's TX thread, which
is the only one to key the channel's PTT and to play audio.  The key timer
can unkey it too (see "Failing closed" below).  The
standards and the other implementations also put it in the modem:

* KISS section 4: with the AX.25 protocol moved to the host, "the TNC
  is still responsible for keying the transmitter's PTT line and
  deferring to other activity on the radio channel."  Section 6 gives
  the algorithm and asks that it be in every TNC.
* AX.25 2.2 section 2.8 and Appendix C2a place CSMA/p-persistence in
  the Physical State Machine, below the Link Multiplexer: a PH-SEIZE
  Request is confirmed "when that opportunity has been identified
  (according to the CSMA/p-persistence algorithm included within)".
  The same machine issues HW-TON and HW-TOFF.
* LinBPQ, as a KISS host, sends TXDELAY, P, SlotTime, TXtail and
  FullDuplex to the TNC (kiss.c, the PARAMTIMER block) and leaves the
  decision to it.
* Dire Wolf decides in its transmit thread (xmit.c
  `wait_for_clear_channel`).

A client on the far side of the gRPC Transmit call could not make the
decision slot by slot, because the frame is sent whenever the TX thread
takes it from its queue.  Clients do receive a stream of DCD
([dcd-streaming](dcd-streaming.md)), but that does not make them
responsible for channel access.

## The algorithm, from its sources

KISS section 6: "Whenever the host queues data for transmission, the
TNC begins monitoring the carrier detect signal from the modem.  It
waits indefinitely for this signal to go inactive.  When the channel
clears, the TNC generates a random number between 0 and 1.  If this
number is less than or equal to the parameter p, the TNC keys the
transmitter, waits .01 * TXDELAY seconds, and transmits all queued
frames.  The TNC then unkeys the transmitter and goes back to the idle
state.  If the random number is greater than p, the TNC delays .01 *
SlotTime seconds and repeats the procedure beginning with the sampling
of the carrier detect signal."

The parameters are set by the commands of KISS section 4.  TXDELAY (1)
and SlotTime (3) are in 10 ms units, and P (2) is P = p * 256 - 1.
TXtail (4) is "the time to hold up the TX after the FCS has been sent",
and FullDuplex (5) is the last.  AX.25 2.2 has timers for the same
things: T102 slot time (p-persistence), T103 transmitter startup
(TXDELAY), T106 the ten minute transmission limit and T107 the
anti-hogging limit (section 6.7.1).

Dire Wolf differs in one respect.  After the channel clears, it waits a
slot and senses the carrier again before its first draw, and then draws
once per slot (xmit.c `wait_for_clear_channel`).  The specification
checks both orders.

Each time it keys, the station sends its frames in one burst.  The burst
consists of TXDELAY of the framing's idle octet, the encoded frames back
to back with nothing between them, TXTAIL, and zeros to a whole octet at
the very end (`timberwolf/modem/src/framing.rs` `burst`).  Dire Wolf
does the same.  In hdlc_send.c, `ax25_only_hdlc_send_frame` sends a flag
to start each frame (line 131) and another to end it (line 149).  In
xmit.c, `xmit_ax25_frames` sends each bundled frame with
`send_one_frame` directly after the previous one, so two HDLC frames are
separated by two flags.  FX.25 and IL2P frames follow each other in the
same way.

The idle octet is the flag for HDLC and FX.25.  For IL2P it is usually
0x55, but it is 0x1b on uncoded and LDPC-coded coherent QPSK and O-QPSK,
0xdd on PSK under the K=7 code, and 0x00 on differential PSK, which is the
PSK preamble of the IL2P v0.6 specification (see the [QPSK modem
design](qpsk-iq-modem.md)).  For IEEE 802.15.4 it is the zero octet,
which is that standard's preamble symbol (IEEE Std 802.15.4-2003
6.3.1.1).

## How frames reach the queue

A client sends its frames on the request stream of the `Transmit` call
(`api/modem/proto/modem.proto`).  timberwolf puts each one in the queue of
its channel's TX thread as it arrives, without waiting for the frames before
it to be played, so frames that a client sends together can go out in one
burst.  timberwolf answers a frame on the response stream once the radio has
unkeyed after the burst that carried it, or when it refuses the frame.  The
answers come in the order of the frames, so neither needs a number.  A
refused frame, such as one for a channel that does not exist or one that is
too long, is answered in its place, and the stream goes on.

The frames of a window arrive one after another, so when the channel is
already clear and the TX thread wins its first draw, it may key before the
second frame has arrived.  The TX thread therefore keys with only the first
frame in hand and plays the preamble.  When the preamble has nearly played,
it takes the frames that have arrived by then from the queue and plays them.
When those have nearly played it looks at the queue again, and so on.  The
frames taken each time go out in the same burst, up to its limit.  Once the
TX thread finds nothing more in the queue that the burst can carry, it plays
the tail, and a frame that arrives later waits for the next burst.

Each part of the burst must follow the one before it without a gap, so the TX
thread cannot wait for the last sample of a part.  The sound card takes audio
one period at a time, and plays silence if less than a period is queued when
it asks.  `AudioOutput::runs_dry_in` says how long the queued audio lasts
before that happens, and the TX thread looks at the queue when 50 ms of that
time are left (`WRITE_AHEAD` in `timberwolf/src/tx_thread.rs`).  On a card
with a period of 20 ms, that is about 70 ms, plus the card's own latency,
before the preamble or the last frame ends on the air.  If the preamble or a
frame is shorter than this, the TX thread looks at the queue as soon as it
has handed that audio to the card.

The modulator keeps its state from one part of a burst to the next, so the
audio is the same however the burst is divided.  Only the end of the burst
sends what a channel code or a pulse filter still holds: the tail of the K=7
code, a partial LDPC block, and the end of the last pulse.  A modulator takes
a whole number of symbols at a time, and an HDLC frame may end partway
through one.  The TX thread therefore hands over whole octets, and the bits
that are left of a frame go with the next frame or the tail.  When a keying is
cut off, the TX thread ends the burst in the modulator and discards that
audio, so that the next burst starts clean.  A PSK modulator that has ended
a burst is in the state of a new one, down to the position in its filters,
so the audio of a burst does not depend on what was sent before it.

If the radio does not key, or the card stops during the preamble, only the
first frame is refused, because the others have not been taken from the
queue.

A client may ask that a frame skip persistence (`skip_persistence` in
`TransmitRequest`).  This is for the frames of a DAMA slave's turn, when the
master has polled this station and every other station on the channel is
silent (see [DAMA](/docs/packetd/design/dama.md)).  A random wait
avoids no collision there, and it lengthens the turn for everyone.  When the
first frame of a burst is marked so, the TX thread contends for that burst
with the highest persistence, which every draw wins, and the station keys at
the first slot in which carrier detect is not busy.  The rest is the same as
for any burst: a half-duplex channel does not key over a carrier, it senses
the carrier once a slot, and it listens for a slot after each transmission.

Frames leave the queue in the order in which they arrived, marked or not.  A
marked frame behind an unmarked one therefore waits until that one has won
its draw, and goes out in the same burst if it has the same modulation and
framing.  An unmarked frame that joins a burst whose first frame is marked
goes out with it.

A client may also say how long a frame may wait for a clear channel
(`longest_wait_ns` in `TransmitRequest`).  This is for a frame that does harm
when it arrives late, such as one that packetd's switch sends on (see "The
spanning tree" in
[packet-switch](/docs/packetd/design/packet-switch.md)).  The client and
timberwolf do not share a clock, so the client gives a length of time, and
timberwolf sets the frame's deadline by counting it from when it takes the
request.  Before each slot in which it could key, the TX thread compares the
deadline of the burst's first frame with its clock.  If the deadline has
come, it drops the frame without keying, answers it with `too_late` in
`TransmitResponse`, and goes on to the next frame in the queue.  A frame that
would join a burst is dropped in the same way if its deadline came while it
was in the queue.  Once the radio is keyed, the first frame is sent to its
end, and so is a frame that has joined the burst, because the channel was
clear in time for both.  A frame that waits behind others is dropped and
answered only when its turn comes.  A frame for which the client gives no
time waits without a limit.

timberwolf reads no more of a stream while 256 of its frames are unanswered
(`QUEUED_PER_STREAM` in `timberwolf/src/service.rs`), so that a client that
never stops sending cannot fill timberwolf's memory.  When a stream ends
early, the frames that timberwolf has read from it are still sent, and their
results are discarded.

## The times a channel may set

timberwolf refuses to start with a time that could not work, and the
error names the channel, the key and the bound.

`slot_time` may be from 10 ms to 2550 ms, the range that the one octet of
KISS's SlotTime can express apart from zero.  A slot of no length would
make the TX thread draw again without waiting, so that the persistence
would no longer matter and the thread would run without a pause while the
channel is busy.  The upper bound also matters when timberwolf stops,
because the thread notices the request to stop only between two slots.

`tx_delay` may be at most 1500 ms and `tx_tail` at most 500 ms.  Both count
toward the 4.5 s that a burst may last (`LONGEST_BURST` in
`urf_protocol::framing`, described under LimitReached below), and a frame
that does not fit in what they leave is refused each time it is sent.  At
these bounds 2.5 s are left, or 3000 bits at 1200 baud.  An HDLC frame with
two addresses and 255 octets of information needs at most 2637 of them,
however many bits are stuffed.  The largest FX.25 block needs 2104, and the
same frame in IL2P at most 2600.

`dcd_hold` has no bound.

## Model

In the TLA+ model, time passes in slots.  At each slot boundary, a
station samples carrier detect according to which stations were keyed at
the end of the previous slot.  It holds carrier detect for DcdHold slots
after the carrier drops, as `DcdTracker` does.  TXDELAY, TXTAIL and the
airtime of a frame are whole numbers of slots.

The model has two kinds of station.  Those it calls stations run the
algorithm.  Foreign stations key and unkey at any time, a bounded number
of times.  The constant Deaf lists the pairs of stations that do not
hear each other.

Assumptions:

* A keyed station's receiver is muted, so it never hears its own
  carrier.  In timberwolf the reader thread mutes `DcdTracker` while the
  channel's PTT is keyed, as Dire Wolf mutes its demodulator input
  (demod.c `demod_mute_input`).  If a carrier was heard before key-up,
  its hold time still runs out as usual.  The demodulators are given
  silence for the same time, so the station does not receive its own frames
  either (see "The channel's own transmission" in
  [dcd-streaming](dcd-streaming.md)).

  The mute has a flag of its own, separate from the reported PTT flag.
  The TX thread sets the mute flag before the radio keys, and clears it
  only once the radio has unkeyed.  A radio that fails to unkey
  therefore stays muted, and one that fails to key and is then unkeyed does
  not.  (A serial port that fails is closed, which unkeys the radio; see
  "When the serial port that keys PTT fails" below.)  The
  reported PTT flag works the other way round: it is set once the radio
  has keyed, and cleared before it unkeys.  If the mute used that flag,
  carrier detect would not be muted in the time between key-up and the
  setting of the flag.  The loom models
  `carrier_detect_is_muted_whenever_the_radio_is_keyed` and
  `ptt_is_reported_on_only_while_the_radio_is_keyed` check the two
  flags.
* The persistence draw is not modeled as a probability.  A station that
  loses the draw does not key in that slot, and strong fairness on Key
  means that a station that keeps drawing eventually wins.  This is
  realistic, because KISS's P = p * 256 - 1 makes p at least 1/256, so
  every draw can win.
* A station acts within the slot in which its next step falls due.  Only
  the channel and the draw take time.

## What is checked

| Name | Kind | Statement | Seeded bug that must violate it |
|------|------|-----------|---------------------------------|
| KeysOnlyOnAClearChannel | action property | A station keys only with DCD clear, unless full duplex. | `channel_access_ignores_dcd.cfg` |
| FramesWaitForTxDelay | action property | No frame goes to the output before TXDELAY has passed since key-up. | `channel_access_no_tx_delay.cfg` |
| KeyedUntilDrained | action property | A keying sends every queued frame, up to the burst limit, before its tail. | `channel_access_one_frame_per_key.cfg` |
| UnkeysOnlyAfterTheTail | action property | PTT goes off only after the whole TXTAIL has played, unless the transmission limit or an output that has stopped ends the keying. | `channel_access_skips_tail.cfg` |
| NothingPlaysUnkeyed | invariant | Audio handed to the output plays only with PTT on. | `channel_access_unkeys_on_handoff.cfg` |
| KeyTimeIsBounded | invariant | PTT is never on longer than the transmission limit. | `channel_access_no_key_limit.cfg` |
| SentInQueueOrder | invariant | Frames go out in the order queued. | `channel_access_takes_any_frame.cfg` |
| EveryQueuedFrameIsSent | liveness | Under fairness every queued frame is sent. | `channel_access_edge_triggered.cfg` |
| CollisionsStartTogether | invariant | Stations that hear each other collide only by keying in the same slot. | `channel_access_hidden.cfg` (not a bug: see below) |

The safety invariants and action properties are checked by
`channel_access.cfg`, `channel_access_direwolf.cfg`,
`channel_access_foreign.cfg` and `channel_access_full_duplex.cfg`, each
with an audio output that may stall.  The liveness property is checked
by `channel_access_sent.cfg`, with a foreign station on the channel.

There is no separate property saying that PTT is eventually released,
because this follows from KeyTimeIsBounded and weak fairness on the slot
boundary.

## Collisions

The algorithm prevents a station from keying on top of a carrier that it
has heard for a slot.  Among stations that all hear each other, every
collision therefore starts with two stations keying in the same slot.

The following collisions are not prevented.  For the first two, a
configuration in which TLC finds a violation shows the collision:

* Two stations that see the channel clear in the same slot may both key.
  p-persistence makes this less likely but cannot rule it out
  (`channel_access_collides.cfg`, CollisionFree).
* With hidden terminals, a station that cannot hear another keys on top
  of it where a third station hears both (`channel_access_hidden.cfg`,
  CollisionsStartTogether).
* Foreign stations may ignore the channel.  A full-duplex station also
  keys without regard to the carrier, but KISS and Dire Wolf intend full
  duplex for a channel whose transmit and receive frequencies differ.

`timberwolf/src/collision.rs` does not prevent collisions.  It only
counts them on receive, after they have happened.

## timberwolf's code against the model

| Action | Code | Agrees? |
|--------|------|---------|
| Tick (DCD latch and hold) | `dcd.rs` `DcdTracker::update`, `signal_meter.rs` `process_with_dcd`, `rx_thread.rs` reader thread | Yes; hold_samples is DcdHold |
| Defer, Key | `channel_access.rs` `contend`.  `tx_thread.rs` `Transmitter::wait_for_clear_channel` senses DCD once a slot, in KISS order.  The channel configuration sets `persist`, `slot_time` and `full_duplex`.  A burst whose first frame skips persistence wins every draw. | Yes, since in the model any draw can win, as `channel_access.cfg`; `channel_access_ignores_dcd.cfg` shows a transmitter that ignores DCD |
| StartFrame | The audio write loop in `tx_thread.rs`.  TXDELAY is sent as idle octets by `timberwolf/modem/src/framing.rs`: flags for HDLC and FX.25, 0x55 for IL2P (0x1b on uncoded and LDPC-coded coherent QPSK and O-QPSK, 0xdd on K=7-coded PSK, 0x00 on differential PSK), and for IEEE 802.15.4 zero octets, its preamble symbol (IEEE Std 802.15.4-2003 6.3.1.1: the preamble field "shall be composed of 32 binary zeros") | Yes, as `channel_access.cfg`; `channel_access_no_tx_delay.cfg` shows a transmitter without TXDELAY |
| EnterTail | The loop in `tx_thread.rs` `run_tx`.  When the preamble has nearly played, and again each time the frames sent so far have nearly played, `Burst::gather` adds every queued frame with the same modulation and framing as the first to the burst, as long as the burst's airtime stays within `LONGEST_BURST` (MaxBurst).  TXTAIL follows when a gathering adds nothing, or after the frames of one that stopped at a frame the burst cannot carry.  A frame that is queued after that waits for the next burst. | Yes, as `channel_access.cfg`; `channel_access_one_frame_per_key.cfg` shows a transmitter that keys once per frame |
| Unkey | `PttGuard` is dropped in `tx_thread.rs` `Transmitter::transmit`, after `wait_until_played` finds that `AudioOutput::unplayed` is zero.  The cpal output includes both its queue and the device's playback latency in that value.  `Transmitter::listen_for_a_slot` follows. | Yes, as `channel_access.cfg`; `channel_access_unkeys_on_handoff.cfg` shows a transmitter that unkeys once the output has the audio |
| LimitReached | `ANTI_HOGGING_LIMIT` (T107) is 5 s from key-up.  In `tx_thread.rs` it bounds both the audio write and the wait for the audio to play, and a frame that it cuts off is reported as failed.  The airtime of a burst, with its preamble and tail, is at most `LONGEST_BURST` (4.5 s), because the sound card begins to play a burst only after the audio it has already buffered, and that delay counts toward the limit too.  A frame that would exceed `LONGEST_BURST` by itself is refused without being sent.  This matches the model's assumption that every frame fits: TxDelay + MaxBurst * FrameSlots + TxTail <= KeyLimit | Yes |
| Stall, StallFound | A burst whose sound card stops playing is cut off as it is at the transmission limit, but sooner, when no audio has been taken for `STALL_LIMIT` (1 s, in `timberwolf/src/stall.rs`).  In `tx_thread.rs`, `Keyed::queue` and `Keyed::wait_out` find this.  The model does not say how long it takes. | Yes; `channel_access_no_key_limit.cfg` shows that a stall which is not found in time needs the transmission limit |
| Queue order | One `std::sync::mpsc` channel per TX thread.  A request that cannot join the current burst is held and begins the next one. | Yes |

Carrier detect in timberwolf is an energy squelch together with a detector
of FSK data, whereas AX.25 2.2 and Dire Wolf define busy as HDLC or modem
synchronization only.  The model does
not depend on which is used.  [dcd-streaming](dcd-streaming.md) explains
the choice.

Carrier detect is busy when timberwolf starts, and stays so until the
receiver's ambient level has been measured (see "`DcdTracker`" in
[dcd-streaming](dcd-streaming.md)), so a half-duplex channel transmits
nothing before it has listened.  The model starts with a clear channel, which
allows a station to key earlier than timberwolf does.

A frame without a deadline waits for as long as carrier detect is busy.  A
receiver whose squelch opens on noise, or a card with a noisy input, can
therefore keep a station from transmitting with nothing on the air to
explain it.  When a frame has waited a minute (`LONG_WAIT`) and carrier
detect is busy, the TX thread logs a warning with the channel, and logs
again when the channel clears.  Each wait is reported once.

After a transmission the TX thread waits one slot before it contends again,
which is the phase `rxstart` of the model.  Carrier detect was muted while
the radio was keyed, so it reads clear at first even if another station has
begun to transmit, and the reader needs samples from after the unkeying to
find that out.

## Failing closed

A radio that stays keyed blocks its frequency for every station that hears
it, and may be damaged.  A radio that stays unkeyed only fails to send.
Whatever goes wrong, timberwolf therefore leaves the radio unkeyed, and it
treats a radio that may be keyed as one that is.

A channel transmits only when nothing speaks against it.  Carrier detect
reads busy at start-up, while the signal meter settles, and while the sound
card delivers no samples or is being opened again, and a frame waits for a
clear channel for as long as that takes.  Nothing is keyed while the output
is closed.  Once the radio is keyed, `PttGuard` unkeys it however the TX
thread leaves the transmission: at its end, at the transmission limit, when
the card stops playing, or in a panic.  The guard exists before the radio is
keyed, so a call to key that fails is followed by one to unkey, because a
failed call does not show that the line stayed low.

All of this is done by the TX thread, and that thread could block: in the
sound card's driver, on a lock, or while it writes to the log.  Each channel
therefore has a second thread, its key timer (`timberwolf/src/key_timer.rs`).
The two threads share the PTT line, and neither owns it alone.  The TX thread
reaches it through `TimedPtt`, which notes, before the line is raised, the
time by which it must be low again, and drops the note once the line has been
lowered.  The key timer looks at the note ten times a second.  The time
allowed is `KEY_LIMIT`, one second more than `ANTI_HOGGING_LIMIT`, so that a
TX thread that is still running ends its transmission first.  It counts from
before the line is raised, so a call to key that itself takes longer than that
second uses up some of the time for the transmission.

When the time has passed, the key timer first bars the channel from keying
again and then lowers the line itself.  timberwolf then stops as it does after
a panic and exits with an error that names the channel, and stationd starts it
again.  A TX thread that comes back to life in the meantime can only unkey.
Until timberwolf has exited, PTT is reported on and carrier detect stays muted
on that channel, although the radio is unkeyed, because the blocked TX thread
is the one that sets those flags.

The key timer may be unable to lower the line.  The call can fail, or the TX
thread can be blocked inside a call to the PTT device, in which case the key
timer waits half a second for that call to return.  timberwolf then ends at
once by aborting, without waiting for the other channels, because the end of
the process is the last thing that can still release the line.  It logs the
reason first, but waits no longer than a second for the log.

If a radio does not unkey at the end of a transmission, the channel refuses to
key it again, and PTT stays reported on.  Each frame that is refused makes the
TX thread try once more to unkey.  If none of these attempts works, the key
timer acts when the time from the original keying has passed.

Some faults are outside the program.  If the machine freezes, or a call to a
device never returns from the kernel, nothing in timberwolf can run or end,
and only the radio's own time-out timer unkeys it.  Every station should have
that timer set.  A channel that is configured as full duplex keys without
listening, by design, so none of what is said here about carrier detect
applies to it.

## When the serial port that keys PTT is opened

Linux raises RTS and DTR when a serial port is opened, so an interface whose
PTT is one of those lines keys the radio as soon as timberwolf opens the port.
No setting of the open call prevents this.  timberwolf does two things about
it on Linux, and neither depends on the other.

The first call after the open clears both lines, before the port is locked or
any setting is read.  This limits the pulse to the time between two system
calls.  timberwolf does it each time it opens the port, whatever state the port
was in.

The port is then set to a baud rate of 0.  Linux raises the lines at an open
only if the baud rate is not 0, and a USB serial port keeps its settings across
closes for as long as the device exists.  A port that timberwolf has used once
therefore opens with its lines down until the adapter is unplugged, whether
timberwolf opens it again after a serial failure or is started again.  PTT
sends no data, so the port needs no other rate, and RTS and DTR can be set at
any rate.  timberwolf never sets another rate on this port, because some
drivers raise both lines when the rate changes from 0.  It reads the settings
back and refuses the port if the rate is not 0 in both directions.

One pulse remains: the first open after the adapter has been plugged in, or
after the machine has booted, happens before the port is at 0.  An adapter that
was unplugged while timberwolf ran counts as plugged in anew, but timberwolf
opens its port only when a transmission is about to key.  Another program that
uses the port and sets a rate brings the pulse back for the next open.
timberwolf opens the port once each time it runs, and again only after a serial
failure.

The operator should check two things on the radio before trusting an interface,
by watching the transmit indicator or listening on a second receiver, with a
dummy load on the antenna connector:

* That the adapter drives RTS (or DTR, if that is the line that keys) while its
  port is at a baud rate of 0.  The radio must key when timberwolf sends a frame
  and unkey when the frame ends.
* What the radio does when timberwolf starts for the first time after the
  adapter was plugged in, and what it does when timberwolf is started again.
  The first start may show a short pulse.  The second should show nothing.

The other of the two lines stays low, since timberwolf drives only the line that
the channel's `ptt` names.  An interface that takes its power from the other
line does not work with timberwolf.

If the lines cannot be cleared, or the port does not take its settings,
timberwolf does not start.  A port that is opened again after a failure is
opened when a transmission is about to key.  It goes through the same steps,
and its line is raised only after them.

Some systems raise the lines when a port's settings are changed, as they do at
an open.  timberwolf therefore clears both lines a second time, in the first
call after the one that sets the port's settings.

### Other systems

Other systems differ in what they do when a serial port is opened:

| System | At open | A way to keep the lines down |
|--------|---------|------------------------------|
| Linux | Raises RTS and DTR unless the baud rate is 0.  A USB serial port keeps its settings across closes. | Leave the port at a baud rate of 0. |
| FreeBSD | Takes its settings from the port's initial-state device, such as `/dev/cuaU0.init`, at the first open, and raises RTS and DTR unless they contain `CNO_RTSDTR`. | `stty -f /dev/cuaU0.init -rtsdtr`, which prevents the pulse at the first open too. |
| DragonFly | Raises RTS and DTR. | None. |
| NetBSD, OpenBSD | The USB serial driver sets the default settings and raises DTR, and RTS with it (on OpenBSD, if hardware flow control is off). | None. |
| illumos | The USB serial driver sets the default settings and raises RTS and DTR. | None for USB ports.  The driver for onboard ports, asy, has the property `rts-dtr-off`. |

Clearing the lines in the first call after the open works on every one of these
systems, and so does keying, because the calls that set RTS and DTR work at any
baud rate.  The rate of 0 is a step for Linux only.  All of the others return
the port to its default settings at each first open, and the CP210x drivers of
FreeBSD, OpenBSD and DragonFly refuse a rate of 0.  On those systems timberwolf
sets the port to 9600 baud, which every driver takes.

Setting the port's settings raises the lines again on some of them.  This was
measured at an emulated 16550 port, whose registers were watched from outside
the system:

| System | When the settings are set after the lines were cleared |
|--------|--------------------------------------------------------|
| FreeBSD 15.2 | Raised both lines in one run and neither in another. |
| DragonFly BSD 6.4 | Raises DTR. |
| illumos (OmniOS r151060) | Raises RTS and DTR. |
| OpenBSD 8.0, NetBSD 11.1 | Leaves both down. |

The second clearing lowers them on every one.  Where it is needed there are two
short pulses at each start, one at the open and one at the settings.  On a
system that has no way to keep the lines down, the protections that remain are
those of the first open on Linux (each pulse lasts only until the next system
call, and the port is opened once each time timberwolf runs) and an interface
wired to key only when RTS is raised and DTR is not.

timberwolf also locks the port with `flock`, so that a second timberwolf that
runs as root, which the exclusive use described below does not keep out, finds
it taken.  Serial ports on DragonFly BSD have no such locks.  timberwolf goes
on without one there, and two that run as root can open the same port.

No USB serial adapter has been tried on these systems yet.

## When the serial port that keys PTT fails

An interface that has the sound card and the PTT serial port on one USB
plug loses both when it is unplugged.  The reader opens the card again
(see "When the sound card stops" in [dcd-streaming](dcd-streaming.md)).
The serial port is behind the channel's PTT line, and `SerialPtt`, in
`timberwolf/src/ptt.rs`, opens it again.

A port that was unplugged reports an error the next time its RTS or DTR line is
set, and keeps failing after the interface is back, because the open port still
refers to the device that went away.  `SerialPtt` closes a port as soon as
keying or unkeying fails, whatever the error was, because no error says for
certain that the device is gone. Before the next transmission it opens the
configured path again.  It does this when the transmission is about to key, so
there are no attempts while nothing is to be sent.  A transmission that could
not key is refused with the reason, and it is not tried again by itself.  An
interface that was unplugged and plugged in while the channel was idle
therefore costs one transmission, the one that finds the failure.

The path should be one that still names the port when it comes back.
Until timberwolf closes the failed port, the kernel may keep its name in
use and give the returning port another, such as `/dev/ttyUSB1` instead of
`/dev/ttyUSB0`.  A udev symlink such as `/dev/ttyVHF0` points at the port
under whatever name it has.

If the port goes while the radio is keyed, RTS and DTR go with it, and the
radio unkeys.  timberwolf finds out when it unkeys.  If the device is
still there and only the call failed, closing the port lowers both lines,
because Linux does so on the last close of a serial port whose HUPCL flag
is set (termios(3)).  timberwolf does not take that flag for granted.  It
sets it when it opens the port, reads the settings back, and refuses the port
if the flag is not there.  It also takes exclusive use of the port, because the
lines are lowered only at the last close and a second program could hold the
port open; only a program with the privilege CAP_SYS_ADMIN can still open it.
Hardware flow control is turned off, since under it the driver would raise and
lower RTS by itself.

A line that could not be lowered therefore counts as keyed until its port has
closed.  Once it has, the radio counts as unkeyed: PTT is reported off, and
carrier detect listens again.  If closing the port reports an error, or a port
that was just opened can neither be unkeyed nor given its settings, `SerialPtt`
returns the failure from every later attempt to key or unkey.  PTT then stays
reported on and carrier detect stays muted, and the key timer ends timberwolf.
When stationd starts timberwolf again, it opens the port and lowers the line,
and does not run if it cannot.

The kernel closes the port of a process that is killed, so with HUPCL set a
timberwolf that is killed while it transmits leaves the radio unkeyed.  What
no program can see is whether the device obeyed the close.  An adapter that
no longer answers but stays plugged in may ignore that too, and Linux does not
report it.  The radio's time-out timer covers this case.

The frame that was being sent is still reported as accepted if its audio
played to the end, because timberwolf cannot tell when during the
transmission the port went.

The failure is logged once as an error and the recovery once, both with
the channel and the port, however many transmissions were refused in
between.  The port counts as recovered once it has keyed the radio.

## When PTT is a GPIO line

The configuration names a GPIO line by the character device of its chip and the
line's number on that chip, as in `gpio "/dev/gpiochip0" 17`.  timberwolf asks
for the line as an output that is low, so taking the line does not key the
radio.  A line belongs to the descriptor through which it was requested.
`GpioPtt` lowers the line before it closes that descriptor, and the kernel takes
the line back when timberwolf is killed.

What level the line then has is up to the chip and the board, not to timberwolf:
a chip may turn the line into an input, or leave it as it was.  The interface
should therefore have a resistor that holds the line at the unkeyed level when
nothing drives it, and the operator should check, with a dummy load, that the
radio unkeys when timberwolf is killed while it transmits.

A GPIO line is not opened again.  If it fails to unkey, the radio may still
be keyed, so PTT stays reported on and carrier detect stays muted until the key
timer ends timberwolf.

## Stopping

When timberwolf is asked to stop, a transmission in progress plays to its
end, and the frames already in the queue are sent, with the same channel
access as at any other time.  Neither the sound card nor a client may keep
timberwolf running, however, and each could do so if the TX thread only
waited for its queue to close.  A client that stays connected keeps the
queue open.  A card that stops delivering samples makes the channel read
busy until it is opened again or timberwolf gives it up (see "When the
sound card stops" in [dcd-streaming](dcd-streaming.md)), and the thread
would defer for as long.  A card that stops playing costs the burst that
finds it a second, and the TX thread then waits until the card is open
again.

The TX thread therefore starts no transmission later than `SENDING_LIMIT`
(5 s, in `timberwolf/src/stop.rs`) after the request to stop.  A frame
that is still waiting for a clear channel at that time is refused, and
those behind it in the queue are dropped.  The last transmission can
begin just before the limit and is itself bounded by
`ANTI_HOGGING_LIMIT`, so the thread ends within about ten seconds.  If its
queue is empty it ends within a tenth of a second.

`main` waits for the TX threads first and stops the readers only after
that, so that carrier detect is still measured while the last frames are
sent.  It waits for at most `TRANSMITTERS_LIMIT` (15 s) and then
`RECEIVERS_LIMIT` (5 s).  A thread that has not ended by then is stuck in a
call to a device.  timberwolf logs its name and exits without it, so it
always exits within 20 s.  `TRANSMITTERS_LIMIT` is longer than the last
transmission can take, so that timberwolf does not exit with the radio
keyed unless a call to a device never returns.  The key timers run until the
process ends, and unkey the radio in that case too if the call was to the
sound card.  stationd gives a modem longer than these 20 s before it kills it
(see "Stopping" in
[supervision](../../stationd/design/supervision.md)).

## When a thread panics

A channel needs all of its threads.  Without its TX thread it refuses every
frame, without a demodulator it receives nothing in that modulation, and
without its reader nothing measures carrier detect any more.  A process that
stayed up like that would look healthy to stationd, which starts a modem
again only when it ends.  A panic in any of these threads therefore ends
timberwolf with a failure status.

The radio must be unkeyed first.  Linux lowers RTS and DTR when the process
ends, but the level of a GPIO line is then up to its chip, so timberwolf does
not leave this to the kernel.  If a channel's TX thread is the one that panics
while the radio is keyed, `PttGuard` unkeys as the panic unwinds the thread.  A
panic does not stop the key timers, which run until the process ends.  The TX
threads of the other channels know nothing of the panic, and unkey when their
transmissions end.

Ending the process is up to `main`, which also ends it when a sound card is
lost.  Every channel thread is started by `spawn`, in
`timberwolf/src/stop.rs`, which catches a panic once it has unwound the
thread and sends it to `main` as an error with the thread's name.  By then
the radio of a TX thread that panicked is unkeyed.  `main` then stops as
described above and exits with the error, so the other channels have
finished their transmissions too.  A thread that panics after the request to
stop also makes the exit a failure, as does a listener that fails or panics.

This depends on panics that unwind.  With `panic = "abort"` in the Cargo
profile the process would end at once, with a failure status, but no
`PttGuard` would run: a channel keyed through GPIO could stay keyed, and the
transmissions of all the others would be cut off.

The stop lets frames that are already queued go out for up to
`SENDING_LIMIT`, and they need carrier detect.  A reader that panics
therefore leaves its channel's carrier detect busy.  The channel's TX thread
defers to it, and starts no transmission without hearing unless the channel
is full-duplex, which transmits without regard to carrier detect anyway.

## Out of scope

* Collision probability as a function of p and SlotTime.
* The priority queue and T101 PRIACK, because timberwolf sends no frame
  ahead of another.  A frame that skips persistence keeps its place in the
  queue.
* Repeater timers T100 and T104, T105, and anti-hogging across
  keyings.
* Dire Wolf's DWAIT, its 60 s clear-channel timeout that discards the
  frame, and its lock on a shared stereo output.
* KISS parameter commands, because timberwolf has no KISS interface.
* The per-sample squelch of `DcdTracker`, which the model represents as
  a hold measured in slots.
* What follows when a sound card stops.  The model ends the keying
  (StallFound), but the station may key again after a slot.  In timberwolf
  a half-duplex station then hears a carrier, which the model allows at any
  time, and no station keys while its card is closed.  Neither lets a
  station key where the model does not, but the frames still queued when
  timberwolf gives the card up are not sent.
* The request to stop, after which not every queued frame is sent.
* A frame's deadline, after which that frame is not sent.
* The key timer.  In the model the TX thread always takes the step
  LimitReached when it is due, and the key timer exists for the case in which
  the thread does not.
* PTT backend errors, audio underruns, scheduling jitter, and the gRPC
  reply.

## Running it

`tools/tla.sh --run` runs TLC on every configuration without a current
result and records the results in `docs/timberwolf/formal/results.json`.
`tools/tla.sh` checks that record against
`docs/timberwolf/formal/manifest.json`.  Set TLA_WORKERS to change TLC's
thread count (default 8).
