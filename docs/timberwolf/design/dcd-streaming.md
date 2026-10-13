# Streaming DCD (Data Carrier Detect) RPC

## Problem

Upstream link-layer state machines need real-time carrier-detect status:
packetd pauses its link timers while the channel is busy, and monitoring
clients show channel activity.  Channel access itself, carrier sense
and p-persistence, belongs to the channel's TX thread, not upstream
([channel-access](channel-access.md)).  Today the only
signal-environment data available is the polled `GetChannelStats` RPC,
which returns a time-averaged `occupancy` metric.  There is no
instantaneous, edge-triggered DCD signal, and no streaming interface for
it.

Additionally, the current architecture runs a separate `SignalMeter` per
modulation thread, each independently opening the same audio device.
Signal-level measurement is a channel-level concern — running it per
demodulator is redundant, produces last-writer-wins races on the shared
telemetry mutex, and makes it impossible to produce a single authoritative
DCD state per channel.

## Decision

Add a streaming `WatchDcd` RPC and a unary `GetDcd` RPC.  As a
prerequisite, restructure audio input so each channel has a single reader
thread that runs `SignalMeter` and `DcdTracker` once, then fans out audio
chunks to per-modulation demodulator threads.

## Design

### Phase 1: Channel-level audio reader with fan-out

#### Current architecture

```
channel "vhf0" with AFSK1200 + G3RUH9600:

  Thread A: open_input("hw:0") → SignalMeter → AFSK pipeline → frame_tx
  Thread B: open_input("hw:0") → SignalMeter → G3RUH pipeline → frame_tx
```

Each modulation thread independently opens the audio device, runs its own
`SignalMeter`, and overwrites the shared `ChannelTelemetry` under a mutex
in a last-writer-wins race.

#### New architecture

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
- Runs `SignalMeter::process_with_dcd()` (see Phase 2) which drives
  `DcdTracker` internally, per-sample.
- Writes signal snapshot to `ChannelTelemetry` (once, no race).
- On DCD edge: stores to `dcd_active` AtomicBool, sends on `dcd_tx`.
  As with `frame_tx`, `dcd_tx.send()` errors (no active subscribers)
  are silently ignored.
- Distributes audio chunks to N demod threads via bounded channels.

**Audio format:** The reader opens the widest channel count required by
any modulation on the channel (inspected from config at construction).
Mono modulations read channel 0 from the interleaved buffer; stereo
(PSK direct-baseband I/Q) reads both.  Each demod thread receives the
channel count at construction so it can index the interleaved buffer
correctly.

**Fan-out channel:** `crossbeam::channel::bounded<Arc<[f32]>>`, bounded
to ~4 chunks for backpressure.  `Arc<[f32]>` avoids copying the audio
buffer per subscriber.  The buffer is always interleaved at the widest
format required by any modulation on the channel.

**Demod threads become simpler:** receive audio chunks from the reader,
run only pipeline → L2 decode → frame emit.  No `SignalMeter`, no
telemetry mutex access for signal levels.  A demod thread runs until
the reader is gone, not until the shutdown flag: at shutdown the
reader stops and drops its senders, and each demod thread finishes
the chunks it was sent, so none is lost (the loom model
`every_chunk_read_reaches_every_demodulator_once_in_order`).

**`main.rs` spawn loop transformation:** The current loop at
`main.rs:242` iterates `ch.modulations`, calling `backend.open_input()`
and spawning a thread per modulation.  This becomes: one
`backend.open_input()` per channel (with the widest channel count),
one reader thread spawned per channel, and N demod threads spawned per
modulation within that channel — each receiving audio from the reader's
fan-out channel instead of owning an `AudioInput`.

### Phase 2: DCD state machine

#### `DcdTracker`

A pure state machine in its own module, `src/dcd.rs`.  It has no
dependency on signal processing or `SignalMeter` — it takes a `bool`
input and tracks edges with hold-time logic.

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

- **Assert (Idle → Active):** immediate on first sample where
  `envelope > noise_floor * squelch_ratio`.  Zero added latency.
- **Deassert (Active → Idle):** only after signal has been continuously
  below threshold for `hold_samples`.  If signal reasserts during the
  hold period, the timer resets and DCD stays active.
- **Hold time default:** derived from baud rate — duration of the
  shortest valid frame.  AFSK 1200: ~50ms.  G3RUH 9600: ~10ms.
  Overridable in KDL config.

**What carrier detect means.** Dan's ruling (timberwolf-z1r.46): "CD
means someone else is transmitting, or the RF channel is otherwise
busy."  DCD is therefore channel-busy from others: energy above the
ambient level whether or not it decodes, and never the channel's own
transmission, which mutes the tracker (timberwolf-z1r.47).  This is
wider than AX.25 2.2's C2a.1 and Dire Wolf, where busy is HDLC data
detect: `dcd_change` and `hdlc_rec_data_detect_any` (hdlc_rec.c:764,
825) set it from the PLL's run of on-time transitions
(`pll_dcd_signal_transition2`, fsk_demod_state.h:515, with
`DCD_THRESH_ON` 30 of 32), so a carrier that is not packet leaves the
channel free there and busy here.

The squelch compares the envelope with the noise floor.  From a cold
start the meter measures the ambient level for 100 ms before it judges
anything against it, so receiver noise present at start is not a busy
channel.  The floor then falls toward a quieter envelope within half a
second and rises toward a louder one over some fifty seconds, but it
does not rise under a busy channel until the signal has lasted 60
seconds: a transmission or a voice contact of up to a minute holds
the channel busy until it ends, while a lasting rise in the receiver's
noise is eventually taken for the new ambient level instead of keeping
the transmitter off for good.  The envelope releases with a 10 ms time
constant, so the channel is free within about 0.2 s of a signal
stopping, hold time included.

