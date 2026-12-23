//! The receive threads of a channel.
//!
//! Each channel has a dedicated OS thread (not async) that reads audio
//! samples and sends them to one demodulator thread per modulation.  A
//! demodulator thread demodulates the samples, runs the L2 decoders and
//! sends the decoded frames to the broadcast channel.
//!
//! AFSK is demodulated by several paths at once, which share their
//! conditioning stages.  Decoded frames are deduplicated across all paths.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

/// A bounded set of recently seen frames, for deduplication.
///
/// A circular buffer and a hash set give O(1) lookup with bounded memory.
/// When the set is full, the oldest entry is evicted.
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

use twaudio::backend::{AudioInput, Channels, StreamConfig};
use twaudio::iq_adapter::IqAdapter;
use twmodem::afsk::Decimation;
use twmodem::afsk::correlator::Detector;
use twmodem::channel::Samples;
use twmodem::channel::receive::Receiver;
use twmodem::iq::Iq;
use twmodem::pipeline::{CondSpec, CorrSpec, DiscSpec, Discriminator, PathSpec, TimingSpec};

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
            cond: CondSpec { dc_block: p.dc_block, agc: p.agc, pre_emphasis: p.pre_emphasis },
            corr: CorrSpec {
                window_len: ((default_window as f32) * p.window).round() as usize,
                mark_hz: 1200,
                space_hz: 2200,
            },
            disc: DiscSpec {
                discriminator: Discriminator::Correlator {
                    detector: Detector::Power,
                    space_gain: 1.0,
                },
                lowpass: false,
            },
            timing: TimingSpec { phase_correction: p.phase_correction, interpolate: false },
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
            Event::Decoded { framing, payload, corrections } => {
                emitter.pending_frames.push((framing, heard.modulation, corrections));
                emitter.emit(framing, payload, corrections, heard);
            }
            Event::Rejected(framing) => {
                emitter.pending_failures.push((framing, heard.modulation));
                crate::metrics::record_failed(
                    channel_id,
                    &framing.to_string(),
                    &heard.modulation.to_string(),
                );
            }
        }
    }
    emitter.flush_telemetry();
}

/// Returns the audio chunks that a demodulator thread receives from the
/// reader.  It ends when the reader has gone and everything it sent has
/// been received.  A demodulator thread does not check for shutdown itself:
/// the reader stops, and the demodulators finish the chunks that it sent.
fn chunks(audio_rx: &channel::Receiver<Arc<[f32]>>) -> impl Iterator<Item = Arc<[f32]>> + '_ {
    audio_rx.iter()
}

/// Run the demodulator thread for one channel and one modulation.
///
/// This runs on a dedicated OS thread (not async).  It receives audio
/// chunks from the reader, demodulates and decodes them, and sends the
/// frames to the broadcast channel.  A separate TX thread for the channel
/// handles transmission.
pub fn run_channel(
    channel_id: &str,
    modulation: &config::ModulationConfig,
    framings: &[config::Framing],
    stream: StreamConfig,
    audio_rx: &channel::Receiver<Arc<[f32]>>,
    frame_tx: broadcast::Sender<modem_api::Frame>,
    shared_telemetry: &Arc<Mutex<ChannelTelemetry>>,
) {
    let start_time = Instant::now();
    let sr = stream.sample_rate as f32;

    let mut receiver = match modulation {
        config::ModulationConfig::Afsk1200(paths) if !paths.is_empty() => {
            Receiver::afsk(&afsk_paths_to_specs(paths, sr), sr, framings)
        }
        _ => Receiver::new(modulation.modem(), sr, framings),
    };
    // I/Q adapter: converts real audio to complex baseband.
    let mut iq = match modulation {
        config::ModulationConfig::Qpsk(psk) | config::ModulationConfig::Oqpsk(psk) => {
            Some((IqAdapter::new(psk.baseband, sr), vec![Iq::default(); CHUNK_SIZE * 2]))
        }
        _ => None,
    };
    let heard_as = modulation.modulation_type();
    let mut emitter = FrameEmitter::new(channel_id.to_owned(), frame_tx, shared_telemetry.clone());

    for chunk in chunks(audio_rx) {
        let events = match &mut iq {
            Some((adapter, baseband)) => {
                let len = adapter.to_iq(&chunk, baseband);
                receiver.process(Samples::Iq(&baseband[..len]))
            }
            None => receiver.process(Samples::Real(&chunk)),
        };

        let (sig_rms, noise_rms) = {
            let t = shared_telemetry.lock().unwrap();
            (t.signal_rms, t.noise_rms)
        };

        let timestamp_ns = start_time.elapsed().as_nanos() as i64;

        emit_events(
            events,
            Heard { modulation: heard_as, sig_rms, noise_rms, timestamp_ns },
            channel_id,
            &mut emitter,
        );
    }
}

