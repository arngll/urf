#![allow(dead_code)]
//! Per-channel processing thread.
//!
//! Each channel runs a dedicated OS thread (not async) that reads
//! audio samples, runs the modem demodulator, fans out to L2 decoders,
//! and sends decoded frames to the broadcast channel.
//!
//! AFSK uses pipeline diversity: multiple demod paths with shared
//! conditioning stages, deduplicating decoded frames across all paths.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bytes::Bytes;
use tokio::sync::broadcast;

use twaudio::backend::AudioInput;
use twl2::fx25::Fx25Decoder;
use twl2::hdlc::HdlcDecoder;
use twl2::il2p::Il2pDecoder;
use twmodem::g3ruh::G3ruh9600Demod;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{CondSpec, CorrSpec, PathSpec, Pipeline, TimingSpec};

use crate::config;
use crate::proto;
use crate::telemetry::ChannelTelemetry;

const CHUNK_SIZE: usize = 1024;
const HDLC_BUF_SIZE: usize = 4096;

/// Map config modulation to proto modulation.
fn proto_modulation(m: config::Modulation) -> proto::Modulation {
    match m {
        config::Modulation::Afsk1200 => proto::Modulation::Afsk1200,
        config::Modulation::G3ruh9600 => proto::Modulation::G3ruh9600,
        config::Modulation::Qpsk => proto::Modulation::Qpsk,
        config::Modulation::Oqpsk => proto::Modulation::Oqpsk,
    }
}

