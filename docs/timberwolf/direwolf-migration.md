# Packet Radio Modem RPC Daemon — Implementation Plan
## For Claude Code

---

## Project Overview

Build a Rust daemon (`timberwolf`) that:
1. Reads audio from hardware via `cpal`
2. Demodulates AX.25 packet frames (AFSK 1200, G3RUH 9600, with IL2P support)
3. Exposes decoded frames and metadata via a clean gRPC streaming interface
4. Accepts gRPC calls to transmit frames
5. Handles PTT (push-to-talk) keying

No KISS. No AGWPE. No APRS logic. No digipeating. Pure modem + RPC.

---

## Workspace Layout

```
timberwolf/
├── Cargo.toml          # workspace + binary
├── build.rs            # tonic-build compiles modem.proto
├── src/main.rs         # daemon
├── proto/modem.proto
├── modem/              # DSP only: audio samples ↔ bit stream (no_std, no alloc)
├── audio/              # cpal audio I/O, composes modem + l2
└── CLAUDE.md

# l2 is a separate crate (potentially separate repo/crates.io).
# Owns all framing: HDLC, FCS, IL2P, extensible for ARNGLL etc.
# Referenced as a dependency, not a workspace member.

# Crate names are twmodem, twaudio, etc. In the daemon, use:
#   mod tw {
#       pub(crate) use twmodem as modem;
#       pub(crate) use twaudio as audio;
#   }
# Then refer to tw::modem, tw::audio throughout.
```

---

## CLAUDE.md (place in repo root)

```markdown
# Claude Code Instructions

## Build
cargo build --workspace

## Test
cargo test --workspace
Run modem tests especially after any DSP changes.

## Lint
cargo clippy --workspace -- -D warnings
cargo fmt --check

## Key invariants — never break these
- modem is pure DSP (audio samples ↔ bit stream) — no framing, no protocol logic
- modem must remain no_std, no alloc (no Vec, no String — use fixed-capacity buffers and &[u8])
- Framing (HDLC, FCS, IL2P) lives in a separate l2 crate (external dependency, not workspace member)
- All DSP math uses f32 unless a specific function documents why f64 is required
- OPEN QUESTION: DSP code placement — std float ops use hardware FPU/SIMD on modern targets,
  while no_std requires libm (software fallback). Consider: separate DSP crate (std) vs framing
  crate (no_std), or feature-gate std in modem. Decision deferred until Phase 2.
- Framing and Modulation enums are non-exhaustive (#[non_exhaustive]) — always match with a wildcard arm
- Frame payloads are opaque bytes — the modem/l2 layer does not parse frame contents
- The gRPC service never panics — all errors become Status::internal(...)
- PTT must always be released: use a Drop guard, never release PTT in non-Drop code
- Demodulators are run concurrently per channel — never serialize them
```

---

## Phase 1: Workspace Skeleton + Proto Definition

### Tasks
1. Initialize Cargo workspace: root binary (src/main.rs) + two library crates (modem, audio)
2. Write `proto/modem.proto` (see below)
3. Configure root `build.rs` with `tonic-build` to compile modem.proto
4. Confirm `cargo build --workspace` succeeds with no logic yet
5. Set up l2 crate (separate repo or path dependency) with HDLC, FCS stubs

### `proto/modem.proto`

