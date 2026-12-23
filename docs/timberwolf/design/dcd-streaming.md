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

## Decision

Carrier detect is reported by a streaming `WatchDcd` RPC and a unary
`GetDcd` RPC.  To support them, each channel has a single reader thread
that runs `SignalMeter` and `DcdTracker` once, and then passes each
chunk of audio to a demodulator thread for each modulation.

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
       └──────────► G3RUH demod thread       │ snapshot via telemetry mutex
                                             ▼
                                        dcd_tx / dcd_active
```

**Reader thread responsibilities:**

- Owns the single `open_input()` handle for the channel.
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

**Fan-out channel:** This is a `crossbeam_channel::bounded<Arc<[f32]>>`
that holds ~4 chunks, which provides backpressure.  Because the chunks
are `Arc<[f32]>`, the audio is not copied for each subscriber.

**Demod threads** receive audio chunks from the reader and only run the
pipeline, decode L2 and emit frames.  They have no `SignalMeter`, and do
not take the telemetry mutex for signal levels.  At shutdown the reader
stops and drops its senders.  A demod thread does not watch the shutdown
flag itself, but runs until the reader is gone, so it finishes the
chunks it was sent and none is lost.  The loom model
`every_chunk_read_reaches_every_demodulator_once_in_order` checks this.

For each channel, `main.rs` calls `backend.open_input()` once, with the
widest channel count, and spawns one reader thread and one demod thread
per modulation.

### DCD state machine

#### `DcdTracker`

`DcdTracker` is a pure state machine in its own module,
`timberwolf/src/dcd.rs`.  It does not depend on signal processing or on
`SignalMeter`.  Its input is a `bool`, and it turns changes of that
input into edges, with a hold time.

**State model:**

```
         envelope > threshold
              (immediate)
    Idle ──────────────────────► Active
     ▲                              │
     │    envelope < threshold      │
     │    AND hold_time expired     │
     └──────────────────────────────┘
```

- **Assert (Idle → Active):** immediate, on the first sample where
  `envelope > noise_floor * squelch_ratio`, with zero added latency.
- **Deassert (Active → Idle):** only after the signal has been
  continuously below the threshold for `hold_samples`.  If the signal
  returns during the hold period, the timer is reset and DCD stays
  active.
- **Hold time default:** the duration of the shortest valid frame, which
  follows from the baud rate.  For AFSK 1200 it is ~50ms, and for G3RUH
  9600 ~10ms.  The KDL config can override it.

**What carrier detect means.**  "CD means someone else is transmitting,
or the RF channel is otherwise busy."  DCD is therefore asserted
whenever there is energy above the ambient level, whether or not it can
be decoded.  The channel's own transmission never counts, because the
tracker is muted while it lasts.

This definition is wider than that of C2a.1 in AX.25 2.2 and of Dire
Wolf, where busy means that HDLC data is being detected.  In Dire Wolf,
`dcd_change` and `hdlc_rec_data_detect_any` (hdlc_rec.c:764, 825) are
driven by the PLL, when enough of its recent transitions were on time
(`pll_dcd_signal_transition2`, fsk_demod_state.h:515, with
`DCD_THRESH_ON` 30 of 32).  A carrier that is not packet therefore
leaves the channel free in Dire Wolf and makes it busy here.

The squelch compares the envelope with an estimate of the noise floor.
After a cold start, the meter measures the ambient level for 100 ms
before it compares anything with it, so that receiver noise present at
startup does not make the channel busy.

From then on the floor falls toward a quieter envelope within half a
second, and rises toward a louder one over some fifty seconds.  While
the channel is busy the floor does not rise until the signal has lasted
60 seconds, so a transmission or a voice contact of up to a minute keeps
the channel busy until it ends.  If the receiver's noise rises and stays
higher, the new level is eventually taken as the ambient level, and the
transmitter is not blocked forever.  The envelope releases with a 10 ms
time constant, so the channel is free within about 0.2 s after a signal
stops, including the hold time.

**Rationale for zero-latency assert:** Missing a real carrier is worse
than briefly detecting one that is not there.  A false assertion delays
a transmission by one slot, whereas a missed carrier causes a collision.
LTE LAA Listen-Before-Talk and 802.11 CCA energy detection take the same
approach.

**Interface:**

```rust
pub struct DcdTracker {
    active: bool,
    hold_remaining: usize,  // samples remaining in hold period
    hold_samples: usize,    // total hold period in samples
}

impl DcdTracker {
    pub fn new(hold_time_ms: f64, sample_rate: f32) -> Self;

    /// Feed the current squelch decision.  Returns Some(true) on assert
    /// edge, Some(false) on deassert edge, None if no change.
    pub fn update(&mut self, signal_present: bool) -> Option<bool>;

    /// Current DCD state.
    pub fn is_active(&self) -> bool;
}
```

**Calling convention:** `DcdTracker::update()` is called once per audio
sample.  `hold_remaining` is counted in samples, so the hold time is
accurate to one sample.

**Integration with `SignalMeter`:** `SignalMeter::process_with_dcd()`
(`timberwolf/src/signal_meter.rs`) runs the meter over a chunk and
passes the squelch decision for each sample, `signal_present`, to
`dcd.update()`.  It returns every DCD edge in the chunk, in order, and
the reader thread emits a `DcdEvent` for each.  A chunk can hold more
than one, because the shortest default hold time (10 ms, or 480 samples at 48
kHz) is less than its 1024 samples.  Events from the same chunk carry
the same signal levels, which are those measured at the end of the
chunk.

### Proto API

There are two RPCs in `service Modem`:

```protobuf
// Subscribe to real-time carrier-detect state changes on a channel.
// First message is always the current state; subsequent messages are edges.
rpc WatchDcd (DcdRequest) returns (stream DcdEvent);

