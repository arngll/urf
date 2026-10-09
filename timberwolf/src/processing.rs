//! Per-channel processing thread.
//!
//! Each channel runs a dedicated OS thread (not async) that reads
//! audio samples, runs the modem demodulator, fans out to L2 decoders,
//! and sends decoded frames to the broadcast channel.
//!
//! AFSK uses pipeline diversity: multiple demod paths with shared
//! conditioning stages, deduplicating decoded frames across all paths.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

/// Bounded sliding-window deduplication set.
///
/// Uses a circular buffer + hash set to provide O(1) lookup and bounded
/// memory.  When the capacity is reached, the oldest entry is evicted.
struct RecentFrames {
    hashes: Vec<u64>,
    set: HashSet<u64>,
    capacity: usize,
    next: usize,
}

impl RecentFrames {
    fn new(capacity: usize) -> Self {
        Self {
            hashes: Vec::with_capacity(capacity),
            set: HashSet::with_capacity(capacity),
            capacity,
            next: 0,
        }
    }

    /// Returns true if this is a new (not recently seen) frame.
    fn insert(&mut self, hash: u64) -> bool {
        if self.set.contains(&hash) {
            return false;
        }
        // Evict oldest if at capacity.
        if self.hashes.len() >= self.capacity {
            let old = self.hashes[self.next];
            self.set.remove(&old);
            self.hashes[self.next] = hash;
        } else {
            self.hashes.push(hash);
        }
        self.set.insert(hash);
        self.next = (self.next + 1) % self.capacity;
        true
    }
}

use bytes::Bytes;
use tokio::sync::broadcast;

use twaudio::backend::AudioInput;
use twaudio::iq_adapter::{IqAdapter, IqMode};
use twmodem::afsk::Decimation;
use twmodem::afsk::correlator::Detector;
use twmodem::iq::Iq;
use twmodem::pipeline::{CondSpec, CorrSpec, DiscSpec, PathSpec, TimingSpec, afsk_diversity_specs};

use crate::config;
use crate::sync::{AtomicBool, Mutex, channel};
use crate::telemetry::ChannelTelemetry;

const CHUNK_SIZE: usize = 1024;

/// Convert user-configured AFSK paths to pipeline PathSpecs.
fn afsk_paths_to_specs(paths: &[config::AfskPathConfig], sample_rate: f32) -> Vec<PathSpec> {
    let default_window = (Decimation::for_rate(sample_rate).rate() / 1200.0) as usize;
    paths
        .iter()
        .map(|p| PathSpec {
            cond: CondSpec {
                dc_block: p.dc_block,
                agc: p.agc,
                pre_emphasis: p.pre_emphasis,
            },
            corr: CorrSpec {
                window_len: ((default_window as f32) * p.window).round() as usize,
                mark_hz: 1200,
                space_hz: 2200,
            },
            disc: DiscSpec {
                detector: Detector::Power,
                space_gain: 1.0,
                lowpass: false,
            },
            timing: TimingSpec {
                phase_correction: p.phase_correction,
                interpolate: false,
            },
        })
        .collect()
}

fn emit_events(
    events: Vec<twmodem::channel::receive::Event>,
    heard: Heard,
    channel_id: &str,
    emitter: &mut FrameEmitter,
) {
    use twmodem::channel::receive::Event;
    emitter.pending_frames.clear();
    emitter.pending_failures.clear();
    for event in events {
        match event {
            Event::Decoded {
                framing,
                payload,
                corrections,
            } => {
                emitter
                    .pending_frames
                    .push((framing, heard.modulation, corrections));
                emitter.emit(framing.into(), payload, corrections, heard);
            }
            Event::Rejected(framing) => {
                emitter.pending_failures.push((framing, heard.modulation));
                crate::metrics::record_failed(
                    channel_id,
                    framing_name(framing.into()),
                    &format!("{:?}", heard.modulation),
                );
            }
        }
    }
    emitter.flush_telemetry();
}

/// The audio chunks a demodulator thread takes from the reader: every
/// one the reader sends, until the reader is gone.  A demodulator does
/// not stop at shutdown itself; the reader stops, and its demodulators
/// finish what it sent them.
fn chunks(audio_rx: &channel::Receiver<Arc<[f32]>>) -> impl Iterator<Item = Arc<[f32]>> + '_ {
    audio_rx.iter()
}

