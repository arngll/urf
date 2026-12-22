# Streaming DCD (Data Carrier Detect) RPC

## Problem

Clients of timberwolf, the software modem, need carrier-detect status in
real time: packetd pauses its link timers while the channel is busy, and
monitoring clients show channel activity.  Channel access itself, that
is, carrier sense and p-persistence, belongs to the channel's TX thread
and not to a client ([channel-access](channel-access.md)).  The polled
`GetChannelStats` RPC is not enough for this, because its `occupancy`
metric is averaged over time.  Clients need an instantaneous,
edge-triggered DCD signal and a streaming interface for it.

There must also be one authoritative DCD state per channel, so the
signal level has to be measured once per channel and not once per
demodulator.

## Decision

A streaming `WatchDcd` RPC and a unary `GetDcd` RPC report carrier
detect.  Behind them, each channel has a single reader thread that runs
`SignalMeter` and `DcdTracker` once, then fans out audio chunks to
per-modulation demodulator threads.

## Design

### Channel-level audio reader with fan-out

#### One audio input per modulation, the alternative

```
channel "vhf0" with AFSK1200 + G3RUH9600:

  Thread A: open_input("hw:0") → SignalMeter → AFSK pipeline → frame_tx
  Thread B: open_input("hw:0") → SignalMeter → G3RUH pipeline → frame_tx
```

If each modulation thread opened the audio device itself and ran its own
`SignalMeter`, the measurement would be redundant, and each thread would
overwrite the shared `ChannelTelemetry` in a last-writer-wins race.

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
- On a DCD edge, stores to the `dcd_active` AtomicBool and sends on
  `dcd_tx`.  As with `frame_tx`, an error from `dcd_tx.send()` means
  that there are no active subscribers and is silently ignored.
- Distributes audio chunks to N demod threads via bounded channels.

**Audio format:** The reader opens the device with the widest channel
count required by any modulation on the channel, which it learns from
the config at construction, and the buffer is always interleaved at that
width.  Mono modulations read channel 0 from the interleaved buffer.
Stereo (PSK direct-baseband I/Q) reads both.  Each demod thread receives
the channel count at construction so that it can index the buffer
correctly.

**Fan-out channel:** `crossbeam_channel::bounded<Arc<[f32]>>`, bounded
to ~4 chunks for backpressure.  `Arc<[f32]>` avoids copying the audio
buffer per subscriber.

**Demod threads** receive audio chunks from the reader and run only
pipeline → L2 decode → frame emit.  They have no `SignalMeter` and do
not take the telemetry mutex for signal levels.  A demod thread runs
until the reader is gone, not until the shutdown flag is set.  At
shutdown the reader stops and drops its senders, and each demod thread
finishes the chunks it was sent, so none is lost.  The loom model
`every_chunk_read_reaches_every_demodulator_once_in_order` checks this.

For each channel, `main.rs` calls `backend.open_input()` once, with the
widest channel count, and spawns one reader thread and one demod thread
per modulation.

### DCD state machine

#### `DcdTracker`

`DcdTracker` is a pure state machine in its own module,
`timberwolf/src/dcd.rs`.  It does not depend on signal processing or
`SignalMeter`: its input is a `bool`, and it tracks edges with a hold
time.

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
  continuously below threshold for `hold_samples`.  If the signal
  reasserts during the hold period, the timer resets and DCD stays
  active.
- **Hold time default:** the duration of the shortest valid frame, which
  follows from the baud rate.  AFSK 1200: ~50ms.  G3RUH 9600: ~10ms.
  The KDL config can override it.

**What carrier detect means.**  "CD means someone else is transmitting,
or the RF channel is otherwise busy."  DCD therefore says that others
have the channel busy: there is energy above the ambient level, whether
or not it decodes.  The channel's own transmission never counts, because
it mutes the tracker.

This is wider than AX.25 2.2's C2a.1 and Dire Wolf, where busy means
that HDLC data is detected.  Dire Wolf's `dcd_change` and
`hdlc_rec_data_detect_any` (hdlc_rec.c:764, 825) set it from the PLL's
run of on-time transitions (`pll_dcd_signal_transition2`,
fsk_demod_state.h:515, with `DCD_THRESH_ON` 30 of 32).  A carrier that
is not packet therefore leaves the channel free there and busy here.

