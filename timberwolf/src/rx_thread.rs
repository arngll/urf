//! The receive threads of a channel.
//!
//! Each channel has a dedicated OS thread (not async) that reads audio
//! samples and sends them to one demodulator thread per modulation.  A
//! demodulator thread demodulates the samples, runs the L2 decoders and
//! sends the decoded frames to the broadcast channel.
//!
//! AFSK is demodulated by several paths at once, which share their
//! conditioning stages.  Decoded frames are deduplicated across all paths
//! and all of the channel's receivers.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Result;
use bytes::Bytes;
use tokio::sync::broadcast;

use twaudio::backend::{Channels, StreamConfig};
use twaudio::iq_adapter::IqAdapter;
use twmodem::afsk::Decimation;
use twmodem::afsk::correlator::Detector;
use twmodem::channel::Samples;
use twmodem::channel::receive::{Receiver, Receptions};
use twmodem::iq::Iq;
use twmodem::pipeline::{CondSpec, CorrSpec, DiscSpec, Discriminator, PathSpec, TimingSpec};

use crate::card::{Card, Read};
use crate::clock::Clock;
use crate::config;
use crate::sync::{AtomicBool, Mutex, channel};
use crate::telemetry::ChannelTelemetry;

const CHUNK_SIZE: usize = 1024;
const READ_POLL: Duration = Duration::from_millis(1);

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

#[derive(Clone)]
pub struct Chunk {
    samples: Arc<[f32]>,
    muted: bool,
}

impl Chunk {
    fn read(samples: &[f32], muted: bool) -> Self {
        let samples = if muted { vec![0.0; samples.len()].into() } else { samples.into() };
        Self { samples, muted }
    }
}

pub struct ReaderEnd {
    audio: channel::Sender<Chunk>,
    data_detected: Arc<AtomicBool>,
}

pub struct DemodulatorEnd {
    audio: channel::Receiver<Chunk>,
    data_detected: Arc<AtomicBool>,
}

pub fn demodulator_link(chunks: usize) -> (ReaderEnd, DemodulatorEnd) {
    let (audio_tx, audio_rx) = channel::bounded(chunks);
    let data_detected = Arc::new(AtomicBool::new(false));
    (
        ReaderEnd { audio: audio_tx, data_detected: Arc::clone(&data_detected) },
        DemodulatorEnd { audio: audio_rx, data_detected },
    )
}