/// Run the RX processing loop for one channel and one modulation.
///
/// This runs on a dedicated OS thread (not async). It reads audio,
/// demodulates, decodes, and sends frames to the broadcast channel.
/// TX is handled by a separate per-channel TX thread.
pub fn run_channel(
    channel_id: String,
    modulation: config::ModulationConfig,
    framings: Vec<config::Framing>,
    sample_rate: u32,
    audio_rx: channel::Receiver<Arc<[f32]>>,
    frame_tx: broadcast::Sender<modem_api::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
) {
    match modulation {
        config::ModulationConfig::Afsk1200(ref paths) => {
            run_afsk_pipeline(
                channel_id,
                framings,
                paths,
                sample_rate,
                audio_rx,
                frame_tx,
                shared_telemetry,
            );
        }
        config::ModulationConfig::G3ruh9600 => {
            run_g3ruh(
                channel_id,
                framings,
                sample_rate,
                audio_rx,
                frame_tx,
                shared_telemetry,
            );
        }
        config::ModulationConfig::Qpsk(ref psk) | config::ModulationConfig::Oqpsk(ref psk) => {
            let mode = match &modulation {
                config::ModulationConfig::Oqpsk(_) => twmodem::psk::Mode::Oqpsk,
                _ => twmodem::psk::Mode::Qpsk,
            };
            run_psk(
                channel_id,
                framings,
                sample_rate,
                psk.clone(),
                mode,
                modulation.modulation_type(),
                audio_rx,
                frame_tx,
                shared_telemetry,
            );
        }
    }
}

/// AFSK processing with pipeline diversity.
///
/// Multiple demod paths share conditioning and correlator stages.
/// Each path has its own NRZI decoder and L2 decoders.  Frames are
/// deduplicated across all paths.
fn run_afsk_pipeline(
    channel_id: String,
    framings: Vec<config::Framing>,
    custom_paths: &[config::AfskPathConfig],
    sample_rate: u32,
    audio_rx: channel::Receiver<Arc<[f32]>>,
    frame_tx: broadcast::Sender<modem_api::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
) {
    let start_time = Instant::now();
    let sr = sample_rate as f32;

    let specs = if custom_paths.is_empty() {
        afsk_diversity_specs(sr)
    } else {
        afsk_paths_to_specs(custom_paths, sr)
    };
    let mut receiver = twmodem::channel::receive::Afsk::new(&specs, sr, &framings);

    let mut emitter = FrameEmitter::new(channel_id.clone(), frame_tx, shared_telemetry.clone());

    for chunk in chunks(&audio_rx) {
        let samples = &*chunk;

        let events = receiver.process(samples);

        let (sig_rms, noise_rms) = {
            let t = shared_telemetry.lock().unwrap();
            (t.signal_rms, t.noise_rms)
        };

        let timestamp_ns = start_time.elapsed().as_nanos() as i64;

        emit_events(
            events,
            Heard {
                modulation: config::Modulation::Afsk1200,
                proto_mod: modem_api::Modulation::Afsk1200,
                sig_rms,
                noise_rms,
                timestamp_ns,
            },
            &channel_id,
            &mut emitter,
        );
    }
}

/// G3RUH 9600 processing (single path).
fn run_g3ruh(
    channel_id: String,
    framings: Vec<config::Framing>,
    sample_rate: u32,
    audio_rx: channel::Receiver<Arc<[f32]>>,
    frame_tx: broadcast::Sender<modem_api::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
) {
    let start_time = Instant::now();
    let sr = sample_rate as f32;
    let modulation = config::Modulation::G3ruh9600;

    let mut receiver = twmodem::channel::receive::G3ruh::new(sr, &framings);
    let mut emitter = FrameEmitter::new(channel_id.clone(), frame_tx, shared_telemetry.clone());

    for chunk in chunks(&audio_rx) {
        let samples = &*chunk;

        let events = receiver.process(samples);

        let (sig_rms, noise_rms) = {
            let t = shared_telemetry.lock().unwrap();
            (t.signal_rms, t.noise_rms)
        };

        let timestamp_ns = start_time.elapsed().as_nanos() as i64;

        emit_events(
            events,
            Heard {
                modulation,
                proto_mod: modem_api::Modulation::G3ruh9600,
                sig_rms,
                noise_rms,
                timestamp_ns,
            },
            &channel_id,
            &mut emitter,
        );
    }
}