```protobuf
syntax = "proto3";
package modem;

service Modem {
  // Server-streams decoded frames to the caller as they arrive
  rpc ReceiveFrames (ReceiveRequest) returns (stream ReceivedFrame);

  // Client sends a single frame for transmission; server acks
  rpc TransmitFrame (TransmitRequest) returns (TransmitAck);

  // List available audio interfaces and channels
  rpc ListInterfaces (ListInterfacesRequest) returns (ListInterfacesResponse);
}

message ReceiveRequest {
  // Empty — receives all frames. Future: filter by interface.
}

message ReceivedFrame {
  string    interface_id  = 1;  // e.g. "hw:0,0" or "default"
  int32     channel       = 2;  // modem channel index
  Framing   framing       = 3;  // how the bits were framed (HDLC, 802.15.4, IL2P, ...)
  Modulation modulation   = 4;
  bytes     payload       = 5;  // opaque frame bytes as delivered by L2
  float     signal_level  = 6;  // normalized 0.0–1.0, best effort
  int64     timestamp_ns  = 7;  // monotonic ns since daemon start
}

message TransmitRequest {
  string    interface_id  = 1;
  int32     channel       = 2;
  Framing   framing       = 3;
  Modulation modulation   = 4;
  bytes     payload       = 5;  // opaque frame bytes; L2 handles framing/FCS
}

message TransmitAck {
  bool accepted = 1;
  string error  = 2;
}

message ListInterfacesRequest {}

message ListInterfacesResponse {
  repeated InterfaceInfo interfaces = 1;
}

message InterfaceInfo {
  string interface_id  = 1;
  string display_name  = 2;
  int32  channel_count = 3;
}

enum Framing {
  FRAMING_UNKNOWN     = 0;
  FRAMING_HDLC        = 1;  // standard AX.25 HDLC
  FRAMING_IEEE802154  = 2;  // length-delimited, 802.15.4 style
  FRAMING_IL2P        = 3;  // IL2P Reed-Solomon coded
}

enum Modulation {
  MODULATION_UNKNOWN  = 0;
  MODULATION_AFSK1200 = 1;
  MODULATION_G3RUH9600 = 2;
}
```

### Proto Build Dependencies

tonic-build runs from the workspace root's build.rs. The generated code
is included in src/proto.rs via `tonic::include_proto!("modem")`.

```toml
# Root Cargo.toml
[dependencies]
tonic = "0.12"
prost = "0.13"

[build-dependencies]
tonic-build = "0.12"
```

---

## Phase 2: `modem` — AFSK 1200 Demodulator

This is the most important and most subtle crate. Get this right before anything else.

### Module Layout

```
modem/src/
├── lib.rs
├── nrzi.rs           # NRZI encoder/decoder
├── afsk/
│   mod.rs            # public API: Afsk1200Demodulator (samples → bits)
│   bandpass.rs       # IIR bandpass filters for mark/space
│   discriminator.rs  # frequency discriminator
│   clock_recovery.rs # DPLL
└── g3ruh/
    mod.rs            # stub for Phase 3

l2/src/
├── lib.rs
├── frame.rs          # Frame, FrameData, Modulation types
├── fcs.rs            # CRC-16-CCITT (0x8408 poly, reflected)
├── hdlc.rs           # HDLC bit stuffer/destuffer, flag detect, FCS check
└── trait.rs          # L2Protocol trait for pluggable framing
```

### Frame interface

The l2 crate does NOT classify frame types (UI, I, S, etc.) — that is
application-layer protocol parsing and belongs above L2. The l2 crate's job is:
consume a bit stream, assemble bytes, validate integrity, emit raw frame bytes.

Frame decoders take a caller-provided `&mut [u8]` buffer and return
`Result<Option<Bytes>, Error>` — `Ok(Some(bytes))` when a complete,
validated frame is ready. The caller owns the buffer and decides its size.
`Bytes` (from the `bytes` crate) enables zero-copy sharing across channels
in the fan-out architecture. Default max buffer: 4 KiB.

The modem crate defines modulation types:

```rust
// In the modem crate:
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Modulation {
    Afsk1200,
    G3ruh9600,
}
```

### `l2/fcs.rs`

CRC-16-CCITT implementations. Note: AX.25 and ARNGLL use the same polynomial
(x^16 + x^12 + x^5 + 1) and bit ordering but different register values:
- AX.25: reflected (0x8408), init 0xFFFF, inverted, little-endian, residue 0x0F47
- ARNGLL: reflected (CRC-16/KERMIT), init 0x0000, not inverted, little-endian
  (802.15.4 style)

Each L2 protocol uses the appropriate variant. Provide both.

Include unit tests using known-good AX.25 frames captured from Direwolf.

### `l2/hdlc.rs`

State machine that consumes a stream of bits. Caller provides the assembly
buffer; decoder returns `Result<Option<Bytes>, Error>`.

