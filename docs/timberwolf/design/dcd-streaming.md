# Streaming DCD (Data Carrier Detect) RPC

## Problem

Clients of timberwolf, the software modem, need carrier-detect status in
real time.  packetd pauses its link timers while the channel is busy,
and monitoring clients show channel activity.  (Channel access itself,
meaning carrier sense and p-persistence, is done by the channel's TX
thread and not by a client; see [channel-access](channel-access.md).)
Polling the `GetChannelStats` RPC is not enough for this, because its
`occupancy` metric is averaged over time.  Clients need an
instantaneous, edge-triggered DCD signal, and a streaming interface that
delivers it.

There must also be a single authoritative DCD state for each channel, so
the signal level has to be measured once per channel and not once per
demodulator.

The signal level alone does not say that a channel is busy.  When the
receiver's squelch is open, it delivers noise at full level while nobody
transmits, and a station that comes on the air makes the audio quieter,
because its carrier quiets the receiver.  Its level then never rises above
the noise floor, and a carrier detect that looks only at the level would let
the modem transmit over it.  Carrier detect must therefore also hear that
the audio carries data.

## Decision

Carrier detect is reported by a streaming `WatchDcd` RPC and a unary
`GetDcd` RPC.  To support them, each channel has a single reader thread
that runs `SignalMeter` and `DcdTracker` once, and then passes each
chunk of audio to a demodulator thread for each modulation.  The channel
is busy when the meter measures energy above the ambient level or when one
of the demodulators detects data.

## Design

### Channel-level audio reader with fan-out

#### One audio input per modulation, the alternative

```
channel "vhf0" with AFSK1200 + G3RUH9600:

  Thread A: open_input("hw:0") → SignalMeter → AFSK pipeline → frame_tx
  Thread B: open_input("hw:0") → SignalMeter → G3RUH pipeline → frame_tx
```

If each modulation's thread opened the audio device and ran its own
`SignalMeter`, the same measurement would be made several times, and the
threads would race to write the shared `ChannelTelemetry`, each
overwriting the others' values.

#### One reader per channel

```
channel "vhf0" with AFSK1200 + G3RUH9600:

  Reader thread: open_input("hw:0") → SignalMeter + DcdTracker
       │                                    │
       │ audio chunks via crossbeam          │ DcdEvent via broadcast
       ├──────────► AFSK demod thread        │ dcd_active via AtomicBool
       ├──────────► G3RUH demod thread       │ snapshot via telemetry mutex
       ◄── data_detected via AtomicBool      ▼
                                        dcd_tx / dcd_active
```

**Reader thread responsibilities:**

- Owns the channel's sound card (`Card`, in `timberwolf/src/card.rs`):
  the single `open_input()` handle, and the task of opening the card
  again when it stops (see "When the sound card stops" below).
- Reads audio chunks.
- Runs `SignalMeter::process_with_dcd()`, which feeds `DcdTracker` once
  per sample (see "DCD state machine" below).
- Writes the signal snapshot to `ChannelTelemetry`.  It is the only
  writer, so there is no race.
- On a DCD edge, stores the new state in the `dcd_active` AtomicBool and
  sends an event on `dcd_tx`.  An error from `dcd_tx.send()` means only
  that there are no subscribers, so it is ignored, as it is for
  `frame_tx`.
- Distributes audio chunks to N demod threads via bounded channels.

**Audio format:** The reader opens the device with as many channels as
the widest modulation on the timberwolf channel requires.  It is given
that number at construction, from the config.  The buffer is always
interleaved at that width.  Mono modulations read channel 0 from it, and
stereo ones (PSK direct-baseband I/Q) read both.  Each demod thread is
told the channel count at construction so that it can index the buffer
correctly.