/// PSK (QPSK/O-QPSK) processing with I/Q adapter.
#[allow(clippy::too_many_arguments)]
fn run_psk(
    channel_id: String,
    framings: Vec<config::Framing>,
    sample_rate: u32,
    psk_config: config::PskConfig,
    mode: twmodem::psk::Mode,
    mod_type: config::Modulation,
    audio_rx: channel::Receiver<Arc<[f32]>>,
    frame_tx: broadcast::Sender<modem_api::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
) {
    let start_time = Instant::now();
    let sr = sample_rate as f32;

    // I/Q adapter: converts real audio to complex baseband.
    let iq_mode = match &psk_config.baseband {
        config::BasebandMode::Direct => IqMode::Direct,
        config::BasebandMode::Carrier { carrier_hz } => IqMode::Carrier {
            carrier_hz: *carrier_hz,
        },
    };
    let mut iq_adapter = IqAdapter::new(iq_mode, sr);

    let mut receiver = twmodem::channel::receive::Psk::new(
        mode,
        psk_config.symbol_rate,
        sr,
        psk_config.rrc_alpha,
        psk_config.fec.into(),
        &framings,
    );
    let proto_mod: modem_api::Modulation = mod_type.into();
    let mut emitter = FrameEmitter::new(channel_id.clone(), frame_tx, shared_telemetry.clone());
    let mut iq_buf = vec![Iq::default(); CHUNK_SIZE * 2];

    for chunk in chunks(&audio_rx) {
        let samples = &*chunk;

        let num_iq = iq_adapter.to_iq(samples, &mut iq_buf);
        let iq_samples = &iq_buf[..num_iq];

        let events = receiver.process(iq_samples);

        let (sig_rms, noise_rms) = {
            let t = shared_telemetry.lock().unwrap();
            (t.signal_rms, t.noise_rms)
        };

        let timestamp_ns = start_time.elapsed().as_nanos() as i64;

        emit_events(
            events,
            Heard {
                modulation: mod_type,
                proto_mod,
                sig_rms,
                noise_rms,
                timestamp_ns,
            },
            &channel_id,
            &mut emitter,
        );
    }
}

fn framing_name(f: modem_api::Framing) -> &'static str {
    match f {
        modem_api::Framing::Hdlc => "Hdlc",
        modem_api::Framing::Fx25 => "Fx25",
        modem_api::Framing::Il2p => "Il2p",
        modem_api::Framing::Ieee802154 => "Ieee802154",
        modem_api::Framing::Il2pc => "Il2pc",
        _ => "Unknown",
    }
}

fn modulation_name(m: modem_api::Modulation) -> &'static str {
    match m {
        modem_api::Modulation::Afsk1200 => "Afsk1200",
        modem_api::Modulation::G3ruh9600 => "G3ruh9600",
        modem_api::Modulation::Qpsk => "Qpsk",
        modem_api::Modulation::Oqpsk => "Oqpsk",
        _ => "Unknown",
    }
}