The squelch compares the envelope with the noise floor.  From a cold
start the meter measures the ambient level for 100 ms before it judges
anything against it, so receiver noise present at start does not make
the channel busy.  After that the floor falls toward a quieter envelope
within half a second, and rises toward a louder one over some fifty
seconds.  It does not rise under a busy channel until the signal has
lasted 60 seconds, so a transmission or a voice contact of up to a
minute holds the channel busy until it ends.  A lasting rise in the
receiver's noise is eventually taken for the new ambient level, and does
not keep the transmitter off for good.  The envelope releases with a 10
ms time constant, so the channel is free within about 0.2 s of a signal
stopping, hold time included.

**Rationale for zero-latency assert:** Missing a real carrier is worse
than hallucinating a brief one, because a false DCD assertion costs one
deferred TX slot and a missed carrier causes a collision.  LTE LAA
Listen-Before-Talk and 802.11 CCA energy detection take the same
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
sample.  `hold_remaining` counts down in samples, so the precision of
the hold time is one sample.

**Integration with `SignalMeter`:** `SignalMeter::process_with_dcd()`
(`timberwolf/src/signal_meter.rs`) runs the meter over a chunk and feeds
each sample's squelch decision, `signal_present`, to `dcd.update()`.  It
returns the first DCD edge in the chunk, if any, and the reader thread
uses that to decide whether to emit a `DcdEvent`.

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
  after that.  The server does not deduplicate the stream, so the
  consumer decides what to act on.
- `GetDcd` returns a single `DcdEvent` with the current state.
- The signal fields (`signal_rms`, `noise_rms`, `snr_db`) give the
  conditions at the moment of the transition (stream) or at query time
  (unary).
- The signal fields are `double`, as in `ChannelStats` and in the
  internal `f64` representation.  (`SignalReport` uses `float` for
  per-frame data; DCD events are channel-level like `ChannelStats`.)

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

- The reader thread writes `dcd_active` on every edge.  `GetDcd` reads
  it without touching the broadcast channel or the telemetry mutex, as
  is done for `ptt_active`.
- `dcd_tx` is per-channel, with capacity 64.  It carries
  `modem_api::DcdEvent`, the protobuf-generated type, as `frame_tx`
  carries `modem_api::Frame`.

**`WatchDcd` handler:** builds the initial event from `dcd_active` and a
telemetry snapshot, subscribes to `dcd_tx`, and puts the initial event
before the broadcast stream.  Otherwise it is written as `ReceiveFrames`
is.

**Snapshot-subscribe race:** An edge could fire between the initial
snapshot and the subscribe call.  At worst the client sees the initial
state followed by a duplicate edge to the same state.  The server
delivers both, and the consumer has to handle this.

**Edge between snapshot and subscribe:** An edge can also be lost.  If
the client snapshots `true`, a `false` edge fires during subscription
setup, and then a `true` edge fires, the client sees `[true, true]`.
This is acceptable because the client converges on the correct state at
the next edge.  The alternative, locking the broadcast channel during
the snapshot, adds contention on the hot path for a vanishingly rare
race.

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
- **Hold time parameterization:** different hold durations, verify
  timing.
- **Repeated same-state edge delivered:** DCD is active, drops out
  briefly (deassert) and reasserts.  All three edges are delivered:
  assert, deassert, reassert.  The stream does not suppress the second
  assert.
- **Snapshot-subscribe race duplicate delivered:** send a synthetic
  `true` edge after constructing a `true` initial event.  Both events
  arrive, because the stream layer does not filter.
- **Lost edge between snapshot and subscribe:** snapshot `true`, then
  inject `false` and `true` edges during subscription setup.  The client
  sees `[true, true]`, having lost the `false`, and converges on the
  correct state at the next real edge.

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

| File | Change |
|------|--------|
| `proto/modem.proto` | Add `DcdRequest`, `DcdEvent`, `WatchDcd`, `GetDcd`; add `bool dcd_active = 15` to `ChannelStats` |
| `src/dcd.rs` | New module: `DcdTracker` type |
| `src/signal_meter.rs` | Add `process_with_dcd()` method |
| `src/main.rs` | Add `dcd_active`, `dcd_tx` to `ChannelHandle`; restructure channel spawn to reader + demod threads |
| `src/processing.rs` | Split into reader thread (audio + meter + DCD) and demod threads (pipeline + L2 only) |
| `src/service.rs` | Add `WatchDcd` and `GetDcd` handlers; update `build_channel_stats` to populate `dcd_active` |
| `src/telemetry.rs` | No structural change; signal fields now written by reader only |
| `Cargo.toml` | Add `crossbeam-channel` dependency |

**Deferred:** Optional `dcd_hold_ms` field in KDL channel config.
Currently derived from the fastest baud rate on the channel.  Config
override to be added when an operator needs non-default hold times.