/// Run the audio reader thread for a channel.
///
/// The reader owns the audio device.  It runs one `SignalMeter` and one
/// `DcdTracker` for the channel, and sends the audio chunks to the
/// demodulator thread for each modulation via crossbeam channels.
///
/// Carrier detect is muted while `muted` is set.  A full-duplex channel,
/// which hears its own transmission, passes `None`.
#[allow(clippy::too_many_arguments)]
pub fn run_reader(
    channel_id: &str,
    stream: StreamConfig,
    mut audio_in: Box<dyn AudioInput>,
    shared_telemetry: &Mutex<ChannelTelemetry>,
    dcd_active: &AtomicBool,
    dcd_tx: &broadcast::Sender<modem_api::DcdEvent>,
    audio_outs: &[channel::Sender<Arc<[f32]>>],
    shutdown: &AtomicBool,
    dcd_hold_ms: f64,
    muted: Option<Arc<AtomicBool>>,
) {
    let sr = stream.sample_rate as f32;
    let start_time = Instant::now();
    let mut signal_meter = crate::signal_meter::SignalMeter::new(sr);
    let mut dcd_tracker = crate::dcd::DcdTracker::new(dcd_hold_ms, sr);
    let muted = muted.unwrap_or_default();

    let hw_channels = usize::from(stream.channels.count());
    let mut audio_buf = vec![0.0f32; CHUNK_SIZE * hw_channels];

    // Mono extraction buffer for SignalMeter (channel 0 only).
    let mut mono_buf = match stream.channels {
        Channels::Mono => None,
        Channels::Stereo => Some(vec![0.0f32; CHUNK_SIZE]),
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

        // The signal meter and DCD always use one channel of audio (channel
        // 0).
        let meter_samples = if let Some(ref mut mono) = mono_buf {
            let mono_len = n / hw_channels;
            for i in 0..mono_len {
                mono[i] = samples[i * hw_channels];
            }
            &mono[..mono_len]
        } else {
            samples
        };
        dcd_tracker.mute(muted.load(Ordering::Acquire));
        let dcd_edge = signal_meter.process_with_dcd(meter_samples, Some(&mut dcd_tracker));

        // Update the telemetry.  This is the only thread that writes these
        // fields.
        let snapshot = signal_meter.snapshot();
        {
            let mut telemetry = shared_telemetry.lock().unwrap();
            telemetry.signal_rms = snapshot.signal_rms;
            telemetry.noise_rms = snapshot.noise_rms;
            telemetry.occupancy = snapshot.occupancy;
            crate::metrics::record_snr(channel_id, telemetry.snr_db());
            crate::metrics::record_occupancy(channel_id, snapshot.occupancy);
        }

        if let Some(carrier_detected) = dcd_edge {
            dcd_active.store(carrier_detected, Ordering::Relaxed);
            let timestamp_ns = start_time.elapsed().as_nanos() as i64;
            // The telemetry was just written from the same snapshot.
            let snr_db = shared_telemetry.lock().unwrap().snr_db();
            let _ = dcd_tx.send(modem_api::DcdEvent {
                channel: channel_id.to_owned(),
                carrier_detected,
                signal_rms: snapshot.signal_rms,
                noise_rms: snapshot.noise_rms,
                snr_db,
                timestamp_ns,
            });
        }

        // Send the audio to every demodulator thread.
        let chunk: Arc<[f32]> = samples.into();
        for tx in audio_outs {
            let _ = tx.send(chunk.clone());
        }
    }
}

/// The conditions under which a frame was received: its modulation, the
/// signal and noise levels, and the time.
#[derive(Debug, Clone, Copy)]
struct Heard {
    modulation: config::Modulation,
    sig_rms: f64,
    noise_rms: f64,
    timestamp_ns: i64,
}