**Fan-out channel:** `demodulator_link()` in `timberwolf/src/rx_thread.rs`
joins the reader to one demod thread.  The audio goes through a bounded
channel that holds 4 chunks, which provides backpressure.  Each `Chunk` has
its samples as an `Arc<[f32]>`, so the audio is not copied for each
subscriber, and says whether the tracker was muted when it was read.  The
samples of a chunk read while it was muted are zeros (see "The channel's own
transmission" below).  In the other direction the link has a flag, `data_detected`, which the demod
thread sets after each chunk (see "Detecting data" below).

**Demod threads** receive audio chunks from the reader, run the pipeline,
decode L2, emit frames and report whether they detect data.  They have no `SignalMeter`, and do
not take the telemetry mutex for signal levels.  At shutdown the reader
runs until the TX threads have ended, because a frame that is still to be
sent needs carrier detect (see "Stopping" in
[channel-access](channel-access.md)).  Then the reader stops and drops
its senders.  `AudioInput::read` never waits for the sound card, so a card
that delivers nothing does not delay this.  A demod thread does not watch the shutdown
flag itself, but runs until the reader is gone, so it finishes the
chunks it was sent and none is lost.  The loom model
`every_chunk_read_reaches_every_demodulator_once_in_order` checks this.

For each channel, `main.rs` opens the card's input and output once, with
the widest channel count, and spawns one reader thread and one demod
thread per modulation.

### The channel's own transmission

A radio may play its transmit audio back to the sound card while it
transmits, and so may the card itself.  The demodulators would decode it, and
packetd would receive the station's own frames as if another station had sent
them.  On a half-duplex channel the reader therefore gives the demodulators
silence in place of what it reads while the transmitter is keyed.

The TX thread says that the transmitter is keyed with one flag, the one that
mutes `DcdTracker` (see "Model" in [channel-access](channel-access.md)).  The
reader reads it once for each chunk and uses the answer both for the tracker
and for the chunk, so carrier detect and the demodulators cannot disagree
about what was the channel's own.

The demodulators get silence, and not nothing, because they count samples to
tell whether two of them heard the same frame.  Decoding the audio and
discarding the frames afterwards would leave the end of the transmission in
the deframers, to be joined to what is heard next.  A closed squelch gives
the demodulators the same silence, so it is nothing new to them.

A full-duplex channel listens while it transmits, on another frequency, and
reports every frame that it hears.

Audio reaches the reader up to a period of the sound card after it was
recorded.  The first chunk that is read after the radio has unkeyed can
therefore still hold the end of the transmission.  That is normally TXTAIL,
but on a card with a long period it could be a whole short frame, which would
be reported.

### The period of the sound card

cpal gives and takes audio in callbacks of one period each, on a thread of
its own.  A ring buffer for each direction, in
`timberwolf/audio/src/cpal_backend.rs`, holds the samples between that
thread and timberwolf's.  A period does not pass through a ring buffer
that is shorter than it is: a longer period of received audio would lose
its end, and a longer period of a burst would be filled up with silence in
the middle of a frame.

timberwolf leaves the length of the period to the device.  According to
cpal's documentation, a sound card typically chooses 512 to 2048 frames,
or 11 to 43 ms at 48 kHz, but nothing holds it to that.  cpal can say
which period a stream was given once the stream is open and before its
first callback, so timberwolf makes the ring buffer then, with room for
four periods (`PERIODS_PER_RING`) and for at least 100 ms
(`SHORTEST_RING`).  Four periods let the thread at the other end be late
by up to three, and the 100 ms leave it time on a card with short periods.

No ring buffer is longer than 800 ms (`LONGEST_RING`), so the longest
period that timberwolf accepts is 200 ms, or 9600 frames at 48 kHz.  A
burst starts to sound up to two periods after the radio is keyed, because
the callback may have just run and cpal keeps two periods in the device,
and 400 ms is within the half second that a burst leaves for this
(`LATENCY_ALLOWANCE`, see "LimitReached" in
[channel-access](channel-access.md)).  On OpenBSD the delay is that of
sndio's buffer, which [openbsd-sound](openbsd-sound.md) gives.  A card with
a longer period is refused when it is opened, with an error that names the
card, its period and the longest period that would do, and at start-up
timberwolf exits with that error.  Each time a card is opened, the period
and the size of the ring buffer are logged for each direction.

### When the sound card stops

A sound card can stop while timberwolf runs, for instance because it was
unplugged or its driver stopped.  cpal has a thread for each of the
card's two streams, and either stream can stop while the other goes on.
cpal's ALSA thread then either ends after reporting one error or waits for
the card without a limit, and the thread of a stream on OpenBSD does the
same (see [openbsd-sound](openbsd-sound.md)).  If it was the input's thread,
`AudioInput::read` returns nothing from then on, and if it was the
output's, nothing takes the audio that is written to the output.

Carrier detect is computed from samples, so without them it would stay as
it was.  If it stayed busy, the transmitter would defer and packetd's link
timers would stay paused for good, and if it stayed clear, timberwolf
would transmit over stations that it could not hear.  The reader therefore
treats a card that has delivered nothing for more than a second
(`STALL_LIMIT`, in `timberwolf/src/stall.rs`) as stalled.  A card delivers
samples once per period, and no card is opened whose period is longer than
200 ms (see "The period of the sound card" above).  A second is five of
the longest periods, so a card with an unusually long period is not
mistaken for one that has stopped.

**A burst finds an output that has stopped.**  An output with nothing to
play looks the same whether it works or not, so it can only be found to
have stopped while it holds audio that should be playing.  That is while
the TX thread plays a burst, and the TX thread holds the output's lock for
all of that time, so it is the TX thread that finds out.  It treats the
output as stopped when for `STALL_LIMIT` no audio has been taken from it:
none could be written, or, once the whole burst was written,
`AudioOutput::unplayed` has not gone down.  The radio is keyed for this
second and no longer.  The TX thread unkeys, then closes the output, and
refuses the burst with the reason.

The TX thread does not open the card again, because the reader owns the
card and a second path to reopen it would have to be kept in step with the
first.  The closed output tells the reader what happened.  The reader
looks at the output on every read, and one that it did not close itself is
a card that has stopped, which it handles as it does one that delivers no
samples: everything below is the same for both.  It only tries the
output's lock, so a burst that is playing does not keep it from reading.

**A stalled channel reads busy.**  A station that cannot hear the channel
has no grounds to call it clear, so when the card stalls the reader makes
carrier detect busy (`DcdTracker::deafen()`), whatever it was before.
Because this is ordinary carrier detect, the TX thread defers to it,
`GetDcd` reports it and `WatchDcd` sends an edge if the channel was clear.
The signal levels in that event are the last that were measured.  When
samples return, the tracker is as it would be just after a carrier: the
channel becomes clear once the hold time has passed without a signal, and
stays busy if there is one.  The signal meter keeps its noise floor over
the stall.  If it settled anew, a station that was transmitting when the
card returned would be taken for the ambient level.

**The card is opened again.**  The reader closes both the input and the
output before it opens them, because a card may allow only one user, and
because the output of a card that was unplugged stops for good as the
input does.  The TX thread plays through a handle (`Output`) whose stream the reader
replaces.  The TX thread holds the handle's lock for as long as it is
keyed, so a transmission in progress ends before its output is closed,
and `ANTI_HOGGING_LIMIT` bounds that wait.  While the output is closed the
TX thread does not key, even on a full-duplex channel.  Apart from that a
full-duplex channel transmits without regard to carrier detect, as it
always does, so it may transmit once the card is open again but has not
yet delivered samples.

An interface that was unplugged may also have had the serial port that
keys PTT.  The TX thread opens that port again by itself (see "When the
serial port that keys PTT fails" in [channel-access](channel-access.md)).

The first attempt follows the stall directly, and each later one comes
two seconds (`REOPEN_PAUSE`) after the last.  The pause is longer than
`STALL_LIMIT` so that a card that has been opened again has time to
deliver its first samples before it is closed for the next attempt.  The
stall is logged once as an error and the recovery once, both with the
channel and the card, however many attempts there were.

A card whose input stopped has recovered when it delivers samples again.
Samples say nothing about the output, so a card whose output stopped has
recovered only when it has played a burst to its end.  Until then the
channel is used as usual, since a burst is the only test there is.  If the
next burst finds the output stopped again, that is the same outage: it is
not logged again, the next attempt waits for the pause to pass, and no
burst keys the radio meanwhile because the output is closed.  An input
that stops in the meantime is an outage of its own.

**timberwolf exits if the card does not come back.**  A card that has been
silent for a minute (`REOPEN_LIMIT`) when an attempt's pause ends is given
up.  So is one whose output has stopped again, if a minute or more has
passed since it first stopped and it has played nothing since.  A minute
is enough to plug a USB card in again or for its driver to reset it.
timberwolf then stops as it does on a signal, and exits with an error that
names the channel, the card and the reason that the last attempt failed.
A modem that will never hear again should not stay up and hold its channel
busy, and one that will never play again should not go on keying the radio
for nothing.  When it exits, the program that started it can report the
failure or start it again, and packetd sees its connection to the modem
end.  This stops the other channels of the same timberwolf as well,
because a process that stayed up without one of its channels would hide
the failure from both.

`Deliveries`, in `timberwolf/src/stall.rs`, makes these decisions.  It is
a state machine that is told when samples came and, on every read, whether
the output is closed, open, or has played a burst since it was opened, and
says what is to be done.  `Card::read` carries that out, and takes the
clock as a parameter, so the tests run a minute of silence without waiting
for it.

### DCD state machine

#### `DcdTracker`

`DcdTracker` is a pure state machine in its own module,
`timberwolf/src/dcd.rs`.  It does not depend on signal processing or on
`SignalMeter`.  Its input is a `bool`, and it turns changes of that
input into edges, with a hold time.

**State model:**

```
   envelope > threshold OR data detected
              (immediate)
    Idle ──────────────────────► Active
     ▲                              │
     │    envelope < threshold      │
     │    AND no data detected      │
     │    AND hold_time expired     │
     └──────────────────────────────┘
```

- **Assert (Idle → Active):** immediate, on the first sample where
  `envelope > noise_floor * squelch_ratio` or for which a demodulator
  reports data.  The tracker adds no latency of its own.
- **Deassert (Active → Idle):** only after the signal has been
  continuously below the threshold, with no data detected, for
  `hold_samples`.  If either returns during the hold period, the timer is reset and DCD stays
  active.
- **Hold time default:** depends on the modulation: 50 ms for AFSK 1200,
  10 ms for G3RUH 9600, and 20 ms for QPSK and O-QPSK.  A channel with
  several modulations uses the shortest of theirs.  `dcd_hold` in the
  channel's KDL configuration overrides it.

**What carrier detect means.**  "CD means someone else is transmitting,
or the RF channel is otherwise busy."  DCD is therefore asserted
whenever there is energy above the ambient level, whether or not it can
be decoded, and whenever a demodulator detects data, whatever its level.
The channel's own transmission never counts, because the tracker is muted
while it lasts, and the demodulators do not hear it.

This definition is wider than that of C2a.1 in AX.25 2.2, where busy means
"the detection of a valid modem synchronization sequence, HDLC Flags or HDLC
frames", and than that of Dire Wolf, where it means that HDLC data is being
detected.  In Dire Wolf,
`dcd_change` and `hdlc_rec_data_detect_any` (hdlc_rec.c:764, 825) are
driven by the PLL, when enough of its recent transitions were on time
(`pll_dcd_signal_transition2`, fsk_demod_state.h:515, with
`DCD_THRESH_ON` 30 of 32).  A carrier that is not packet therefore
leaves the channel free in Dire Wolf and makes it busy here.

The squelch compares the envelope with an estimate of the noise floor.
After a cold start, the meter measures the ambient level for 100 ms
before it compares anything with it, so that receiver noise present at
startup does not count as a signal.

Until that measurement is done, timberwolf cannot say that the channel is
clear, so it reads busy.  `DcdTracker` starts Active, the `dcd_active` flag
starts with the same value (`BUSY_AT_START`, in `timberwolf/src/dcd.rs`), and
the meter calls `deafen()` for each sample until it has its ambient level.
The channel is then clear once the hold time has passed without a signal,
which with the default hold times is 110 to 150 ms after the first sample.
A frame queued before then waits, and so does one queued before the card has
delivered anything, however long that takes.  Because this is ordinary
carrier detect, a full-duplex channel does not wait.

From then on the floor falls toward a quieter envelope within half a
second, and rises toward a louder one over some fifty seconds.  While
the channel is busy the floor does not rise until the signal has lasted
60 seconds, so a transmission or a voice contact of up to a minute keeps
the channel busy until it ends.  If the receiver's noise rises and stays
higher, the new level is eventually taken as the ambient level, and the
transmitter is not blocked forever.  The envelope releases with a 10 ms
time constant, so the channel is free within about 0.2 s after a signal
stops, including the hold time.

The floor does not move while a demodulator detects data.  The audio of a
station heard through an open squelch is quieter than the receiver's idle
noise, so a floor that followed it would fall during the transmission, and
the noise that returned afterwards would hold the channel busy for more than
a minute.

**Rationale for zero-latency assert:** Missing a real carrier is worse
than briefly detecting one that is not there.  A false assertion delays
a transmission by one slot, whereas a missed carrier causes a collision.
LTE LAA Listen-Before-Talk and 802.11 CCA energy detection take the same
approach.

**Interface:**

```rust
pub(crate) struct DcdTracker {
    active: bool,
    hold_remaining: usize,  // samples remaining in hold period
    hold_samples: usize,    // total hold period in samples
    muted: bool,            // the channel's own transmitter is keyed
}

impl DcdTracker {
    pub fn new(hold_time_ms: f64, sample_rate: f32) -> Self;

    /// Feed the busy decision for one sample.  Returns Some(true) on
    /// assert edge, Some(false) on deassert edge, None if no change.
    pub fn update(&mut self, heard: bool) -> Option<bool>;

    /// Mute the receiver while the channel's own transmitter is keyed.
    pub fn mute(&mut self, muted: bool);

    pub fn is_muted(&self) -> bool;

    /// Make DCD active because the receiver cannot hear.  Returns
    /// Some(true) if it was not active, and None if it was.
    pub fn deafen(&mut self) -> Option<bool>;
}
```

While the tracker is muted, `update()` treats every sample as having no
signal, so a carrier that was heard before the transmitter keyed is held
for the rest of its hold time and then deasserted.  The reader thread
calls `mute()` before each chunk with the flag that the TX thread sets.
On a full-duplex channel it never mutes the tracker.

The noise floor does not move while the tracker is muted.  A half-duplex
radio silences its receiver while it transmits, and a floor that followed
the audio down would be far below the receiver's idle noise by the end of a
transmission.  That noise would then hold the channel busy until the floor
had risen again, more than a minute later.

**Calling convention:** `DcdTracker::update()` is called once per audio
sample.  `hold_remaining` is counted in samples, so the hold time is
accurate to one sample.

**Integration with `SignalMeter`:** `SignalMeter::process_with_dcd()`
(`timberwolf/src/signal_meter.rs`) runs the meter over a chunk and
passes the busy decision for each sample to `dcd.update()`.  A sample is
busy if its envelope is above the threshold or if the reader says that data
was detected, which it says once for the whole chunk.  `occupancy` averages
the same decision.  `process_with_dcd()` returns every DCD edge in the chunk, in order, and
the reader thread emits a `DcdEvent` for each.  A chunk can hold more
than one, because the shortest default hold time (10 ms, or 480 samples at
48 kHz) is less than its 1024 samples.  Events from the same chunk carry
the same signal levels, which are those measured at the end of the
chunk.

### Detecting data

#### What is measured

Data has a clock and noise does not.  In every FSK modulation the
discriminator's output crosses zero where one tone gives way to the other,
and in a data signal those transitions are a whole number of bit periods
apart.  In noise they fall anywhere.  `Transitions`
(`timberwolf/modem/src/transitions.rs`) measures how well the last 16
transitions agree.  It takes the instant of each one, interpolated between
the two samples around it, as a fraction of a bit on a clock that runs
freely at the nominal bit rate, and treats that fraction as an angle.  The
length of the sum of the 16 unit vectors is 16 if the transitions agree
exactly and about 5 if they are random.

Rising and falling transitions are summed separately and the two lengths
are added.  When a radio's audio response makes one tone stronger than the
other, all rising transitions move one way and all falling ones the other.
In a single sum they would partly cancel, although each kind is as regular
as before.

Data is detected when the sum reaches 15, and is lost when it falls below 12
or when more than 16 bits pass without a transition.  AFSK never sends more
than seven bits of HDLC without one, so the second rule only takes effect
when the signal has given way to silence.  The scrambled bits of G3RUH
exceed 16 about once in 65,000, and then data is detected again before the
hold time ends.  The two limits differ so that a few
transitions disturbed by noise in the middle of a frame do not end the
detection.

The limits were chosen by simulating the AFSK and G3RUH receivers.  In a
day of simulated noise, white and colored, the AFSK measure never reached
15.  In white noise the highest value in a minute was about 12.8.  A
preamble of HDLC flags has two transitions in eight bits, so 16 of them take
some 60 bits, and data is detected 59 to 68 bits (49 to 57 ms) after an AFSK
1200 preamble starts if it is at least 4 dB above the noise that remains
under it.  The octets of an IL2P preamble and the contents of a frame have
more transitions, and take about 20 bits.  G3RUH has eight times as many
transitions in a second, and so more chances to be wrong: its measure
reached 15 about once in ten minutes of noise, which makes the channel busy
for the hold time of 10 ms.

#### Alternatives

*Decoding flags or frames* is what C2a.1 names.  But eight bits of noise form a
flag every few hundred bits on each path, so several flags in a row would be
needed, and a station that comes on the air during another's frame would
hear none until the frame ended.

*The phase of the bit clock's loop* is already computed, and transitions
near the middle of its bit would indicate data.  But the loop has to
converge first, and the loops that decode best converge slowly.  The
detector would then assert late, by an amount that depends on settings that
were chosen for decoding.  A free-running clock has nothing to converge.
It drifts against the sender's by a small part of a bit during the 60 bits
that the 16 transitions span, so their agreement is not affected.

*A second threshold on the level*, for a level that falls, would treat every
change in the receiver's noise as a station.

#### Where the state belongs

The transitions are found by `ClockRecovery`, which already looks for them
to steer its loop, so it has the `Transitions`.  AFSK 1200 and G3RUH 9600
both recover their clock with it, and any modulation that does so has the
detector too.  A `Receiver` says whether it `detects_data()`.

An AFSK receiver has several paths, and it asks only one of them, the same
one in every configuration (`afsk_carrier_path()`): the correlator one
symbol long with the magnitude detector, which is one of the ten that run by
default.  Asking them all would make noise pass for data more often and would
gain little.  If the channel's configuration names paths of its
own, this one runs beside them for carrier detect alone and decodes nothing,
because a correlator chosen for some other purpose may blur the transitions
too much to be measured.

The demod thread stores the answer in `data_detected` after each chunk, and
the reader reads the flags of all its demodulators before it meters the next
chunk.  `DcdTracker` still has one `bool` for each sample as its input and
knows nothing of where it came from.  The alternative was a second tracker
in each demod thread, with the results combined afterwards, but then hold
time, muting and the order of edges would each have had several owners.

The reader is ahead of the demodulators, so a detection counts from the next
chunk that the reader meters after the demodulator has finished the one with
the data.  With 1024 samples in a chunk that is up to 21 ms at 48 kHz when
the demodulator keeps up, and up to four chunks more if it has fallen behind
and its queue is full.  An AFSK 1200 station heard through an open squelch
therefore makes the channel busy 50 to 80 ms after its preamble starts.  An
energy detection has none of this delay.  `slot_time` is 100 ms by default,
which is longer.  With a slot shorter than about 80 ms, the channel can
still read clear in the slot after a station has begun to transmit.

After each chunk that was read while the tracker was muted, the demod thread
has its receiver forget the transitions it has recorded.  Such a chunk is
thus never reported as data, and the first transitions counted after the
transmission are those of another station.

#### What it covers

| Modulation | Busy because of data | Busy because of energy |
|---|---|---|
| AFSK 1200 | yes | yes |
| G3RUH 9600 | yes | yes |
| QPSK, O-QPSK and DSSS O-QPSK | no | yes |

The PSK receivers do not recover their clock from zero crossings, so they
have no `Transitions` and never report data.  On a channel that has only
those modulations the receiver's squelch must be closed, or carrier detect
will not hear other stations.

A closed squelch remains the better choice where the radio has one that
opens quickly, because energy is detected at once and also shows voice and
other signals that are not data.  A voice contact heard through an open
squelch is quieter than the noise and is not data, so it does not make the
channel busy.

A buzz whose harmonics lie in the AFSK passband and whose frequency divides
the bit rate, such as mains hum at 60 or 120 Hz, also has transitions a whole
number of bits apart.  If it is nearly free of noise it can be taken for data
although it is below the squelch threshold, and would then hold the channel
busy.

### Proto API

`WatchDcd` and `GetDcd` are RPCs of the `Modem` service in
`api/modem/proto/modem.proto`.  Both take a `DcdRequest` and report
the state as a `DcdEvent`.

**Semantics:**

- `DcdRequest.channel` is required.  An unknown channel returns
  `NOT_FOUND`.
- `WatchDcd` sends the current state as its first message and edges
  after that.  The server does not remove duplicates from the stream, so
  the client has to decide what to act on.
- `GetDcd` returns a single `DcdEvent` with the current state.
- The signal fields (`signal_rms`, `noise_rms`, `snr_db`) give the
  conditions at the moment of the transition (stream) or of the query
  (unary).
- The signal fields are `double`, to match `ChannelStats` and the
  internal `f64` representation.  (`SignalReport` uses `float`, but it
  describes a single frame, whereas a DCD event describes the channel,
  as `ChannelStats` does.)

### Service layer plumbing

`ChannelHandle` in `timberwolf/src/main.rs` holds the state that the
handlers share with the channel's threads.  For carrier detect it has
two fields:

- `dcd_active` is an atomic flag that the reader thread writes on every
  edge.  A handler can read it without using the broadcast channel, in
  the same way as `ptt_active`.
- `dcd_tx` is the sending half of a broadcast channel with capacity 64.
  It carries `modem_api::DcdEvent`, the type generated from the protobuf
  message, just as `frame_tx` carries `modem_api::Frame`.

**`GetDcd` handler:** takes the telemetry mutex for the signal levels,
reads `dcd_active`, and returns the two as a single `DcdEvent`.

**`WatchDcd` handler:** subscribes to `dcd_tx`, builds the initial event
in the same way as `GetDcd`, and returns a stream of the initial event
followed by the broadcast events.  In other respects it is written like
`ReceiveFrames`.

The handler subscribes before it reads the state so that no edge is
lost.  The reader thread stores the new state in `dcd_active` before it
sends the event, so an edge that comes while the stream is being set up
is in the initial event, in the subscription, or in both.  If it is in
both, the client sees the same state twice.  The server delivers both
events, and the client has to handle this.

## Testing

### Unit tests: `DcdTracker`

- **Assert edge:** feed `signal_present = true` → `Some(true)` on the
  first call, `None` on later calls while it is still true.
- **Deassert with hold:** feed `false` → `None` during hold period →
  `Some(false)` exactly when hold expires.
- **Hold reset:** feed `false` for part of the hold, then `true` → the
  hold resets, DCD stays active, and deassert never fires.
- **Rapid toggling:** alternating true/false faster than hold → asserts
  immediately, never deasserts.
- **Cold start:** the initial state is Active, and the hold time without a
  signal produces a deassert edge.
- **Hold time parameterization:** the timing is checked for different
  hold durations.
- **Repeated same-state edge delivered:** DCD is active, drops out
  briefly (deassert) and reasserts.  All three edges are delivered:
  assert, deassert, reassert.  The stream does not suppress the second
  assert.

### Integration tests: `SignalMeter` + `DcdTracker`

- **Tone onset:** silence → tone burst → assert edge within first chunk.
- **Tone offset:** sustained tone → silence → deassert after hold
  period.
- **Brief dropout:** tone with short silent gap (< hold) → no deassert.
- **Signal that does not decode:** noise well above the ambient level
  keeps the channel busy for as long as it lasts, and the channel is
  free soon after it stops.
- **Own transmission:** a receiver whose audio falls silent while the
  tracker is muted is not busy when its idle noise returns.
- **Cold start:** the channel becomes clear at the sample that ends the
  measurement of the ambient level and the hold time, in silence and in
  receiver noise.
- **Cold start in noise:** receiver noise that is there from the start does
  not make the channel busy beyond the first 250 ms.

- **Data below the squelch:** with silence as audio and data reported, the
  channel is busy until exactly the hold time after the data ends, and the
  noise floor does not move while data is reported.

### Tests of data detection

- **`Transitions`:** the sample at which data is detected and lost, for
  transitions placed by hand.
- **Receivers** (`timberwolf/modem/tests/data_detect.rs`): the number of
  bits within which AFSK, at two sample rates and with unequal tones, IL2P
  and G3RUH are detected after noise, that they stay detected until they
  end, and that a minute of noise and a steady tone are never data.
- **Channel** (`timberwolf/src/rx_thread/tests/data.rs`): the chunks during
  which the channel is busy for a frame below the noise of an open squelch,
  for a minute of noise, for a closed squelch, and for a tone and a voice
  above the noise floor.  Two tests run the reader and a demod thread
  together: one that a frame below the noise gives one assert and one
  deassert edge, and one that the channel's own transmission gives neither an
  edge nor a frame.
- **Own transmission** (`timberwolf/src/rx_thread/tests/keyed.rs`): the
  demodulators get silence for the chunks that were read while the radio was
  keyed, and a half-duplex channel reports the frame that answers its
  transmission but not the transmission, while a full-duplex channel reports
  both.

### Tests of a sound card that stops

- **`Deliveries`:** the stall is reported once, after more than
  `STALL_LIMIT` without samples; attempts come `REOPEN_PAUSE` apart; the
  card is given up only at the end of a pause and not before
  `REOPEN_LIMIT`.
- **Stall and recovery:** a clear channel reads busy from the stall until
  the reopened card has been silent for the hold time, and a carrier that
  is there when the card returns keeps it busy.
- **Exit:** a card that never returns ends the reader with an error that
  names it, 61 seconds after its last samples on the test's clock.
- **Reopening:** both streams are closed before the card is opened, and
  the TX thread plays through the new output.
- **Output:** a burst on a card that takes audio but plays none keeps the
  radio keyed for one second and is refused.  The next is refused without
  keying, and the one after the card is opened again is played.  An output
  that never plays is given up after a minute, while a card that plays too
  slowly is cut off at the transmission limit and stays open.

### System tests: gRPC streams

- **Initial state delivery:** connect to quiet channel → first message
  has `carrier_detected = false`.
- **Edge delivery:** inject DCD edge → client receives it.
- **Edge while the stream is set up:** an edge that comes after the
  subscription and before the state is read → the client receives it
  both as the initial state and as an edge.
- **`GetDcd` returns current state:** verify against `dcd_active`.
- **Unknown channel:** `NOT_FOUND` for a bogus channel ID.

### Fan-out tests

- **Reader distributes chunks:** multiple consumers receive identical
  audio data.
- **Demod threads decode frames:** end-to-end frame decode works through
  the fan-out path.
- **Signal telemetry written once:** the signal fields have a single
  writer to the telemetry mutex, so there is no last-writer-wins race.