/// Channel-level audio reader thread.
///
/// Owns the audio device.  Runs `SignalMeter` and `DcdTracker` once per
/// channel.  Distributes audio chunks to per-modulation demod threads
/// via crossbeam channels.
///
/// Mutes carrier detect while `muted` is set; a full-duplex channel,
/// which hears its own transmission, passes `None`.
#[allow(clippy::too_many_arguments)]
pub fn run_reader(
    channel_id: String,
    sample_rate: u32,
    mut audio_in: Box<dyn AudioInput>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
    dcd_active: Arc<AtomicBool>,
    dcd_tx: broadcast::Sender<modem_api::DcdEvent>,
    audio_outs: Vec<channel::Sender<Arc<[f32]>>>,
    hw_channels: u16,
    shutdown: Arc<AtomicBool>,
    dcd_hold_ms: f64,
    muted: Option<Arc<AtomicBool>>,
) {
    let sr = sample_rate as f32;
    let start_time = Instant::now();
    let mut signal_meter = crate::signal_meter::SignalMeter::new(sr);
    let mut dcd_tracker = crate::dcd::DcdTracker::new(dcd_hold_ms, sr);
    let muted = muted.unwrap_or_default();

    let buf_size = CHUNK_SIZE * hw_channels as usize;
    let mut audio_buf = vec![0.0f32; buf_size];

    // Mono extraction buffer for SignalMeter (channel 0 only).
    let mut mono_buf = if hw_channels > 1 {
        Some(vec![0.0f32; CHUNK_SIZE])
    } else {
        None
    };

    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        let n = audio_in.read(&mut audio_buf);
        if n == 0 {
            crate::sync::idle(std::time::Duration::from_millis(1));
            continue;
        }

        let samples = &audio_buf[..n];

        // Signal meter + DCD: always feed mono (channel 0).
        let meter_samples = if let Some(ref mut mono) = mono_buf {
            let mono_len = n / hw_channels as usize;
            for i in 0..mono_len {
                mono[i] = samples[i * hw_channels as usize];
            }
            &mono[..mono_len]
        } else {
            samples
        };
        dcd_tracker.mute(muted.load(Ordering::Acquire));
        let dcd_edge = signal_meter.process_with_dcd(meter_samples, Some(&mut dcd_tracker));

        // Update telemetry (single writer — no race).
        let snapshot = signal_meter.snapshot();
        {
            let mut telemetry = shared_telemetry.lock().unwrap();
            telemetry.signal_rms = snapshot.signal_rms;
            telemetry.noise_rms = snapshot.noise_rms;
            telemetry.occupancy = snapshot.occupancy;
            crate::metrics::record_snr(&channel_id, telemetry.snr_db());
            crate::metrics::record_occupancy(&channel_id, snapshot.occupancy);
        }

        // Emit DCD event on edge.
        if let Some(carrier_detected) = dcd_edge {
            dcd_active.store(carrier_detected, Ordering::Relaxed);
            let timestamp_ns = start_time.elapsed().as_nanos() as i64;
            // SNR from telemetry (just written with same snapshot values).
            let snr_db = shared_telemetry.lock().unwrap().snr_db();
            let _ = dcd_tx.send(modem_api::DcdEvent {
                channel: channel_id.clone(),
                carrier_detected,
                signal_rms: snapshot.signal_rms,
                noise_rms: snapshot.noise_rms,
                snr_db,
                timestamp_ns,
            });
        }

        // Fan out audio to demod threads.
        let chunk: Arc<[f32]> = samples.into();
        for tx in &audio_outs {
            let _ = tx.send(chunk.clone());
        }
    }
}

/// What a frame was heard under: the modulation that carried it, how
/// it stood against the noise, and when it arrived.
#[derive(Debug, Clone, Copy)]
struct Heard {
    modulation: config::Modulation,
    proto_mod: modem_api::Modulation,
    sig_rms: f64,
    noise_rms: f64,
    timestamp_ns: i64,
}

/// Per-demod-thread state for frame emission: dedup, collision detection,
/// metrics, telemetry batching, and broadcast.
struct FrameEmitter {
    channel_id: String,
    frame_tx: broadcast::Sender<modem_api::Frame>,
    recent: RecentFrames,
    last_frame_ns: i64,
    collision_det: crate::collision::CollisionDetector,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
    pending_frames: Vec<(config::Framing, config::Modulation, usize)>,
    pending_failures: Vec<(config::Framing, config::Modulation)>,
}

impl FrameEmitter {
    fn new(
        channel_id: String,
        frame_tx: broadcast::Sender<modem_api::Frame>,
        shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
    ) -> Self {
        Self {
            channel_id,
            frame_tx,
            recent: RecentFrames::new(1000),
            last_frame_ns: 0,
            collision_det: crate::collision::CollisionDetector::new(50),
            shared_telemetry,
            pending_frames: Vec::new(),
            pending_failures: Vec::new(),
        }
    }