/// Build the standard AFSK diversity path specs for a given sample rate.
///
/// Six paths across two conditioning groups (flat, de-emphasized),
/// three correlator widths, and varying phase corrections.  This is
/// the set that produced 983/~1000 on WA8LMF Track 1.
fn afsk_diversity_specs(sample_rate: f32) -> Vec<PathSpec> {
    let window_default = (sample_rate / 1200.0) as usize;
    let window_wide = ((sample_rate / 1200.0) * 1.5) as usize;
    let window_long = ((sample_rate / 1200.0) * 1.25) as usize;

    let flat = CondSpec {
        dc_block: false,
        agc: false,
        pre_emphasis: false,
    };
    let deemph = CondSpec {
        dc_block: false,
        agc: false,
        pre_emphasis: true,
    };

    vec![
        // Flat conditioning, default correlator, two timing corrections.
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: window_default,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: window_default,
            },
            timing: TimingSpec {
                phase_correction: 0.10,
            },
        },
        // Flat, wide correlator.
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: window_wide,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
        // Flat, long correlator.
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: window_long,
            },
            timing: TimingSpec {
                phase_correction: 0.05,
            },
        },
        // De-emphasized conditioning group.
        PathSpec {
            cond: deemph.clone(),
            corr: CorrSpec {
                window_len: window_default,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
        PathSpec {
            cond: deemph.clone(),
            corr: CorrSpec {
                window_len: window_long,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
    ]
}

/// Per-path L2 decoder state.
struct PathDecoders {
    nrzi: NrziDecoder,
    hdlc: Option<HdlcDecoder>,
    fx25: Option<Fx25Decoder>,
    il2p: Option<Il2pDecoder>,
    hdlc_buf: [u8; HDLC_BUF_SIZE],
}

impl PathDecoders {
    fn new(framings: &[config::Framing]) -> Self {
        Self {
            nrzi: NrziDecoder::new(),
            hdlc: framings
                .contains(&config::Framing::Hdlc)
                .then(HdlcDecoder::new),
            fx25: framings
                .contains(&config::Framing::Fx25)
                .then(Fx25Decoder::new),
            il2p: framings
                .contains(&config::Framing::Il2p)
                .then(Il2pDecoder::new),
            hdlc_buf: [0u8; HDLC_BUF_SIZE],
        }
    }
}

/// Run the processing loop for one channel and one modulation.
///
/// This runs on a dedicated OS thread (not async). It reads audio,
/// demodulates, decodes, and sends frames to the broadcast channel.
pub fn run_channel(
    channel_id: String,
    modulation: config::ModulationConfig,
    framings: Vec<config::Framing>,
    sample_rate: u32,
    audio_in: Box<dyn AudioInput>,
    frame_tx: broadcast::Sender<proto::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
) {
    match modulation {
        config::ModulationConfig::Afsk1200 => {
            run_afsk_pipeline(
                channel_id,
                framings,
                sample_rate,
                audio_in,
                frame_tx,
                shared_telemetry,
            );
        }
        config::ModulationConfig::G3ruh9600 => {
            run_g3ruh(
                channel_id,
                framings,
                sample_rate,
                audio_in,
                frame_tx,
                shared_telemetry,
            );
        }
        config::ModulationConfig::Qpsk(_) | config::ModulationConfig::Oqpsk(_) => {
            tracing::warn!(
                channel = %channel_id,
                "PSK processing not yet wired into daemon — RX only via O-QPSK demod crate"
            );
            // TODO: wire PSK demod into processing loop with I/Q adapter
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
    sample_rate: u32,
    mut audio_in: Box<dyn AudioInput>,
    frame_tx: broadcast::Sender<proto::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
) {
    let start_time = Instant::now();
    let sr = sample_rate as f32;

    let specs = afsk_diversity_specs(sr);
    let mut pipeline = Pipeline::from_specs(&specs, sr);
    let num_paths = pipeline.num_paths();

    // Per-path L2 decoders.
    let mut paths: Vec<PathDecoders> = (0..num_paths)
        .map(|_| PathDecoders::new(&framings))
        .collect();

    let mut signal_meter = crate::signal_meter::SignalMeter::new(sr);
    let mut recent_frames: HashSet<Vec<u8>> = HashSet::new();
    let mut audio_buf = [0.0f32; CHUNK_SIZE];

    loop {
        let n = audio_in.read(&mut audio_buf);
        if n == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }

        let samples = &audio_buf[..n];
        signal_meter.process(samples);

        let path_syms = pipeline.process(samples);

        let mut telemetry = shared_telemetry.lock().unwrap();
        let sig = signal_meter.snapshot();
        telemetry.signal_rms = sig.signal_rms;
        telemetry.noise_rms = sig.noise_rms;
        telemetry.occupancy = sig.occupancy;

        let timestamp_ns = start_time.elapsed().as_nanos() as i64;

        for (path_idx, syms) in path_syms.iter().enumerate() {
            let pd = &mut paths[path_idx];

            for &sym in syms {
                let nrzi_bit = pd.nrzi.decode(sym);

                // HDLC.
                if let Some(ref mut h) = pd.hdlc {
                    match h.push_bit(nrzi_bit, &mut pd.hdlc_buf) {
                        Ok(Some(frame)) => {
                            telemetry.record_frame(
                                config::Framing::Hdlc,
                                config::Modulation::Afsk1200,
                                0,
                            );
                            emit_frame(
                                &channel_id,
                                proto::Framing::Hdlc,
                                proto::Modulation::Afsk1200,
                                frame,
                                timestamp_ns,
                                &frame_tx,
                                &mut recent_frames,
                            );
                        }
                        Ok(None) => {}
                        Err(_) => {
                            telemetry.record_failure(
                                config::Framing::Hdlc,
                                config::Modulation::Afsk1200,
                            );
                            *h = HdlcDecoder::new();
                        }
                    }
                }

                // FX.25.
                if let Some(ref mut f) = pd.fx25 {
                    match f.push_bit(nrzi_bit) {
                        Ok(Some(frame)) => {
                            telemetry.record_frame(
                                config::Framing::Fx25,
                                config::Modulation::Afsk1200,
                                0,
                            );
                            emit_frame(
                                &channel_id,
                                proto::Framing::Fx25,
                                proto::Modulation::Afsk1200,
                                frame,
                                timestamp_ns,
                                &frame_tx,
                                &mut recent_frames,
                            );
                        }
                        Ok(None) => {}
                        Err(_) => {
                            telemetry.record_failure(
                                config::Framing::Fx25,
                                config::Modulation::Afsk1200,
                            );
                        }
                    }
                }

                // IL2P (raw symbols, no NRZI).
                if let Some(ref mut i) = pd.il2p {
                    match i.push_bit(sym) {
                        Ok(Some(frame)) => {
                            telemetry.record_frame(
                                config::Framing::Il2p,
                                config::Modulation::Afsk1200,
                                0,
                            );
                            emit_frame(
                                &channel_id,
                                proto::Framing::Il2p,
                                proto::Modulation::Afsk1200,
                                frame.data,
                                timestamp_ns,
                                &frame_tx,
                                &mut recent_frames,
                            );
                        }
                        Ok(None) => {}
                        Err(_) => {
                            telemetry.record_failure(
                                config::Framing::Il2p,
                                config::Modulation::Afsk1200,
                            );
                        }
                    }
                }
            }
        }
    }
}

/// G3RUH 9600 processing (single path).
fn run_g3ruh(
    channel_id: String,
    framings: Vec<config::Framing>,
    sample_rate: u32,
    mut audio_in: Box<dyn AudioInput>,
    frame_tx: broadcast::Sender<proto::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
) {
    let start_time = Instant::now();
    let sr = sample_rate as f32;
    let modulation = config::Modulation::G3ruh9600;

    let mut demod = G3ruh9600Demod::new(sr);
    let mut descrambler = G3ruhDescrambler::new();
    let mut pd = PathDecoders::new(&framings);
    let mut signal_meter = crate::signal_meter::SignalMeter::new(sr);
    let mut recent_frames: HashSet<Vec<u8>> = HashSet::new();
    let mut audio_buf = [0.0f32; CHUNK_SIZE];

    loop {
        let n = audio_in.read(&mut audio_buf);
        if n == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }

        let samples = &audio_buf[..n];
        signal_meter.process(samples);

        let symbols = demod.process(samples);

        let mut telemetry = shared_telemetry.lock().unwrap();
        let sig = signal_meter.snapshot();
        telemetry.signal_rms = sig.signal_rms;
        telemetry.noise_rms = sig.noise_rms;
        telemetry.occupancy = sig.occupancy;

        let timestamp_ns = start_time.elapsed().as_nanos() as i64;

        for sym in symbols {
            let descrambled = descrambler.descramble_bit(sym);
            let nrzi_bit = pd.nrzi.decode(descrambled);

            // HDLC.
            if let Some(ref mut h) = pd.hdlc {
                match h.push_bit(nrzi_bit, &mut pd.hdlc_buf) {
                    Ok(Some(frame)) => {
                        telemetry.record_frame(config::Framing::Hdlc, modulation, 0);
                        emit_frame(
                            &channel_id,
                            proto::Framing::Hdlc,
                            proto::Modulation::G3ruh9600,
                            frame,
                            timestamp_ns,
                            &frame_tx,
                            &mut recent_frames,
                        );
                    }
                    Ok(None) => {}
                    Err(_) => {
                        telemetry.record_failure(config::Framing::Hdlc, modulation);
                        *h = HdlcDecoder::new();
                    }
                }
            }

            // FX.25.
            if let Some(ref mut f) = pd.fx25 {
                match f.push_bit(nrzi_bit) {
                    Ok(Some(frame)) => {
                        telemetry.record_frame(config::Framing::Fx25, modulation, 0);
                        emit_frame(
                            &channel_id,
                            proto::Framing::Fx25,
                            proto::Modulation::G3ruh9600,
                            frame,
                            timestamp_ns,
                            &frame_tx,
                            &mut recent_frames,
                        );
                    }
                    Ok(None) => {}
                    Err(_) => {
                        telemetry.record_failure(config::Framing::Fx25, modulation);
                    }
                }
            }

            // IL2P (raw symbols, no NRZI).
            if let Some(ref mut i) = pd.il2p {
                match i.push_bit(sym) {
                    Ok(Some(frame)) => {
                        telemetry.record_frame(config::Framing::Il2p, modulation, 0);
                        emit_frame(
                            &channel_id,
                            proto::Framing::Il2p,
                            proto::Modulation::G3ruh9600,
                            frame.data,
                            timestamp_ns,
                            &frame_tx,
                            &mut recent_frames,
                        );
                    }
                    Ok(None) => {}
                    Err(_) => {
                        telemetry.record_failure(config::Framing::Il2p, modulation);
                    }
                }
            }
        }
    }
}

/// Emit a frame to the broadcast channel, deduplicating by content.
fn emit_frame(
    channel_id: &str,
    framing: proto::Framing,
    modulation: proto::Modulation,
    data: Bytes,
    timestamp_ns: i64,
    frame_tx: &broadcast::Sender<proto::Frame>,
    recent: &mut HashSet<Vec<u8>>,
) {
    let key = data.to_vec();
    if !recent.insert(key) {
        return;
    }

    // Bound the dedup set size.
    if recent.len() > 1000 {
        recent.clear();
    }

    // OTel metrics (no-op if telemetry disabled).
    crate::metrics::record_decoded(
        channel_id,
        &format!("{:?}", framing),
        &format!("{:?}", modulation),
    );

    let _ = frame_tx.send(proto::Frame {
        channel: channel_id.into(),
        framing: framing.into(),
        modulation: modulation.into(),
        payload: data.to_vec(),
        signal: None, // TODO: populate from AGC/noise estimator
        timestamp_ns,
    });
}
