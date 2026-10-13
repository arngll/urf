# Audio Crate Design

## Purpose

The audio crate (`twaudio`) is the composition layer that wires together:
- Audio hardware (via cpal)
- Modem demodulators (AFSK, G3RUH, PSK)
- L2 decoders (HDLC, FX.25, IL2P, 802.15.4)
- TX encoders
- PTT control
- Telemetry collection

It does NOT contain DSP or protocol logic — those live in `twmodem`
and `twl2`. It orchestrates them.

## Data flow

### RX path

```
cpal input callback (RT thread)
  → lockfree ring buffer
  → processing thread:
      audio samples → [I/Q adapter if needed]
                    → modem demod (raw symbols)
                    → fan-out:
                        ├─ NRZI decode → HDLC decoder → frames
                        ├─ NRZI decode → FX.25 decoder → frames
                        ├─ raw symbols → IL2P decoder → frames
                        └─ descramble → NRZI → HDLC for G3RUH
                    → dedup by content hash
                    → frame channel (tokio broadcast)
                    → daemon consumes via gRPC stream
```

### TX path

```
daemon sends TransmitFrame via gRPC
  → TX queue (tokio mpsc)
  → processing thread:
      frame bytes → L2 encoder (HDLC/FX.25/IL2P per request)
                  → modem TX encoder (AFSK/G3RUH/PSK per channel config)
                  → [I/Q adapter if needed]
                  → PTT key up
                  → audio samples → lockfree ring buffer
                  → cpal output callback (RT thread)
                  → PTT key down (after audio drains)
```

## Modules

### `engine.rs` — AudioEngine

Top-level struct that owns everything. Created by the daemon at startup.

```rust
pub struct AudioEngine {
    /// Per-channel state (one per configured radio channel).
    channels: Vec<Channel>,
    /// Frame output: decoded frames from all channels.
    frame_tx: broadcast::Sender<ReceivedFrame>,
    /// TX request input.
    tx_rx: mpsc::Receiver<TransmitRequest>,
}

impl AudioEngine {
    pub fn new(config: EngineConfig) -> Result<Self, AudioError>;
    pub fn frame_receiver(&self) -> broadcast::Receiver<ReceivedFrame>;
    pub fn tx_sender(&self) -> mpsc::Sender<TransmitRequest>;
    pub fn run(self) -> JoinHandle<()>;  // spawn processing
}
```

### `channel.rs` — Per-channel state

Each channel has its own audio device, modem, and L2 decoders.

```rust
struct Channel {
    id: String,
    /// Audio input ring buffer (cpal callback writes, processing reads).
    audio_in: ringbuf::Consumer<f32>,
    /// Audio output ring buffer (processing writes, cpal callback reads).
    audio_out: ringbuf::Producer<f32>,
    /// Modem configuration (AFSK, G3RUH, PSK).
    modem: ModemConfig,
    /// Active L2 decoders.
    decoders: Vec<Box<dyn L2Decoder>>,
    /// TX encoder.
    tx_encoder: Option<TxEncoder>,
    /// PTT control.
    ptt: Box<dyn PttControl>,
    /// Telemetry collector.
    telemetry: ChannelTelemetry,
}
```

### `demod_bank.rs` — Fan-out demodulation

Runs multiple demod configs and fans out to L2 decoders. Uses the
pipeline DAG from the modem crate for shared computation.

Each demod variant's symbol stream feeds ALL relevant L2 decoders
in parallel:
- NRZI → HDLC (always)
- NRZI → FX.25 (always)
- raw → IL2P (always)

Dedup happens at the frame level by content hash within a time window.

### `ptt.rs` — PTT control

```rust
pub trait PttControl: Send {
    fn key_up(&mut self) -> Result<(), PttError>;
    fn key_down(&mut self) -> Result<(), PttError>;
}
```

Implementations:
- `NullPtt` — no-op for testing
- `SerialPtt` — RTS/DTR via serialport crate
- `GpioPtt` — GPIO via rppal (Raspberry Pi)

PTT uses a Drop guard:
```rust
pub struct PttGuard<'a> { ... }
impl Drop for PttGuard<'_> {
    fn drop(&mut self) { self.ptt.key_down(); }
}
```

### `telemetry.rs` — Ambient state tracking