    /// Emit a decoded frame, deduplicating by content hash.
    fn emit(
        &mut self,
        framing: modem_api::Framing,
        data: Bytes,
        rs_corrections: usize,
        heard: Heard,
    ) {
        let Heard {
            proto_mod: modulation,
            sig_rms,
            noise_rms,
            timestamp_ns,
            ..
        } = heard;
        let hash = crate::collision::simple_hash(&data);
        if !self.recent.insert(hash) {
            return;
        }

        let framing_str = framing_name(framing);
        let mod_str = modulation_name(modulation);

        if self.collision_det.record_frame(timestamp_ns, &data) {
            self.shared_telemetry.lock().unwrap().collisions += 1;
            crate::metrics::record_collision(&self.channel_id);
        }

        crate::metrics::record_decoded(&self.channel_id, framing_str, mod_str);

        if self.last_frame_ns > 0 {
            let delta_ns = timestamp_ns - self.last_frame_ns;
            crate::metrics::record_inter_frame_time(&self.channel_id, delta_ns as f64 / 1e9);
        }
        self.last_frame_ns = timestamp_ns;

        if rs_corrections > 0 {
            crate::metrics::record_rs_corrections(&self.channel_id, rs_corrections as u64);
        }

        let snr_db = if noise_rms > 0.0 {
            20.0 * (sig_rms / noise_rms).log10()
        } else {
            0.0
        };

        let _ = self.frame_tx.send(modem_api::Frame {
            channel: self.channel_id.clone(),
            framing: framing.into(),
            modulation: modulation.into(),
            payload: data,
            signal: Some(modem_api::SignalReport {
                level: sig_rms as f32,
                noise_floor: noise_rms as f32,
                snr_db: snr_db as f32,
                rs_corrections: rs_corrections as i32,
            }),
            timestamp_ns,
        });
    }

    /// Flush pending frame/failure counts to telemetry.
    fn flush_telemetry(&mut self) {
        if self.pending_frames.is_empty() && self.pending_failures.is_empty() {
            return;
        }
        let mut telemetry = self.shared_telemetry.lock().unwrap();
        for (framing, modulation, rs) in self.pending_frames.drain(..) {
            telemetry.record_frame(framing, modulation, rs);
        }
        for (framing, modulation) in self.pending_failures.drain(..) {
            telemetry.record_failure(framing, modulation);
        }
    }
}