#[cfg(test)]
impl DemodulatorEnd {
    pub(crate) fn holding(signal: &[f32], chunk: usize) -> Self {
        let (reader_end, demodulator_end) = demodulator_link(signal.len().div_ceil(chunk));
        for samples in signal.chunks(chunk) {
            reader_end.audio.send(Chunk { samples: samples.into(), muted: false }).unwrap();
        }
        demodulator_end
    }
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
            Event::Decoded { framing, payload, corrections, .. } => {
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
fn chunks(audio: &channel::Receiver<Chunk>) -> impl Iterator<Item = Chunk> + '_ {
    audio.iter()
}

pub struct Receiving {
    pub channel_id: String,
    pub framings: Vec<config::Framing>,
    pub stream: StreamConfig,
    pub receptions: Receptions,
}

/// Run the demodulator thread for one channel and one modulation.
///
/// This runs on a dedicated OS thread (not async).  It receives audio
/// chunks from the reader, demodulates and decodes them, and sends the
/// frames to the broadcast channel.  A separate TX thread for the channel
/// handles transmission.
pub fn run_channel(
    channel: &Receiving,
    modulation: &config::ModulationConfig,
    demodulator_end: &DemodulatorEnd,
    frame_tx: broadcast::Sender<modem_api::Frame>,
    shared_telemetry: &Arc<Mutex<ChannelTelemetry>>,
) {
    let Receiving { channel_id, framings, stream, receptions } = channel;
    let sr = stream.sample_rate as f32;

    let receiver = match modulation {
        config::ModulationConfig::Afsk1200(paths) if !paths.is_empty() => {
            Receiver::afsk(&afsk_paths_to_specs(paths, sr), sr, framings)
        }
        _ => Receiver::new(modulation.modem(), sr, framings),
    };
    let mut receiver = receiver.sharing(receptions.clone());
    // I/Q adapter: converts real audio to complex baseband.
    let mut iq = match modulation {
        config::ModulationConfig::Qpsk(psk) | config::ModulationConfig::Oqpsk(psk) => {
            Some((IqAdapter::new(psk.baseband, sr), vec![Iq::default(); CHUNK_SIZE * 2]))
        }
        _ => None,
    };
    let audio_channels = modulation.audio_channels();
    let mut first_channel = Vec::new();
    let heard_as = modulation.modulation_type();
    let mut emitter = FrameEmitter::new(channel_id.clone(), frame_tx, shared_telemetry.clone());

    for chunk in chunks(&demodulator_end.audio) {
        let audio = stream.channels.narrow(audio_channels, &chunk.samples, &mut first_channel);
        let events = match &mut iq {
            Some((adapter, baseband)) => {
                let len = adapter.to_iq(audio, baseband);
                receiver.process(Samples::Iq(&baseband[..len]))
            }
            None => receiver.process(Samples::Real(audio)),
        };
        if chunk.muted {
            receiver.forget_transitions();
        }
        demodulator_end.data_detected.store(receiver.detects_data(), Ordering::Relaxed);

        let (sig_rms, noise_rms, timestamp_ns) = {
            let t = shared_telemetry.lock().unwrap();
            (t.signal_rms, t.noise_rms, t.uptime_ns())
        };

        emit_events(
            events,
            Heard { modulation: heard_as, sig_rms, noise_rms, timestamp_ns },
            channel_id,
            &mut emitter,
        );
    }
}

struct CarrierDetect<'a> {
    channel_id: &'a str,
    active: &'a AtomicBool,
    events: &'a broadcast::Sender<modem_api::DcdEvent>,
    telemetry: &'a Mutex<ChannelTelemetry>,
}

impl CarrierDetect<'_> {
    fn report(&self, carrier_detected: bool) {
        self.active.store(carrier_detected, Ordering::Relaxed);
        let event = {
            let telemetry = self.telemetry.lock().unwrap();
            modem_api::DcdEvent {
                channel: self.channel_id.to_owned(),
                carrier_detected,
                signal_rms: telemetry.signal_rms,
                noise_rms: telemetry.noise_rms,
                snr_db: telemetry.snr_db(),
                timestamp_ns: telemetry.uptime_ns(),
            }
        };
        let _ = self.events.send(event);
    }
}

impl Drop for CarrierDetect<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.active.store(true, Ordering::Relaxed);
        }
    }
}