```rust
pub struct ChannelTelemetry {
    /// Frame decode counts by framing type.
    pub frames_decoded: HashMap<FramingType, u64>,
    /// Frame decode failures by framing type.
    pub frames_failed: HashMap<FramingType, u64>,
    /// RS corrections applied (FX.25/IL2P).
    pub rs_corrections: Histogram,
    /// Inter-frame arrival time.
    pub inter_frame_time: Histogram,
    /// Signal level (running stats).
    pub signal_level: RunningStats,
    /// Noise floor (between frames).
    pub noise_floor: RunningStats,
    /// Channel occupancy (fraction of time with signal present).
    pub occupancy: f64,
    /// Detected collisions (overlapping frames).
    pub collisions: u64,
}
```

Exposed via gRPC as streaming telemetry or request/response queries.
Upper protocol layers consume this for adaptive decisions.

### `iq_adapter.rs` — I/Q path selection

For PSK modems that work in complex baseband:

```rust
pub enum IqAdapter {
    /// Direct I/Q: stereo audio, I=left Q=right.
    Direct,
    /// Carrier-modulated: NCO mix to/from real audio at carrier_hz.
    Carrier { carrier_hz: f32, nco_phase: f32 },
}

impl IqAdapter {
    /// Convert real audio samples to I/Q (RX path).
    pub fn to_iq(&mut self, real: &[f32], iq: &mut [IqSample]);
    /// Convert I/Q to real audio samples (TX path).
    pub fn from_iq(&mut self, iq: &[IqSample], real: &mut [f32]);
}
```

## Threading model

- **cpal input callback** (RT priority): reads from sound card, writes
  to lockfree ring buffer. No allocations, no locks, no DSP.
- **cpal output callback** (RT priority): reads from ring buffer, writes
  to sound card. Same constraints.
- **Processing thread** (normal priority, one per channel): reads from
  input ring buffer, runs demod + L2 decoders, writes frames to
  broadcast channel. Also handles TX: reads from TX queue, runs
  encoder + modulator, writes to output ring buffer.
- **Tokio runtime** (daemon): owns the broadcast/mpsc channels, serves
  gRPC, handles config, runs application logic.

The processing thread is NOT async — it's a dedicated OS thread that
blocks on the ring buffer. This avoids tokio executor latency.

## Configuration

```kdl
channel "vhf" {
    audio-in "hw:1,0"
    audio-out "hw:1,0"
    sample-rate 48000
    modulation "afsk1200"
    framing "hdlc" "fx25" "il2p"  // all active simultaneously
    ptt "serial" "/dev/ttyUSB0" "rts"
}

channel "uhf-9600" {
    audio-in "hw:2,0"
    audio-out "hw:2,0"
    sample-rate 48000
    modulation "g3ruh9600"
    framing "hdlc" "il2p"
    ptt "gpio" 17
}
```

`audio-in` and `audio-out` name a device the way cpal's host does.
`"default"` is the host's default input or output device.  Any other
name is first taken as the host's device id (`HostTrait::device_by_id`):
on ALSA that is a PCM name, and cpal accepts the numeric form
(`"hw:1,0"`, `"plughw:1,0"`) as well as the one `aplay -L` lists
(`"hw:CARD=CODEC,DEV=0"`).  A name no device has as its id selects the
first device whose description (`DeviceTrait::description`) gives that
name, such as `"USB Audio CODEC"`.  A name that matches neither fails
to open with `DeviceNotFound`.  cpal 0.18 no longer has
`DeviceTrait::name`; `list_devices` reports each device's id, which
`audio-in` and `audio-out` accept, and its description's name.

## Dependencies

```toml
[dependencies]
twmodem = { path = "../modem" }
twl2 = { path = "../l2" }
cpal = "0.18"
ringbuf = "0.4"
tokio = { version = "1", features = ["sync", "rt"] }
```

## Implementation order

1. Basic scaffolding: AudioEngine, Channel, ring buffers, cpal setup
2. RX path: cpal → ring buffer → demod → HDLC → frame channel
3. Fan-out: multiple L2 decoders on same symbol stream, dedup
4. TX path: frame → encoder → modulator → ring buffer → cpal
5. PTT: NullPtt first, then SerialPtt
6. Telemetry: frame counts, signal levels
7. I/Q adapter: direct and carrier-modulated paths