/// The state that a demodulator thread needs to emit frames, for
/// deduplication, collision detection, metrics, telemetry batching and
/// broadcast.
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
    fn emit(&mut self, framing: config::Framing, data: Bytes, rs_corrections: usize, heard: Heard) {
        let Heard { modulation, sig_rms, noise_rms, timestamp_ns } = heard;
        let hash = crate::collision::simple_hash(&data);
        if !self.recent.insert(hash) {
            return;
        }

        if self.collision_det.record_frame(timestamp_ns, &data) {
            self.shared_telemetry.lock().unwrap().collisions += 1;
            crate::metrics::record_collision(&self.channel_id);
        }

        crate::metrics::record_decoded(
            &self.channel_id,
            &framing.to_string(),
            &modulation.to_string(),
        );

        if self.last_frame_ns > 0 {
            let delta_ns = timestamp_ns - self.last_frame_ns;
            crate::metrics::record_inter_frame_time(&self.channel_id, delta_ns as f64 / 1e9);
        }
        self.last_frame_ns = timestamp_ns;

        if rs_corrections > 0 {
            crate::metrics::record_rs_corrections(&self.channel_id, rs_corrections as u64);
        }

        let snr_db = if noise_rms > 0.0 { 20.0 * (sig_rms / noise_rms).log10() } else { 0.0 };

        let _ = self.frame_tx.send(modem_api::Frame {
            channel: self.channel_id.clone(),
            framing: modem_api::Framing::from(framing).into(),
            modulation: modem_api::Modulation::from(modulation).into(),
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

    /// Add the pending frame and failure counts to the telemetry.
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
    mod shared;
    mod stereo;
    mod viterbi;

    use super::*;

    const MONO: StreamConfig = StreamConfig { sample_rate: 48000, channels: Channels::Mono };

    fn received(
        modulation: &config::ModulationConfig,
        framings: &[config::Framing],
        signal: &[f32],
        chunk: usize,
    ) -> Vec<modem_api::Frame> {
        let stream = StreamConfig { sample_rate: 48000, channels: modulation.audio_channels() };
        received_from(stream, modulation, framings, signal, chunk)
    }

    fn received_from(
        stream: StreamConfig,
        modulation: &config::ModulationConfig,
        framings: &[config::Framing],
        signal: &[f32],
        chunk: usize,
    ) -> Vec<modem_api::Frame> {
        let (audio_tx, audio_rx) = channel::unbounded();
        for samples in signal.chunks(chunk) {
            audio_tx.send(Arc::from(samples)).unwrap();
        }
        drop(audio_tx);
        let (frame_tx, mut frame_rx) = broadcast::channel(16);
        run_channel(
            "test",
            modulation,
            framings,
            stream,
            &audio_rx,
            frame_tx,
            &Arc::new(Mutex::new(ChannelTelemetry::new())),
        );
        std::iter::from_fn(|| frame_rx.try_recv().ok()).collect()
    }

    #[test]
    fn demod_thread_does_not_write_signal_telemetry() {
        // The audio channel is already closed, so run_channel exits without
        // writing the signal fields.
        let (tx, rx) = channel::bounded::<Arc<[f32]>>(1);
        drop(tx); // close immediately

        let telem = Arc::new(Mutex::new(ChannelTelemetry::new()));
        let (frame_tx, _) = broadcast::channel(16);

        run_channel(
            "test",
            &config::ModulationConfig::Afsk1200(vec![]),
            &[config::Framing::Hdlc],
            MONO,
            &rx,
            frame_tx,
            &telem,
        );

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
        // Both received the same Arc, so the samples were not copied.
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
        // Collect DCD events until the reader exits and closes the channel,
        // or for at most 5 seconds.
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

        // There are no demodulators, because this test is only of the
        // reader's DCD output.
        let audio_outs: Vec<channel::Sender<Arc<[f32]>>> = vec![];

        // Run reader in a thread (it blocks on audio_in.read).
        let reader_shutdown = shutdown.clone();
        let reader = std::thread::spawn(move || {
            run_reader(
                "test-dcd",
                MONO,
                Box::new(rx_in),
                &telem,
                &dcd_active,
                &dcd_tx,
                &audio_outs,
                &reader_shutdown,
                50.0, // 50ms hold
                None,
            );
        });

        let events = carrier_edges(&mut dcd_rx);

        shutdown.store(true, Ordering::Relaxed);
        let _ = reader.join();

        // There should be at least an assert edge and a deassert edge.
        assert!(events.contains(&true), "expected DCD assert edge, got: {events:?}");
        assert!(events.contains(&false), "expected DCD deassert edge, got: {events:?}");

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
            "test-keyed",
            MONO,
            Box::new(Recording { samples, shutdown: shutdown.clone() }),
            &Mutex::new(ChannelTelemetry::new()),
            &dcd_active,
            &dcd_tx,
            &[],
            &shutdown,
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