/// Run the audio reader thread for a channel.
///
/// The reader owns the sound card.  It runs one `SignalMeter` and one
/// `DcdTracker` for the channel, and sends the audio chunks to the
/// demodulator thread for each modulation via crossbeam channels.
///
/// Carrier detect is muted while `muted` is set.  A full-duplex channel,
/// which hears its own transmission, passes `None`.
#[allow(clippy::too_many_arguments)]
pub fn run_reader(
    channel_id: &str,
    stream: StreamConfig,
    mut card: Card,
    clock: &mut dyn Clock,
    shared_telemetry: &Mutex<ChannelTelemetry>,
    dcd_active: &AtomicBool,
    dcd_tx: &broadcast::Sender<modem_api::DcdEvent>,
    demodulators: &[ReaderEnd],
    shutdown: &AtomicBool,
    dcd_hold_ms: f64,
    muted: Option<Arc<AtomicBool>>,
) -> Result<()> {
    let sr = stream.sample_rate as f32;
    let mut signal_meter = crate::signal_meter::SignalMeter::new(sr);
    let mut dcd_tracker = crate::dcd::DcdTracker::new(dcd_hold_ms, sr);
    let muted = muted.unwrap_or_default();
    let carrier = CarrierDetect {
        channel_id,
        active: dcd_active,
        events: dcd_tx,
        telemetry: shared_telemetry,
    };

    let mut audio_buf = vec![0.0f32; CHUNK_SIZE * usize::from(stream.channels.count())];

    // Mono extraction buffer for SignalMeter (channel 0 only).
    let mut mono_buf = Vec::with_capacity(CHUNK_SIZE);

    loop {
        if shutdown.load(Ordering::Relaxed) {
            return Ok(());
        }
        let count = match card.read(&mut audio_buf, &*clock)? {
            Read::Samples(count) => count,
            Read::Nothing => {
                clock.sleep(READ_POLL);
                continue;
            }
            Read::Stalled => {
                if let Some(busy) = dcd_tracker.deafen() {
                    carrier.report(busy);
                }
                continue;
            }
        };

        let samples = &audio_buf[..count];

        // The signal meter and DCD always use one channel of audio (channel
        // 0).
        let meter_samples = stream.channels.narrow(Channels::Mono, samples, &mut mono_buf);
        let is_muted = muted.load(Ordering::Acquire);
        dcd_tracker.mute(is_muted);
        let data_detected =
            demodulators.iter().any(|end| end.data_detected.load(Ordering::Relaxed));
        let dcd_edges =
            signal_meter.process_with_dcd(meter_samples, data_detected, Some(&mut dcd_tracker));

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

        for carrier_detected in dcd_edges {
            carrier.report(carrier_detected);
        }

        // Send the audio to every demodulator thread.
        let chunk = Chunk::read(samples, is_muted);
        for end in demodulators {
            let _ = end.audio.send(chunk.clone());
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
/// metrics, telemetry batching and broadcast.
struct FrameEmitter {
    channel_id: String,
    frame_tx: broadcast::Sender<modem_api::Frame>,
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
            shared_telemetry,
            pending_frames: Vec::new(),
            pending_failures: Vec::new(),
        }
    }

    /// Emit a decoded frame.
    fn emit(
        &mut self,
        framing: config::Framing,
        data: Bytes,
        rs_corrections: Option<usize>,
        heard: Heard,
    ) {
        let Heard { modulation, sig_rms, noise_rms, timestamp_ns } = heard;
        let corrected = rs_corrections.unwrap_or(0);
        self.pending_frames.push((framing, modulation, corrected));

        let arrival = self.shared_telemetry.lock().unwrap().record_arrival(timestamp_ns, &data);
        if arrival.collided {
            crate::metrics::record_collision(&self.channel_id);
        }

        crate::metrics::record_decoded(
            &self.channel_id,
            &framing.to_string(),
            &modulation.to_string(),
        );

        if let Some(interval) = arrival.since_last {
            crate::metrics::record_inter_frame_time(&self.channel_id, interval.as_secs_f64());
        }

        if corrected > 0 {
            crate::metrics::record_rs_corrections(&self.channel_id, corrected as u64);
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
                rs_corrections: rs_corrections.and_then(|count| u32::try_from(count).ok()),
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
    mod carrier;
    mod data;
    mod diversity;
    mod dsss;
    mod emitter;
    mod keyed;
    mod ldpc;
    mod panicking;
    mod quadrants;
    mod shared;
    mod silence;
    mod stall;
    mod stereo;
    mod timestamps;
    mod viterbi;

    use std::ops::Range;

    use super::*;
    use crate::card::AudioStreams;
    use crate::clock::SystemClock;
    use twaudio::backend::AudioInput;

    const MONO: StreamConfig = StreamConfig { sample_rate: 48000, channels: Channels::Mono };

    fn hdlc_octets(frame: &[u8]) -> Vec<u8> {
        let mut octets = vec![0; 1024];
        let len = twl2::hdlc_encode::hdlc_encode(frame, &mut octets).unwrap();
        octets.truncate(len);
        octets
    }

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
        received_by_all(stream, std::slice::from_ref(modulation), framings, signal, chunk)
    }

    fn receiving(stream: StreamConfig, framings: &[config::Framing]) -> Receiving {
        Receiving {
            channel_id: "test".to_owned(),
            framings: framings.to_vec(),
            stream,
            receptions: Receptions::default(),
        }
    }

    fn received_by_all(
        stream: StreamConfig,
        modulations: &[config::ModulationConfig],
        framings: &[config::Framing],
        signal: &[f32],
        chunk: usize,
    ) -> Vec<modem_api::Frame> {
        let channel = receiving(stream, framings);
        let telemetry = Arc::new(Mutex::new(ChannelTelemetry::new()));
        let (frame_tx, mut frame_rx) = broadcast::channel(16);
        for modulation in modulations {
            let held = DemodulatorEnd::holding(signal, chunk);
            run_channel(&channel, modulation, &held, frame_tx.clone(), &telemetry);
        }
        std::iter::from_fn(|| frame_rx.try_recv().ok()).collect()
    }

    #[test]
    fn the_shortest_window_at_the_lowest_sample_rate_is_three_samples() {
        let path = config::AfskPathConfig {
            pre_emphasis: false,
            dc_block: false,
            agc: false,
            window: *config::WINDOWS.start(),
            phase_correction: 0.07,
        };
        let specs = afsk_paths_to_specs(&[path], config::LOWEST_SAMPLE_RATE as f32);
        assert_eq!(specs[0].corr.window_len, 3);
    }

    #[test]
    fn demod_thread_does_not_write_signal_telemetry() {
        // The audio channel is already closed, so run_channel exits without
        // writing the signal fields.
        let (reader_end, demodulator_end) = demodulator_link(1);
        drop(reader_end); // close immediately

        let telem = Arc::new(Mutex::new(ChannelTelemetry::new()));
        let (frame_tx, _) = broadcast::channel(16);

        run_channel(
            &receiving(MONO, &[config::Framing::Hdlc]),
            &config::ModulationConfig::Afsk1200(vec![]),
            &demodulator_end,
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

    fn card(input: impl AudioInput) -> Card {
        let mut streams = Some(AudioStreams {
            output: Box::new(twaudio::backend::loopback_pair(1).0),
            input: Box::new(input),
        });
        Card::open("test", "hw:1,0", std::time::Instant::now(), move || {
            streams.take().ok_or_else(|| anyhow::anyhow!("the card is gone"))
        })
        .unwrap()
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
        let demodulators: Vec<ReaderEnd> = vec![];

        // Run reader in a thread (it blocks on audio_in.read).
        let reader_shutdown = shutdown.clone();
        let reader = std::thread::spawn(move || {
            run_reader(
                "test-dcd",
                MONO,
                card(rx_in),
                &mut SystemClock,
                &telem,
                &dcd_active,
                &dcd_tx,
                &demodulators,
                &reader_shutdown,
                50.0, // 50ms hold
                None,
            )
            .unwrap();
        });

        let events = carrier_edges(&mut dcd_rx);

        shutdown.store(true, Ordering::Relaxed);
        let _ = reader.join();

        // There should be at least an assert edge and a deassert edge.
        assert!(events.contains(&true), "expected DCD assert edge, got: {events:?}");
        assert!(events.contains(&false), "expected DCD deassert edge, got: {events:?}");

        assert_eq!(events[..3], [false, true, false]);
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

    struct Keyed {
        recording: Recording,
        position: usize,
        transmission: Range<usize>,
        muted: Arc<AtomicBool>,
    }

    impl AudioInput for Keyed {
        fn read(&mut self, buf: &mut [f32]) -> usize {
            self.muted.store(self.transmission.contains(&self.position), Ordering::Release);
            let count = self.recording.read(buf);
            self.position += count;
            count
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
        let muted = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));
        let dcd_active = Arc::new(AtomicBool::new(false));
        let (dcd_tx, mut dcd_rx) = broadcast::channel::<modem_api::DcdEvent>(64);

        run_reader(
            "test-keyed",
            MONO,
            card(Keyed {
                transmission: 48 * CHUNK_SIZE..samples.len(),
                recording: Recording { samples, shutdown: shutdown.clone() },
                position: 0,
                muted: muted.clone(),
            }),
            &mut SystemClock,
            &Mutex::new(ChannelTelemetry::new()),
            &dcd_active,
            &dcd_tx,
            &[],
            &shutdown,
            50.0,
            Some(muted),
        )
        .unwrap();

        let mut events = Vec::new();
        while let Ok(event) = dcd_rx.try_recv() {
            events.push(event.carrier_detected);
        }
        assert_eq!(events, [false]);
        assert!(!dcd_active.load(Ordering::Relaxed));
    }
}