// Query current carrier-detect state (point-in-time snapshot).
rpc GetDcd (DcdRequest) returns (DcdEvent);
```

Messages:

```protobuf
message DcdRequest {
  // Channel ID.  Required — DCD is per-channel.
  string channel = 1;
}

message DcdEvent {
  string channel = 1;
  bool carrier_detected = 2;
  double signal_rms = 3;   // matches ChannelStats (f64 internally)
  double noise_rms = 4;
  double snr_db = 5;
  int64 timestamp_ns = 6;
}
```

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

**`ChannelHandle`:**

```rust
pub struct ChannelHandle {
    pub config: config::ChannelConfig,
    pub telemetry: Arc<Mutex<ChannelTelemetry>>,
    pub ptt_active: Arc<AtomicBool>,
    pub dcd_active: Arc<AtomicBool>,          // for GetDcd fast path
    pub dcd_tx: broadcast::Sender<proto::DcdEvent>,  // for WatchDcd
    pub tx_sender: std::sync::mpsc::Sender<tx::TxRequest>,
}
```

- The reader thread writes `dcd_active` on every edge.  `GetDcd` can
  then read it without touching the broadcast channel or the telemetry
  mutex, in the same way as `ptt_active`.
- `dcd_tx` is per-channel, with capacity 64.  It carries the
  protobuf-generated type `modem_api::DcdEvent`, just as `frame_tx`
  carries `modem_api::Frame`.

**`WatchDcd` handler:** builds the initial event from `dcd_active` and a
telemetry snapshot, subscribes to `dcd_tx`, and returns a stream of the
initial event followed by the broadcast events.  In other respects it is
written like `ReceiveFrames`.

**Snapshot-subscribe race:** An edge could occur between the initial
snapshot and the subscribe call.  At worst the client sees the initial
state followed by a duplicate edge to the same state.  The server
delivers both, and the client has to handle this.

**Edge between snapshot and subscribe:** An edge can also be lost.  If
the snapshot is `true`, and then a `false` edge and a `true` edge occur
while the subscription is being set up, the client sees `[true, true]`.
This is acceptable, because the client has the correct state again at
the next edge.  The alternative is to lock the broadcast channel during
the snapshot, which would add contention on the hot path to prevent a
very rare race.

**`GetDcd` handler:** reads the `dcd_active` AtomicBool, takes a
telemetry snapshot, and returns a single `DcdEvent`.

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
- **Cold start:** the initial state is Idle, and the first `true`
  produces an assert edge.
- **Hold time parameterization:** the timing is checked for different
  hold durations.
- **Repeated same-state edge delivered:** DCD is active, drops out
  briefly (deassert) and reasserts.  All three edges are delivered:
  assert, deassert, reassert.  The stream does not suppress the second
  assert.
- **Snapshot-subscribe race duplicate delivered:** send a synthetic
  `true` edge after constructing a `true` initial event.  Both events
  arrive, because the stream layer does not filter.
- **Lost edge between snapshot and subscribe:** take a snapshot of
  `true`, then inject `false` and `true` edges during subscription
  setup.  The client sees `[true, true]` without the `false`, and has
  the correct state again at the next real edge.

### Integration tests: `SignalMeter` + `DcdTracker`

- **Tone onset:** silence → tone burst → assert edge within first chunk.
- **Tone offset:** sustained tone → silence → deassert after hold
  period.
- **Brief dropout:** tone with short silent gap (< hold) → no deassert.
- **Weak signal at threshold:** signal near threshold → deterministic,
  no flapping.

### System tests: gRPC streams

- **Initial state delivery:** connect to quiet channel → first message
  has `carrier_detected = false`.
- **Edge delivery:** inject DCD edge → client receives it.
- **`GetDcd` returns current state:** verify against `dcd_active`.
- **Unknown channel:** `NOT_FOUND` for a bogus channel ID.
- **Late subscriber:** DCD asserts, then client connects → first message
  reflects current (active) state.

### Fan-out tests

- **Reader distributes chunks:** multiple consumers receive identical
  audio data.
- **Demod threads decode frames:** end-to-end frame decode works through
  the fan-out path.
- **Signal telemetry written once:** the signal fields have a single
  writer to the telemetry mutex, so there is no last-writer-wins race.

## Files affected

| File | Contents |
|------|--------|
| `proto/modem/proto/modem.proto` | `DcdRequest`, `DcdEvent`, `WatchDcd` and `GetDcd`, and `bool dcd_active = 15` in `ChannelStats` |
| `src/dcd.rs` | The `DcdTracker` type |
| `src/signal_meter.rs` | The `process_with_dcd()` method |
| `src/main.rs` | `dcd_active` and `dcd_tx` in `ChannelHandle`; spawns the reader and demod threads of each channel |
| `src/rx_thread.rs` | The reader thread (audio + meter + DCD) and the demod threads (pipeline + L2 only) |
| `src/service.rs` | The `WatchDcd` and `GetDcd` handlers; `build_channel_stats` populates `dcd_active` |
| `src/telemetry.rs` | The signal fields, which only the reader writes |
| `Cargo.toml` | The `crossbeam-channel` dependency |

**Deferred:** Optional `dcd_hold_ms` field in KDL channel config.
Currently derived from the fastest baud rate on the channel.  Config
override to be added when an operator needs non-default hold times.