```rust
pub struct HdlcDecoder {
    shift_reg: u8,
    ones_count: u8,
    state: HdlcState,
    pos: usize,             // current write position in caller's buffer
    current_byte: u8,
    bit_pos: u8,
}

enum HdlcState { Idle, Receiving }

impl HdlcDecoder {
    /// Push one bit. If a complete, FCS-valid frame is assembled,
    /// returns Ok(Some(bytes)) from the provided buffer.
    pub fn push_bit(&mut self, bit: bool, buf: &mut [u8]) -> Result<Option<Bytes>, Error>;
}
```

Key behaviors:
- Flag sequence is `0x7E` = `01111110`
- After 5 consecutive ones, a zero is stuffed by sender and must be dropped by receiver
- Six consecutive ones = flag; seven or more = abort
- Minimum frame: 15 bytes (source + dest addresses + control + FCS)

Include unit tests: known bit sequences → known frame bytes.

### NRZI Decoding

AX.25 AFSK 1200 uses NRZI encoding: mark (1200 Hz) = no transition (same bit
as previous), space (2200 Hz) = transition (flip). After the discriminator
decides mark/space, NRZI must be decoded before feeding bits to HDLC.

```rust
pub struct NrziDecoder {
    last_bit: bool,
}

impl NrziDecoder {
    pub fn new() -> Self;
    /// Convert NRZI symbol to data bit.
    /// mark (true) = same as last = 1, space (false) = different = 0.
    pub fn decode(&mut self, symbol: bool) -> bool;
}
```

This sits between the clock recovery output and the HDLC receiver in the
demodulator pipeline: samples → bandpass → discriminator → clock → NRZI → HDLC.

### `afsk/bandpass.rs`