#[cfg(all(test, timberwolf_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
    mod air;
    mod dsss;
    mod emitter;
    mod ldpc;
    mod quadrants;
    mod stereo;
    mod viterbi;

    use super::*;

    #[test]
    fn demod_thread_does_not_write_signal_telemetry() {
        // Structural proof: run_channel accepts Receiver<Arc<[f32]>>,
        // not AudioInput.  When the channel is immediately closed,
        // the demod thread exits without writing signal fields.
        let (tx, rx) = channel::bounded::<Arc<[f32]>>(1);
        drop(tx); // close immediately

        let telem = Arc::new(Mutex::new(ChannelTelemetry::new()));
        let (frame_tx, _) = broadcast::channel(16);

        // Should exit immediately (channel closed).
        run_channel(
            "test".into(),
            config::ModulationConfig::Afsk1200(vec![]),
            vec![config::Framing::Hdlc],
            48000,
            rx,
            frame_tx,
            telem.clone(),
        );

        // Signal fields untouched by demod thread.
        let t = telem.lock().unwrap();
        assert_eq!(t.signal_rms, 0.0);
        assert_eq!(t.noise_rms, 0.0);
        assert_eq!(t.occupancy, 0.0);
    }

    #[test]
    fn fan_out_delivers_identical_chunks() {
        let samples: Arc<[f32]> = vec![1.0, 2.0, 3.0, 4.0].into();

        let (tx1, rx1) = channel::bounded::<Arc<[f32]>>(4);
        let (tx2, rx2) = channel::bounded::<Arc<[f32]>>(4);

        // Simulate reader sending to two consumers.
        let txs = vec![tx1, tx2];
        for tx in &txs {
            tx.send(samples.clone()).unwrap();
        }

        let received1 = rx1.recv().unwrap();
        let received2 = rx2.recv().unwrap();

        assert_eq!(&*received1, &[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(&*received2, &[1.0, 2.0, 3.0, 4.0]);
        // Same Arc — zero-copy.
        assert!(Arc::ptr_eq(&received1, &received2));
    }

    fn write_tone_between_silences(tx_out: &mut impl twaudio::backend::AudioOutput) {
        let sr = 48000.0;
        // 2s silence to settle noise floor, then 0.5s tone, then 0.5s silence.
        let silence_settle: Vec<f32> = vec![0.0; (sr * 2.0) as usize];
        let tone: Vec<f32> = (0..(sr * 0.5) as usize)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr).sin())
            .collect();
        let silence_after: Vec<f32> = vec![0.0; (sr * 0.5) as usize];

        tx_out.write(&silence_settle);
        tx_out.write(&tone);
        tx_out.write(&silence_after);
    }

    fn carrier_edges(dcd_rx: &mut broadcast::Receiver<modem_api::DcdEvent>) -> Vec<bool> {
        // Collect DCD events: poll until the reader finishes
        // (loopback returns 0 after all data consumed, reader exits).
        let mut events = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            match dcd_rx.try_recv() {
                Ok(event) => events.push(event.carrier_detected),
                Err(broadcast::error::TryRecvError::Empty) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(broadcast::error::TryRecvError::Closed) => break,
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
            }
        }
        events
    }

    #[test]
    fn dcd_loopback_asserts_on_tone_deasserts_on_silence() {
        use twaudio::backend::loopback_pair;

        let (mut tx_out, rx_in) = loopback_pair(48000 * 4);
        write_tone_between_silences(&mut tx_out);

        let telem = Arc::new(Mutex::new(ChannelTelemetry::new()));
        let dcd_active = Arc::new(AtomicBool::new(false));
        let (dcd_tx, mut dcd_rx) = broadcast::channel::<modem_api::DcdEvent>(64);
        let shutdown = Arc::new(AtomicBool::new(false));

        // No demod consumers — just testing the reader's DCD output.
        let audio_outs: Vec<channel::Sender<Arc<[f32]>>> = vec![];

        // Run reader in a thread (it blocks on audio_in.read).
        let reader_shutdown = shutdown.clone();
        let reader = std::thread::spawn(move || {
            run_reader(
                "test-dcd".into(),
                48000,
                Box::new(rx_in),
                telem,
                dcd_active,
                dcd_tx,
                audio_outs,
                1, // mono
                reader_shutdown,
                50.0, // 50ms hold
                None,
            );
        });

        let events = carrier_edges(&mut dcd_rx);

        shutdown.store(true, Ordering::Relaxed);
        let _ = reader.join();

        // Should see at least assert (true) then deassert (false).
        assert!(
            events.contains(&true),
            "expected DCD assert edge, got: {events:?}"
        );
        assert!(
            events.contains(&false),
            "expected DCD deassert edge, got: {events:?}"
        );

        // First edge should be assert.
        assert!(events[0], "first DCD edge should be assert");
    }

    struct Recording {
        samples: Vec<f32>,
        shutdown: Arc<AtomicBool>,
    }

    impl AudioInput for Recording {
        fn read(&mut self, buf: &mut [f32]) -> usize {
            let n = buf.len().min(self.samples.len());
            buf[..n].copy_from_slice(&self.samples[..n]);
            self.samples.drain(..n);
            if self.samples.is_empty() {
                self.shutdown.store(true, Ordering::Relaxed);
            }
            n
        }
    }

    #[test]
    fn the_reader_does_not_hear_its_own_transmission() {
        let sr = 48000.0;
        let mut samples = vec![0.0; (sr * 2.0) as usize];
        samples.extend(
            (0..(sr * 0.5) as usize)
                .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr).sin()),
        );
        samples.extend(vec![0.0; (sr * 0.5) as usize]);
        let shutdown = Arc::new(AtomicBool::new(false));
        let dcd_active = Arc::new(AtomicBool::new(false));
        let (dcd_tx, mut dcd_rx) = broadcast::channel::<modem_api::DcdEvent>(64);

        run_reader(
            "test-keyed".into(),
            48000,
            Box::new(Recording {
                samples,
                shutdown: shutdown.clone(),
            }),
            Arc::new(Mutex::new(ChannelTelemetry::new())),
            dcd_active.clone(),
            dcd_tx,
            vec![],
            1,
            shutdown,
            50.0,
            Some(Arc::new(AtomicBool::new(true))),
        );

        let mut events = Vec::new();
        while let Ok(event) = dcd_rx.try_recv() {
            events.push(event.carrier_detected);
        }
        assert_eq!(events, Vec::<bool>::new());
        assert!(!dcd_active.load(Ordering::Relaxed));
    }
}