**Rationale for zero-latency assert:** Missing a real carrier is worse
than hallucinating a brief one.  A false DCD assertion costs one deferred
TX slot; a missed carrier causes a collision.  This follows the approach
used by LTE LAA Listen-Before-Talk and 802.11 CCA energy detection.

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

**Calling convention:** `DcdTracker::update()` is called once per
audio sample.  `hold_remaining` counts down in samples, so hold time
precision matches the sample rate.

**Integration with `SignalMeter`:** `SignalMeter::process()` currently
computes `signal_present` per sample as a local `f64` (1.0 or 0.0) at
line 83 of `signal_meter.rs`, but does not expose it.  A new method
`SignalMeter::process_with_dcd(&mut self, samples: &[f32], dcd: &mut DcdTracker) -> Option<bool>`
drives the existing per-sample loop and additionally feeds each sample's
squelch decision to `dcd.update()`.  Returns the first DCD edge in the
chunk (if any).  The reader thread uses the return value to decide
whether to emit a `DcdEvent`.

### Phase 3: Proto API

Two new RPCs in `service Modem`:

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

- `DcdRequest.channel` is required.  Unknown channel returns `NOT_FOUND`.
- `WatchDcd`: first message is current state; subsequent messages are
  edges.  The stream is a faithful log — no server-side deduplication.
  Consumer-side policy decides what to act on.
- `GetDcd`: returns a single `DcdEvent` reflecting the current state.
- Signal fields (`signal_rms`, `noise_rms`, `snr_db`) reflect conditions
  at the moment of the transition (stream) or query time (unary).
- Signal fields are `double` matching `ChannelStats` convention and
  the internal `f64` representation.  (`SignalReport` uses `float` for
  per-frame data; DCD events are channel-level like `ChannelStats`.)

### Phase 4: Service layer plumbing

**New fields in `ChannelHandle`:**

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

- `dcd_active`: written by reader thread on every edge.  Read by
  `GetDcd` without touching broadcast or telemetry mutex.  Mirrors
  existing `ptt_active` pattern.
- `dcd_tx`: per-channel, capacity 64.  Carries `proto::DcdEvent`
  (the protobuf-generated type), matching the existing pattern where
  `frame_tx` carries `proto::Frame`.

**`WatchDcd` handler:** Synthesizes initial event from `dcd_active` +
telemetry snapshot, subscribes to `dcd_tx`, chains initial event before
the broadcast stream.  Follows the `ReceiveFrames` pattern exactly.

**Snapshot-subscribe race:** An edge could fire between the initial
snapshot and the subscribe call.  Worst case: client sees the initial
state followed by a duplicate edge to the same state.  The stream
delivers both — no server-side suppression.  Consumer handles this.

**Edge between snapshot and subscribe:** A more subtle case: client
snapshots `true`, a `false` edge fires during subscription setup, then
a `true` edge fires.  Client sees `[true, true]` — the `false` is
lost.  This is acceptable because the client converges on the correct
state at the next edge.  The alternative (locking the broadcast channel
during snapshot) adds contention on the hot path for a vanishingly rare
race.

**`GetDcd` handler:** Reads `dcd_active` AtomicBool, takes a telemetry
snapshot, returns a single `DcdEvent`.

## Testing

### Unit tests: `DcdTracker`

- **Assert edge:** feed `signal_present = true` → `Some(true)` on first
  call, `None` on subsequent while still true.
- **Deassert with hold:** feed `false` → `None` during hold period →
  `Some(false)` exactly when hold expires.
- **Hold reset:** feed false for partial hold, then true → hold resets,
  DCD stays active.  Deassert never fires.
- **Rapid toggling:** alternating true/false faster than hold → asserts
  immediately, never deasserts.
- **Cold start:** initial state is Idle, first true produces assert edge.
- **Hold time parameterization:** different hold durations, verify timing.
- **Repeated same-state edge delivered:** DCD active, brief dropout
  (deassert) and reassert.  All three edges delivered: assert, deassert,
  reassert.  Stream does not suppress the second assert.
- **Snapshot-subscribe race duplicate delivered:** synthetically send a
  `true` edge after constructing a `true` initial event.  Both events
  arrive — stream layer does not filter.
- **Lost edge between snapshot and subscribe:** snapshot `true`, inject
  `false` then `true` edges during subscription setup.  Client sees
  `[true, true]` — the `false` is lost.  Verify client converges on
  correct state at next real edge.

### Integration tests: `SignalMeter` + `DcdTracker`

- **Tone onset:** silence → tone burst → assert edge within first chunk.
- **Tone offset:** sustained tone → silence → deassert after hold period.
- **Brief dropout:** tone with short silent gap (< hold) → no deassert.
- **Weak signal at threshold:** signal near threshold → deterministic,
  no flapping.

### System tests: gRPC streams

- **Initial state delivery:** connect to quiet channel → first message
  has `carrier_detected = false`.
- **Edge delivery:** inject DCD edge → client receives it.
- **`GetDcd` returns current state:** verify against `dcd_active`.
- **Unknown channel:** `NOT_FOUND` for bogus channel ID.
- **Late subscriber:** DCD asserts, then client connects → first message
  reflects current (active) state.

### Phase 1 (fan-out) tests

- **Reader distributes chunks:** multiple consumers receive identical
  audio data.
- **Demod threads still decode frames:** end-to-end frame decode works
  through the new fan-out path.
- **Signal telemetry written once:** verify no last-writer-wins race
  (single writer to telemetry mutex for signal fields).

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