Two second-order IIR bandpass filters:
- Mark: 1200 Hz
- Space: 2200 Hz
- Sample rate: 48000 Hz default (parameterize, don't hardcode; support 44100 Hz too)
- Q factor: ~0.5 to start; make it a constructor parameter for tuning

Use biquad direct form II. Coefficients should be computed at construction time from frequency/Q/sample_rate, not hardcoded.

```rust
pub struct BiquadBandpass {
    b0: f32, b1: f32, b2: f32,
    a1: f32, a2: f32,
    z1: f32, z2: f32,
}

impl BiquadBandpass {
    pub fn new(center_hz: f32, q: f32, sample_rate: f32) -> Self;
    pub fn process(&mut self, sample: f32) -> f32;
}
```

### `afsk/discriminator.rs`

After the bandpass filters, implement a simple envelope-based discriminator:

```rust
pub struct Discriminator {
    mark_env: EnvelopeDetector,
    space_env: EnvelopeDetector,
}

// EnvelopeDetector: rectify + single-pole IIR lowpass
// attack/release time constants ~0.5ms / ~1ms at 44100

impl Discriminator {
    pub fn decide(&mut self, mark_sample: f32, space_sample: f32) -> f32;
    // Returns positive for mark, negative for space
}
```

### `afsk/clock_recovery.rs`

DPLL (digital phase-locked loop) for bit clock recovery at 1200 baud.

```rust
pub struct ClockRecovery {
    sample_rate: f32,
    baud_rate: f32,
    phase: f32,       // 0.0 to 1.0
    phase_inc: f32,   // baud_rate / sample_rate
    last_transition: f32,
}

impl ClockRecovery {
    pub fn new(sample_rate: f32, baud_rate: f32) -> Self;

    /// Feed one discriminator output sample.
    /// Returns Some(bit) when a clock edge fires.
    pub fn push_sample(&mut self, sample: f32) -> Option<bool>;
}
```

On zero-crossing of discriminator output, nudge phase toward transition point by a small factor (~0.03). This is the PLL's core behavior. Make the correction factor a tunable constant.

### `afsk/mod.rs` — Top-level Demodulator

```rust
pub struct Afsk1200Demodulator {
    sample_rate: f32,
    mark_filter: BiquadBandpass,
    space_filter: BiquadBandpass,
    discriminator: Discriminator,
    clock: ClockRecovery,
    hdlc: HdlcReceiver,
    // level tracking for signal_level field
    level_tracker: LevelTracker,
}

impl Afsk1200Demodulator {
    pub fn new(sample_rate: f32) -> Self;

    /// Process a buffer of f32 samples (-1.0 to 1.0).
    /// Returns any frames decoded from this buffer.
    pub fn process(&mut self, samples: &[f32]) -> Vec<Frame>;
}
```

### TX Encoding (modem)

TX encoding lives in modem for testability (round-trip encode→decode
without audio hardware). Uses a callback/iterator interface to avoid
heap allocation for the output sample stream.

For AFSK 1200 TX:
- Generate HDLC bit sequence (with bit stuffing, NRZI encoding)
- Wrap with flag sequences (at least 3 flags preamble, 3 flags postamble)
- Synthesize sine waves: 1200 Hz for mark, 2200 Hz for space
- Apply raised cosine shaping at bit transitions to reduce splatter

For G3RUH 9600 TX:
- HDLC encode
- G3RUH scramble
- RRC filter
- NBFM-style output

### Testing

See the Testing Plan section below.

---

## Phase 3: `modem` — G3RUH 9600 Demodulator

### Module Layout

```
modem/src/g3ruh/
├── mod.rs
├── descrambler.rs    # G3RUH scrambler polynomial: x^17 + x^12 + 1
└── rrc_filter.rs     # Root raised cosine filter, alpha=0.5
```

### `g3ruh/descrambler.rs`

G3RUH uses a self-synchronizing scrambler with polynomial x^17 + x^12 + 1.

```rust
pub struct G3ruhDescrambler {
    shift_reg: u32,  // 17-bit shift register
}

impl G3ruhDescrambler {
    pub fn new() -> Self;
    pub fn descramble_bit(&mut self, bit: bool) -> bool;
}
```

The descrambler is self-synchronizing: descrambled_bit = received_bit XOR shift_reg[16] XOR shift_reg[11].
Then shift register shifts in received_bit (not descrambled bit).

### `g3ruh/rrc_filter.rs`

Root raised cosine filter, alpha=0.5, for 9600 baud.
Implement as a FIR filter. Number of taps: 63 (parameterize). Compute coefficients at construction time.

```rust
pub struct RrcFilter {
    coeffs: Vec<f32>,
    delay_line: VecDeque<f32>,
}

impl RrcFilter {
    pub fn new(alpha: f32, baud_rate: f32, sample_rate: f32, num_taps: usize) -> Self;
    pub fn process(&mut self, sample: f32) -> f32;
}
```

### `g3ruh/mod.rs`

```rust
pub struct G3ruh9600Demodulator {
    rrc: RrcFilter,
    descrambler: G3ruhDescrambler,
    // Simple zero-crossing clock recovery (simpler than AFSK case)
    clock: G3ruhClockRecovery,
    hdlc: HdlcReceiver,
    level_tracker: LevelTracker,
}

impl G3ruh9600Demodulator {
    pub fn new(sample_rate: f32) -> Self;
    pub fn process(&mut self, samples: &[f32]) -> Vec<Frame>;
}
```

G3RUH clock recovery: since data is AC-coupled FSK, use a simple decision-directed method. After RRC filtering, detect zero crossings and use them to lock clock phase. Same DPLL structure as AFSK but different loop bandwidth.

---

## Phase 4: `modem` — IL2P

IL2P wraps an AX.25 frame in a Reed-Solomon coded envelope. It's an *optional layer* over HDLC.

### Module Layout

```
modem/src/il2p/
├── mod.rs
├── header.rs     # IL2P 3-byte header decode
├── rs.rs         # Reed-Solomon (255,239) and (255,249) wrapper
└── scrambler.rs  # IL2P additive scrambler
```

### Key parameters
- Header: 3 bytes, scrambled, Reed-Solomon (15,6) shortened
- Payload: scrambled, Reed-Solomon (255,239) or (255,249) depending on size
- Scrambler polynomial: x^9 + x^4 + 1 (additive, not self-synchronizing)

NOTE: `reed-solomon-erasure` crate may not support IL2P's specific GF(2^8) field
polynomial (0x11d). Investigate alternatives (`reed-solomon` crate or hand-rolled)
before committing to an implementation.

### Integration

IL2P frames begin with a specific sync word sequence that's distinct from HDLC flags. Detect this at the bit stream level (before HDLC) and hand off to IL2P decoder.

The decoded IL2P payload is a standard AX.25 frame. The modem reports the
modulation that produced it; IL2P is a coding layer, not a modulation. The
caller can infer IL2P was used from context or metadata, but modem does
not classify frame types.

---

## Phase 5: Multi-Demodulator Fan-Out

This is what gives Direwolf its decode sensitivity. For each audio channel, run **multiple demodulator instances in parallel** with slightly varied parameters, race them, deduplicate.

```rust
pub struct DemodulatorBank {
    demodulators: Vec<Box<dyn Demodulator>>,
    seen_frames: RecentFrameCache,  // deduplicate by FCS within ~500ms window
}

pub trait Demodulator: Send {
    fn process(&mut self, samples: &[f32]) -> Vec<Frame>;
}

impl DemodulatorBank {
    pub fn new(sample_rate: f32) -> Self {
        // For AFSK 1200, instantiate at minimum:
        // - Q=0.5, standard parameters
        // - Q=0.7, slightly narrower filters  
        // - Q=0.3, slightly wider filters
        // - One with pre-emphasis
        // For G3RUH 9600:
        // - Standard
        // - With/without DC blocking filter
    }
    pub fn process(&mut self, samples: &[f32]) -> Vec<Frame>;
}
```

`RecentFrameCache`: keep a ring buffer of (content_hash, timestamp) pairs. If a frame with the same content hash arrived within the last 500ms, drop it. Do not use FCS alone for dedup — CRC-16 is only 16 bits and collisions between distinct frames are not negligible at scale.

---

## Phase 6: `audio`

### Dependencies

```toml
[dependencies]
cpal              = "0.15"
twmodem = { path = "modem" }
tokio             = { version = "1", features = ["full"] }
# l2 crate as external dependency (path or crates.io)
```

### Design

```rust
pub struct AudioEngine {
    // One DemodulatorBank per input channel
    // One modulator per output channel
}

impl AudioEngine {
    pub fn new(config: AudioConfig) -> Result<Self, AudioError>;
    
    // Returns a receiver end of a channel that yields decoded frames
    pub fn frame_receiver(&self) -> tokio::sync::broadcast::Receiver<AudioFrame>;
    
    // Queue a frame for transmission on a given channel
    pub fn transmit(&self, channel: usize, frame: Frame) -> Result<(), TransmitError>;
    
    pub fn list_devices() -> Vec<DeviceInfo>;
}

pub struct AudioFrame {
    pub interface_id: String,
    pub channel: usize,
    pub frame: Frame,
}
```

### Audio Callback

cpal runs the audio callback on a real-time thread. Keep this minimal:

```rust
// In the cpal input callback:
let samples: &[f32] = /* from cpal */;
// Push to a lockfree ring buffer (use `ringbuf` crate)
// Do NOT run the demodulator here
```

A separate Tokio task drains the ring buffer and runs the `DemodulatorBank`. This keeps the audio callback RT-safe.

### PTT

```rust
pub struct PttGuard {
    // Releases PTT on drop
}

impl Drop for PttGuard {
    fn drop(&mut self) {
        // key down = false
    }
}
```

Support at minimum: GPIO (via `rppal` for Raspberry Pi), serial RTS/DTR (via `serialport` crate), and a no-op software PTT for testing.

### TX Audio Generation

TX encoding is pure DSP math — no audio hardware dependency. It lives in
modem (not audio) so it can be tested with round-trip
encode→decode tests without touching audio hardware.

audio calls into modem for encoding, then feeds the samples
to cpal for output. See modem TX encoding below.

Note: TX encoding produces sample buffers that require allocation (output
length depends on frame size and sample rate). This is one area where the
no_std constraint requires a caller-provided output buffer or a callback/iterator
interface rather than returning Vec<f32>.

---

## Phase 7: Daemon (src/main.rs)

The daemon is the workspace root binary, not a separate crate. Proto generation
happens via build.rs + tonic-build at the workspace root.

### Dependencies (root Cargo.toml)

```toml
[dependencies]
twaudio = { path = "audio" }
tokio       = { version = "1", features = ["full"] }
tonic       = "0.12"
prost       = "0.13"
clap        = { version = "4", features = ["derive"] }
tracing     = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
# config format crate TBD (KDL/JSON5/TOML — see design doc)

[build-dependencies]
tonic-build = "0.12"
```

### Config File (`~/.config/timberwolf/config.kdl`)

Config format is TBD. Leaning KDL (`kdl` crate for parsing, hand-rolled
deserialization from AST). JSON5 is the fallback. Ecosystem risk noted for
both KDL crates — decision deferred to polish phase.

```kdl
listen "unix:/run/timberwolf/modem.sock"

channel "vhf" {
    audio_in "default"
    audio_out "default"
    sample_rate 48000
    modulation "afsk1200"
    modulation "g3ruh9600"
    ptt "rts:/dev/ttyUSB0"
}
```

### `main.rs` Structure

```rust
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 1. Parse CLI args (the configuration file, --list-devices)
    // 2. Init tracing
    // 3. Load config
    // 4. Start AudioEngine
    // 5. Start tonic server
    // 6. tokio::signal::ctrl_c() for clean shutdown
}
```

### gRPC Service Implementation

```rust
struct ModemService {
    audio: Arc<AudioEngine>,
    frame_tx: broadcast::Sender<AudioFrame>,
}

#[tonic::async_trait]
impl Modem for ModemService {
    type ReceiveFramesStream = /* tonic streaming type */;

    async fn receive_frames(
        &self,
        _req: Request<ReceiveRequest>,
    ) -> Result<Response<Self::ReceiveFramesStream>, Status> {
        let rx = self.frame_tx.subscribe();
        let stream = tokio_stream::wrappers::BroadcastStream::new(rx)
            .map(|f| f.map(|af| af.into_proto()).map_err(|_| Status::internal("lagged")));
        Ok(Response::new(Box::pin(stream)))
    }

    async fn transmit_frame(
        &self,
        req: Request<TransmitRequest>,
    ) -> Result<Response<TransmitAck>, Status> {
        // Validate, enqueue in AudioEngine, return ack
    }
}
```

Never panic in the service impl — convert all errors to `Status`.

---

## Crate Versions (pin these)

```toml
cpal                    = "0.15"
tonic                   = "0.12"
tonic-build             = "0.12"
prost                   = "0.13"
tokio                   = "1"
tokio-stream            = "0.1"
tracing                 = "0.1"
tracing-subscriber      = "0.3"
ringbuf                 = "0.3"
reed-solomon-erasure    = "6"
clap                    = "4"
anyhow                  = "1"
thiserror               = "1"
# Config format TBD. Candidates: KDL (knuffel), JSON5 (json5+serde), TOML (facet or serde).
bytes                   = "1"   # zero-copy frame sharing
serialport              = "4"
# Raspberry Pi only (feature-gated):
rppal                   = "0.17"
```

---

## Error Handling Philosophy

- `modem`: use plain `Result<T, E>` with `thiserror` error enums. No panics.
- `audio`: `thiserror` enums, propagate audio device errors cleanly.
- Daemon (src/main.rs): `anyhow` for startup/config errors; `tonic::Status` at the gRPC boundary.
- Never use `.unwrap()` outside of tests. Use `.expect("reason")` only if the invariant is truly unbreakable and document why.

---

## Implementation Order for Claude Code

Execute phases in this order. Do not begin a phase until the previous phase's tests pass.

1. **Phase 1** — Workspace + proto. Gate: `cargo build --workspace` clean.

Then two parallel tracks:

**Track A: L2 framing (separate crate)**
- A1. HDLC decoder + AX.25 CRC-16 (reflected). Gate: test vectors from known-good AX.25 frames.
- A2. 802.15.4 decoder + CRC-16/KERMIT. Gate: test vectors from 802.15.4 captures.
- A3. IL2P decoder (sync word, RS, scrambler). Gate: synthetic IL2P test vectors.
- All three behind a common trait. Aggressive round-trip and edge-case testing.

**Track B: Modem DSP (`modem/`)**
- B1. AFSK 1200 demodulator (bandpass, discriminator, DPLL, NRZI). Gate: synthetic AFSK decode.
- B2. AFSK 1200 TX encoder. Gate: round-trip encode→decode.
- B3. G3RUH 9600 demodulator + TX. Gate: unit tests pass.

**Integration (requires both tracks):**
- I1. Wire modem + l2 in `audio` crate. Gate: decode real WAV fixtures end-to-end.
- I2. Multi-demodulator fan-out with dedup. Gate: no duplicates, marginal signal improvement.
- I3. Daemon skeleton (src/main.rs). Gate: gRPC `ReceiveFrames` streams live frames.
- I4. Polish — config file, PTT backends, `--list-devices`, logging.

---

## Testing Plan

### Principles

- Test-first: write the assertion before the implementation.
- Assert exact values, not vague properties.
- Every decoder must be fuzzed. A decoder that panics on arbitrary input is a bug.
- Round-trip is the gold standard: encode → decode → assert equal.
- Large test fixtures do NOT live in the repo. They are fetched on demand.
  Tests that require external fixtures are gated behind a feature or env var
  and skip gracefully when fixtures are unavailable.

### Test data strategy

**In-repo (small, deterministic, committed) — `testdata/`:**
- Hand-constructed bit/byte sequences for HDLC framing edge cases
  (no published test suite exists; we build our own from the spec)
- CRC test vectors from authoritative sources:
  - CRC-16/ISO-HDLC (AX.25): poly 0x1021, init 0xFFFF, reflected,
    XOR 0xFFFF. "123456789" → 0x906E. Residue: 0xF0B8.
    (Source: reveng CRC catalogue, RFC 1662)
  - CRC-16/KERMIT (802.15.4/ARNGLL): poly 0x1021, init 0x0000,
    reflected, no XOR. "123456789" → 0x2189. Residue: 0x0000.
    (Source: reveng CRC catalogue, IEEE 802.15.4)
- Synthetic signals generated at test time by the TX encoder

**Out-of-repo (large, generated, fetched on demand):**
- Fuzzer corpora
- Real-world WAV recordings (sourced from amateur radio archives, TBD)
- OPEN: where these live (git-lfs, HTTP, local cache dir, etc.)

**Direwolf bridge (compatibility testing):**
- `tools/gen-fixtures.sh` (or similar) shells out to Direwolf to generate
  test data. Requires Direwolf installed; skips gracefully if absent.
- Direwolf TX → our RX: Direwolf encodes frames with known payloads into
  WAV files; we decode and assert exact match. Covers AFSK 1200, G3RUH 9600.
- Our TX → Direwolf RX: we encode, pipe audio into Direwolf, verify it
  decodes correctly. Proves interop, not just self-consistency.
- This is the primary source of AX.25 test fixtures. Direwolf is the de
  facto standard; compatibility with it is the bar.

### L2 crate tests

**HDLC decoder:**
- Known-good AX.25 frames: exact byte input → exact frame output
- Edge cases: minimum frame (15 bytes), maximum frame (fills 4 KiB buffer),
  buffer overflow (graceful error, not panic), all-ones payload (max bit
  stuffing), abort sequence mid-frame, back-to-back flags with no data,
  flag as last byte, runt frames (< minimum length)
- FCS: flip each bit in a known-good frame, assert all are rejected
- Round-trip: arbitrary payload → HDLC encode → HDLC decode → assert equal
- Fuzz: random bit streams → must never panic, only None/Err or valid frames

**802.15.4 decoder:**
- Known-good frames from IEEE spec test vectors
- Edge cases: length=0, length=127 (max), length exceeds buffer,
  truncated frame, FCS mismatch
- FCS: CRC-16/KERMIT — same bit-flip strategy as HDLC
- Round-trip: arbitrary payload → encode → decode → assert equal
- Fuzz: random byte streams → must never panic

**IL2P decoder:**
- Synthetic IL2P frames generated from a reference encoder
  (Direwolf's IL2P as reference, or hand-constructed from spec)
- Sync word detection in noise (random bits with embedded sync words)
- Reed-Solomon: introduce correctable errors, assert recovery;
  introduce uncorrectable errors, assert rejection
- Scrambler: verify descrambler inverts scrambler exactly
- Round-trip: arbitrary payload → IL2P encode → IL2P decode → assert equal
- Fuzz: random bit streams → must never panic

**Cross-decoder:**
- Property test: for each framing type, `proptest` with arbitrary
  payloads up to 4 KiB, encode → decode → assert equal
- Verify decoders are truly independent: HDLC-framed data fed to 802.15.4
  decoder produces no false frames (and vice versa)

### Modem crate tests

**AFSK 1200:**
- TX encoder is built first. It is the test signal source.
- Synthetic round-trip: encode → demodulate → assert bit-exact recovery
  on clean signal. 100% decode rate required.
- SNR sweep: add white noise at known levels (20 dB, 10 dB, 6 dB, 3 dB),
  measure decode rate. Not pass/fail — characterization data.
- Baud rate drift: ±1%, ±2% off nominal. Assert DPLL tracks.
- Sample rate independence: test at 44100 and 48000 Hz.
- Individual component tests: bandpass filter frequency response (assert
  passband gain, stopband rejection), NRZI encode/decode round-trip,
  DPLL lock time on clean signal.

**G3RUH 9600:**
- Same strategy: TX encoder first, round-trip, SNR sweep, drift.
- Descrambler: verify self-synchronization (feed N random bits, then a
  known sequence — descrambler must lock and produce correct output).
- RRC filter: impulse response matches analytical coefficients.

**WAV fixture tests (gated on external data):**
- Decode Direwolf-generated WAVs end-to-end (modem + l2 wired together).
  Assert specific frame contents (exact payload bytes).
- All gated behind env var or feature flag; skip if fixtures not present.

**WA8LMF TNC Test CD (http://wa8lmf.net/TNCtest/):**
- The de facto standard benchmark for 1200 baud packet demodulators.
- Track 1: 1000 packets, flat audio — raw demodulator performance.
- Track 2: 1000 packets, de-emphasized — typical receiver chain.
- Track 3: 100 identical real-world packets from a Kenwood D700.
- Decode counts are directly comparable to Direwolf's published results.
  This is how we measure whether we're competitive.
- Stored in `testdata/audio/` (gitignored). Downloaded or generated locally.

### Integration tests

- Modem + l2 wired together: synthetic audio → demodulate → decode frames
  → assert exact frame contents.
- Multi-demodulator: same signal fed to N demod instances with varied
  parameters. Assert: more total decodes than single demod at marginal SNR.
  Assert: no duplicate frames after dedup.
- End-to-end gRPC: start daemon, stream frames via `grpcurl` or a test
  client, assert received frames match transmitted.

### Fuzzing

- `cargo-fuzz` targets for every decoder entry point.
- HDLC: `push_bit(bool)` with arbitrary bit sequences.
- 802.15.4: arbitrary byte buffers as input.
- IL2P: arbitrary bit sequences.
- Modem demodulators: arbitrary `&[f32]` sample buffers. Must never panic.
- Run fuzzing in CI on a schedule (not per-commit — too slow).

---

## Reference Material for Claude Code

When implementing DSP algorithms, refer to:
- Direwolf source: `demod_afsk.c`, `hdlc_rec.c`, `hdlc_rec2.c` for algorithm reference (translate behavior, not code)
- IL2P spec: contained in Direwolf source as comments in `il2p_*.c`
- G3RUH spec: "9600 Baud Packet Radio Modem Design" by James Miller G3RUH (1992)
- AX.25 spec v2.2 for frame structure and FCS computation

---

*End of plan.*
