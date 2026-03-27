//! Per-channel processing thread.
//!
//! Each channel runs a dedicated OS thread (not async) that reads
//! audio samples, runs the modem demodulator, fans out to L2 decoders,
//! and sends decoded frames to the broadcast channel.
//!
//! AFSK uses pipeline diversity: multiple demod paths with shared
//! conditioning stages, deduplicating decoded frames across all paths.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
use twl2::fx25::Fx25Decoder;
use twl2::fx25_encode::fx25_encode;
use twl2::hdlc::HdlcDecoder;
use twl2::hdlc_encode::hdlc_encode;
use twl2::ieee802154::{Ieee802154Decoder, Ieee802154Encoder};
use twl2::il2p::Il2pDecoder;
use twl2::il2p_encode::il2p_encode;
use twmodem::g3ruh::G3ruh9600Demod;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::iq::Iq;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{CondSpec, CorrSpec, PathSpec, Pipeline, TimingSpec};
use twmodem::psk::OqpskDemodBuilder;
use twmodem::psk::dsss;
use twmodem::psk::viterbi::ViterbiDecoder;

use twl2::DecodedFrame;

use crate::collision::CollisionDetector;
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

/// Convert user-configured AFSK paths to pipeline PathSpecs.
fn afsk_paths_to_specs(paths: &[config::AfskPathConfig], sample_rate: f32) -> Vec<PathSpec> {
    let default_window = (sample_rate / 1200.0) as usize;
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
            },
            timing: TimingSpec {
                phase_correction: p.phase_correction,
            },
        })
        .collect()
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

/// Run the RX processing loop for one channel and one modulation.
///
/// This runs on a dedicated OS thread (not async). It reads audio,
/// demodulates, decodes, and sends frames to the broadcast channel.
/// TX is handled by a separate per-channel TX thread.
#[allow(clippy::too_many_arguments)]
pub fn run_channel(
    channel_id: String,
    modulation: config::ModulationConfig,
    framings: Vec<config::Framing>,
    sample_rate: u32,
    audio_rx: crossbeam_channel::Receiver<Arc<[f32]>>,
    frame_tx: broadcast::Sender<proto::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
    shutdown: Arc<AtomicBool>,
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
                shutdown,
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
                shutdown,
            );
        }
        config::ModulationConfig::Qpsk(ref psk) | config::ModulationConfig::Oqpsk(ref psk) => {
            let q_offset = match &modulation {
                config::ModulationConfig::Oqpsk(_) => 0.5,
                _ => 0.0,
            };
            run_psk(
                channel_id,
                framings,
                sample_rate,
                psk.clone(),
                q_offset,
                modulation.modulation_type(),
                audio_rx,
                frame_tx,
                shared_telemetry,
                shutdown,
            );
        }
    }
}

/// AFSK processing with pipeline diversity.
///
/// Multiple demod paths share conditioning and correlator stages.
/// Each path has its own NRZI decoder and L2 decoders.  Frames are
/// deduplicated across all paths.
#[allow(clippy::too_many_arguments)]
fn run_afsk_pipeline(
    channel_id: String,
    framings: Vec<config::Framing>,
    custom_paths: &[config::AfskPathConfig],
    sample_rate: u32,
    audio_rx: crossbeam_channel::Receiver<Arc<[f32]>>,
    frame_tx: broadcast::Sender<proto::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
    shutdown: Arc<AtomicBool>,
) {
    let start_time = Instant::now();
    let sr = sample_rate as f32;

    let specs = if custom_paths.is_empty() {
        afsk_diversity_specs(sr)
    } else {
        afsk_paths_to_specs(custom_paths, sr)
    };
    let mut pipeline = Pipeline::from_specs(&specs, sr);
    let num_paths = pipeline.num_paths();

    // Per-path L2 decoders.
    let mut paths: Vec<PathDecoders> = (0..num_paths)
        .map(|_| PathDecoders::new(&framings))
        .collect();

    let mut recent_frames = RecentFrames::new(1000);
    let mut last_frame_ns: i64 = 0;
    let mut collision_det = CollisionDetector::new(50);

    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        let chunk = match audio_rx.recv() {
            Ok(c) => c,
            Err(_) => break, // reader shut down
        };
        let samples = &*chunk;

        let path_syms = pipeline.process(samples);

        // Read signal levels from telemetry (written by reader thread).
        let (sig_rms, noise_rms) = {
            let t = shared_telemetry.lock().unwrap();
            (t.signal_rms, t.noise_rms)
        };

        let timestamp_ns = start_time.elapsed().as_nanos() as i64;

        let mut pending_frames: Vec<(config::Framing, config::Modulation, usize)> = Vec::new();
        let mut pending_failures: Vec<(config::Framing, config::Modulation)> = Vec::new();

        for (path_idx, syms) in path_syms.iter().enumerate() {
            let pd = &mut paths[path_idx];

            for &sym in syms {
                let nrzi_bit = pd.nrzi.decode(sym);

                // HDLC.
                if let Some(ref mut h) = pd.hdlc {
                    match h.push_bit(nrzi_bit, &mut pd.hdlc_buf) {
                        Ok(Some(frame)) => {
                            pending_frames.push((
                                config::Framing::Hdlc,
                                config::Modulation::Afsk1200,
                                0,
                            ));
                            emit_frame(
                                &channel_id,
                                proto::Framing::Hdlc,
                                proto::Modulation::Afsk1200,
                                frame,
                                0,
                                sig_rms,
                                noise_rms,
                                timestamp_ns,
                                &frame_tx,
                                &mut recent_frames,
                                &mut last_frame_ns,
                                &mut collision_det,
                                &shared_telemetry,
                            );
                        }
                        Ok(None) => {}
                        Err(_) => {
                            pending_failures
                                .push((config::Framing::Hdlc, config::Modulation::Afsk1200));
                            crate::metrics::record_failed(&channel_id, "Hdlc", "Afsk1200");
                            *h = HdlcDecoder::new();
                        }
                    }
                }

                // FX.25.
                if let Some(ref mut f) = pd.fx25 {
                    match f.push_bit(nrzi_bit) {
                        Ok(Some(frame)) => {
                            let rs = frame.rs_corrections();
                            pending_frames.push((
                                config::Framing::Fx25,
                                config::Modulation::Afsk1200,
                                rs,
                            ));
                            emit_frame(
                                &channel_id,
                                proto::Framing::Fx25,
                                proto::Modulation::Afsk1200,
                                frame.data,
                                rs,
                                sig_rms,
                                noise_rms,
                                timestamp_ns,
                                &frame_tx,
                                &mut recent_frames,
                                &mut last_frame_ns,
                                &mut collision_det,
                                &shared_telemetry,
                            );
                        }
                        Ok(None) => {}
                        Err(_) => {
                            pending_failures
                                .push((config::Framing::Fx25, config::Modulation::Afsk1200));
                            crate::metrics::record_failed(&channel_id, "Fx25", "Afsk1200");
                        }
                    }
                }

                // IL2P (raw symbols, no NRZI).
                if let Some(ref mut i) = pd.il2p {
                    match i.push_bit(sym) {
                        Ok(Some(frame)) => {
                            pending_frames.push((
                                config::Framing::Il2p,
                                config::Modulation::Afsk1200,
                                frame.rs_corrections,
                            ));
                            emit_frame(
                                &channel_id,
                                proto::Framing::Il2p,
                                proto::Modulation::Afsk1200,
                                frame.data,
                                frame.rs_corrections,
                                sig_rms,
                                noise_rms,
                                timestamp_ns,
                                &frame_tx,
                                &mut recent_frames,
                                &mut last_frame_ns,
                                &mut collision_det,
                                &shared_telemetry,
                            );
                        }
                        Ok(None) => {}
                        Err(_) => {
                            pending_failures
                                .push((config::Framing::Il2p, config::Modulation::Afsk1200));
                            crate::metrics::record_failed(&channel_id, "Il2p", "Afsk1200");
                        }
                    }
                }
            }
        }

        if !pending_frames.is_empty() || !pending_failures.is_empty() {
            let mut telemetry = shared_telemetry.lock().unwrap();
            for (framing, modulation, rs) in pending_frames.drain(..) {
                telemetry.record_frame(framing, modulation, rs);
            }
            for (framing, modulation) in pending_failures.drain(..) {
                telemetry.record_failure(framing, modulation);
            }
        }
    }
}

/// G3RUH 9600 processing (single path).
fn run_g3ruh(
    channel_id: String,
    framings: Vec<config::Framing>,
    sample_rate: u32,
    audio_rx: crossbeam_channel::Receiver<Arc<[f32]>>,
    frame_tx: broadcast::Sender<proto::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
    shutdown: Arc<AtomicBool>,
) {
    let start_time = Instant::now();
    let sr = sample_rate as f32;
    let modulation = config::Modulation::G3ruh9600;

    let mut demod = G3ruh9600Demod::new(sr);
    let mut descrambler = G3ruhDescrambler::new();
    let mut pd = PathDecoders::new(&framings);
    let mut recent_frames = RecentFrames::new(1000);
    let mut last_frame_ns: i64 = 0;
    let mut collision_det = CollisionDetector::new(50);

    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        let chunk = match audio_rx.recv() {
            Ok(c) => c,
            Err(_) => break,
        };
        let samples = &*chunk;

        let symbols = demod.process(samples);

        // Read signal levels from telemetry (written by reader thread).
        let (sig_rms, noise_rms) = {
            let t = shared_telemetry.lock().unwrap();
            (t.signal_rms, t.noise_rms)
        };

        let timestamp_ns = start_time.elapsed().as_nanos() as i64;

        let mut pending_frames: Vec<(config::Framing, config::Modulation, usize)> = Vec::new();
        let mut pending_failures: Vec<(config::Framing, config::Modulation)> = Vec::new();

        for sym in symbols {
            let descrambled = descrambler.descramble_bit(sym);
            let nrzi_bit = pd.nrzi.decode(descrambled);

            // HDLC.
            if let Some(ref mut h) = pd.hdlc {
                match h.push_bit(nrzi_bit, &mut pd.hdlc_buf) {
                    Ok(Some(frame)) => {
                        pending_frames.push((config::Framing::Hdlc, modulation, 0));
                        emit_frame(
                            &channel_id,
                            proto::Framing::Hdlc,
                            proto::Modulation::G3ruh9600,
                            frame,
                            0,
                            sig_rms,
                            noise_rms,
                            timestamp_ns,
                            &frame_tx,
                            &mut recent_frames,
                            &mut last_frame_ns,
                            &mut collision_det,
                            &shared_telemetry,
                        );
                    }
                    Ok(None) => {}
                    Err(_) => {
                        pending_failures.push((config::Framing::Hdlc, modulation));
                        crate::metrics::record_failed(
                            &channel_id,
                            "Hdlc",
                            &format!("{:?}", modulation),
                        );
                        *h = HdlcDecoder::new();
                    }
                }
            }

            // FX.25.
            if let Some(ref mut f) = pd.fx25 {
                match f.push_bit(nrzi_bit) {
                    Ok(Some(frame)) => {
                        let rs = frame.rs_corrections();
                        pending_frames.push((config::Framing::Fx25, modulation, rs));
                        emit_frame(
                            &channel_id,
                            proto::Framing::Fx25,
                            proto::Modulation::G3ruh9600,
                            frame.data,
                            rs,
                            sig_rms,
                            noise_rms,
                            timestamp_ns,
                            &frame_tx,
                            &mut recent_frames,
                            &mut last_frame_ns,
                            &mut collision_det,
                            &shared_telemetry,
                        );
                    }
                    Ok(None) => {}
                    Err(_) => {
                        pending_failures.push((config::Framing::Fx25, modulation));
                        crate::metrics::record_failed(
                            &channel_id,
                            "Fx25",
                            &format!("{:?}", modulation),
                        );
                    }
                }
            }

            // IL2P (raw symbols, no NRZI).
            if let Some(ref mut i) = pd.il2p {
                match i.push_bit(sym) {
                    Ok(Some(frame)) => {
                        pending_frames.push((
                            config::Framing::Il2p,
                            modulation,
                            frame.rs_corrections,
                        ));
                        emit_frame(
                            &channel_id,
                            proto::Framing::Il2p,
                            proto::Modulation::G3ruh9600,
                            frame.data,
                            frame.rs_corrections,
                            sig_rms,
                            noise_rms,
                            timestamp_ns,
                            &frame_tx,
                            &mut recent_frames,
                            &mut last_frame_ns,
                            &mut collision_det,
                            &shared_telemetry,
                        );
                    }
                    Ok(None) => {}
                    Err(_) => {
                        pending_failures.push((config::Framing::Il2p, modulation));
                        crate::metrics::record_failed(
                            &channel_id,
                            "Il2p",
                            &format!("{:?}", modulation),
                        );
                    }
                }
            }
        }

        if !pending_frames.is_empty() || !pending_failures.is_empty() {
            let mut telemetry = shared_telemetry.lock().unwrap();
            for (framing, modulation, rs) in pending_frames.drain(..) {
                telemetry.record_frame(framing, modulation, rs);
            }
            for (framing, modulation) in pending_failures.drain(..) {
                telemetry.record_failure(framing, modulation);
            }
        }
    }
}

/// L2 encode a payload with the given framing type.
/// Returns the encoded bytes ready for bit conversion and modulation.
pub(crate) fn l2_encode(payload: &[u8], framing: config::Framing) -> Result<Vec<u8>, String> {
    match framing {
        config::Framing::Hdlc => {
            let mut buf = [0u8; 8192];
            hdlc_encode(payload, &mut buf)
                .map(|len| buf[..len].to_vec())
                .map_err(|e| format!("HDLC encode: {}", e))
        }
        config::Framing::Fx25 => {
            let mut hdlc_buf = [0u8; 8192];
            let hdlc_len = hdlc_encode(payload, &mut hdlc_buf)
                .map_err(|e| format!("HDLC encode for FX.25: {}", e))?;
            fx25_encode(&hdlc_buf[..hdlc_len]).map_err(|e| format!("FX.25 encode: {}", e))
        }
        config::Framing::Il2p => il2p_encode(payload).map_err(|e| format!("IL2P encode: {}", e)),
        config::Framing::Ieee802154 => {
            let mut buf = [0u8; 256];
            Ieee802154Encoder::encode(payload, &mut buf)
                .map(|len| buf[..len].to_vec())
                .map_err(|e| format!("802.15.4 encode: {}", e))
        }
    }
}

/// PSK (QPSK/O-QPSK) processing with I/Q adapter.
#[allow(clippy::too_many_arguments)]
fn run_psk(
    channel_id: String,
    framings: Vec<config::Framing>,
    sample_rate: u32,
    psk_config: config::PskConfig,
    q_offset: f32,
    mod_type: config::Modulation,
    audio_rx: crossbeam_channel::Receiver<Arc<[f32]>>,
    frame_tx: broadcast::Sender<proto::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
    shutdown: Arc<AtomicBool>,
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

    // O-QPSK/QPSK demodulator.
    let mut demod = OqpskDemodBuilder::new(psk_config.symbol_rate, sr)
        .q_offset(q_offset)
        .rrc_alpha(psk_config.rrc_alpha)
        .build();

    let proto_mod = proto_modulation(mod_type);

    // L2 decoders (single path for PSK).
    let mut pd = PathDecoders::new(&framings);
    let mut recent_frames = RecentFrames::new(1000);
    let mut last_frame_ns: i64 = 0;
    let mut collision_det = CollisionDetector::new(50);

    // I/Q buffer sized for max chunk (reader sends up to CHUNK_SIZE * hw_channels).
    let mut iq_buf = vec![Iq::default(); CHUNK_SIZE * 2];

    // 802.15.4 DSSS path: accumulate chips, despread to nibbles, decode frames.
    let has_802154 = framings.contains(&config::Framing::Ieee802154);
    let mut ieee_decoder = if has_802154 {
        Some(Ieee802154Decoder::new())
    } else {
        None
    };
    let mut chip_buf: Vec<f32> = Vec::new(); // soft chips for DSSS

    // FEC decoder (if configured).
    let mut fec_decoder: Option<ViterbiDecoder> = match psk_config.fec {
        config::FecType::ViterbiK7 => Some(ViterbiDecoder::new()),
        config::FecType::None => None,
        config::FecType::LdpcTc512 => {
            tracing::warn!(channel = %channel_id, "LDPC FEC configured but not yet supported for streaming — running without FEC");
            None
        }
    };

    loop {
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        let chunk = match audio_rx.recv() {
            Ok(c) => c,
            Err(_) => break,
        };
        let samples = &*chunk;

        // Convert real audio to complex baseband.
        let num_iq = iq_adapter.to_iq(samples, &mut iq_buf);
        let iq_samples = &iq_buf[..num_iq];

        // Demodulate.
        let soft_symbols = demod.process(iq_samples);

        // Read signal levels from telemetry (written by reader thread).
        let (sig_rms, noise_rms) = {
            let t = shared_telemetry.lock().unwrap();
            (t.signal_rms, t.noise_rms)
        };

        let timestamp_ns = start_time.elapsed().as_nanos() as i64;

        // Decode soft symbols to bits, optionally through FEC.
        let decoded_bits: Vec<bool> = match fec_decoder {
            Some(ref mut viterbi) => {
                // Collect LLR pairs from QPSK soft symbols.
                let llr_pairs: Vec<(f32, f32)> = soft_symbols
                    .iter()
                    .filter(|s| s.num_bits == 2)
                    .map(|s| (s.llr[0], s.llr[1]))
                    .collect();
                if llr_pairs.is_empty() {
                    Vec::new()
                } else {
                    viterbi.decode(&llr_pairs)
                }
            }
            None => {
                // No FEC: extract hard bits directly.
                let mut bits = Vec::new();
                for sym in soft_symbols {
                    for b in 0..sym.num_bits {
                        bits.push((sym.bits >> (sym.num_bits - 1 - b)) & 1 != 0);
                    }
                }
                bits
            }
        };

        let mut pending_frames: Vec<(config::Framing, config::Modulation, usize)> = Vec::new();
        let mut pending_failures: Vec<(config::Framing, config::Modulation)> = Vec::new();

        // Feed decoded bits to L2 decoders.
        for bit in &decoded_bits {
            let bit = *bit;

            // HDLC.
            if let Some(ref mut h) = pd.hdlc {
                match h.push_bit(bit, &mut pd.hdlc_buf) {
                    Ok(Some(frame)) => {
                        pending_frames.push((config::Framing::Hdlc, mod_type, 0));
                        emit_frame(
                            &channel_id,
                            proto::Framing::Hdlc,
                            proto_mod,
                            frame,
                            0,
                            sig_rms,
                            noise_rms,
                            timestamp_ns,
                            &frame_tx,
                            &mut recent_frames,
                            &mut last_frame_ns,
                            &mut collision_det,
                            &shared_telemetry,
                        );
                    }
                    Ok(None) => {}
                    Err(_) => {
                        pending_failures.push((config::Framing::Hdlc, mod_type));
                        crate::metrics::record_failed(
                            &channel_id,
                            "Hdlc",
                            &format!("{:?}", mod_type),
                        );
                        *h = HdlcDecoder::new();
                    }
                }
            }

            // FX.25.
            if let Some(ref mut f) = pd.fx25 {
                match f.push_bit(bit) {
                    Ok(Some(frame)) => {
                        let rs = frame.rs_corrections();
                        pending_frames.push((config::Framing::Fx25, mod_type, rs));
                        emit_frame(
                            &channel_id,
                            proto::Framing::Fx25,
                            proto_mod,
                            frame.data,
                            rs,
                            sig_rms,
                            noise_rms,
                            timestamp_ns,
                            &frame_tx,
                            &mut recent_frames,
                            &mut last_frame_ns,
                            &mut collision_det,
                            &shared_telemetry,
                        );
                    }
                    Ok(None) => {}
                    Err(_) => {
                        pending_failures.push((config::Framing::Fx25, mod_type));
                        crate::metrics::record_failed(
                            &channel_id,
                            "Fx25",
                            &format!("{:?}", mod_type),
                        );
                    }
                }
            }

            // IL2P.
            if let Some(ref mut i) = pd.il2p {
                match i.push_bit(bit) {
                    Ok(Some(frame)) => {
                        pending_frames.push((
                            config::Framing::Il2p,
                            mod_type,
                            frame.rs_corrections,
                        ));
                        emit_frame(
                            &channel_id,
                            proto::Framing::Il2p,
                            proto_mod,
                            frame.data,
                            frame.rs_corrections,
                            sig_rms,
                            noise_rms,
                            timestamp_ns,
                            &frame_tx,
                            &mut recent_frames,
                            &mut last_frame_ns,
                            &mut collision_det,
                            &shared_telemetry,
                        );
                    }
                    Ok(None) => {}
                    Err(_) => {
                        pending_failures.push((config::Framing::Il2p, mod_type));
                        crate::metrics::record_failed(
                            &channel_id,
                            "Il2p",
                            &format!("{:?}", mod_type),
                        );
                    }
                }
            }
        }

        // 802.15.4 DSSS path: accumulate soft chips, despread, decode.
        if let Some(ref mut ieee_dec) = ieee_decoder {
            // Collect soft chip values from the demod output.
            // For 802.15.4, each QPSK "symbol" is actually a chip pair.
            for sym in soft_symbols {
                for b in 0..sym.num_bits {
                    // Convert hard bit to soft chip (±1.0 with confidence).
                    let bit = (sym.bits >> (sym.num_bits - 1 - b)) & 1;
                    let soft = if bit != 0 {
                        sym.llr[b as usize]
                    } else {
                        -sym.llr[b as usize]
                    };
                    chip_buf.push(soft);
                }
            }

            // Process pairs of 32-chip sequences → one byte (two nibbles).
            // 802.15.4: low nibble first per spec.
            while chip_buf.len() >= 64 {
                let low_chips: [f32; 32] = chip_buf[..32].try_into().unwrap();
                let high_chips: [f32; 32] = chip_buf[32..64].try_into().unwrap();
                chip_buf.drain(..64);

                let (low_nibble, _) = dsss::despread_soft(&low_chips);
                let (high_nibble, _) = dsss::despread_soft(&high_chips);
                let byte = (high_nibble << 4) | low_nibble;

                let mut ieee_buf = [0u8; 256];
                match ieee_dec.push_byte(byte, &mut ieee_buf) {
                    Ok(Some(frame)) => {
                        pending_frames.push((config::Framing::Ieee802154, mod_type, 0));
                        emit_frame(
                            &channel_id,
                            proto::Framing::Ieee802154,
                            proto_mod,
                            frame,
                            0,
                            sig_rms,
                            noise_rms,
                            timestamp_ns,
                            &frame_tx,
                            &mut recent_frames,
                            &mut last_frame_ns,
                            &mut collision_det,
                            &shared_telemetry,
                        );
                    }
                    Ok(None) => {}
                    Err(_) => {
                        pending_failures.push((config::Framing::Ieee802154, mod_type));
                        crate::metrics::record_failed(
                            &channel_id,
                            "Ieee802154",
                            &format!("{:?}", mod_type),
                        );
                    }
                }
            }
        }

        if !pending_frames.is_empty() || !pending_failures.is_empty() {
            let mut telemetry = shared_telemetry.lock().unwrap();
            for (framing, modulation, rs) in pending_frames.drain(..) {
                telemetry.record_frame(framing, modulation, rs);
            }
            for (framing, modulation) in pending_failures.drain(..) {
                telemetry.record_failure(framing, modulation);
            }
        }
    }
}

fn framing_name(f: proto::Framing) -> &'static str {
    match f {
        proto::Framing::Hdlc => "Hdlc",
        proto::Framing::Fx25 => "Fx25",
        proto::Framing::Il2p => "Il2p",
        proto::Framing::Ieee802154 => "Ieee802154",
        _ => "Unknown",
    }
}

fn modulation_name(m: proto::Modulation) -> &'static str {
    match m {
        proto::Modulation::Afsk1200 => "Afsk1200",
        proto::Modulation::G3ruh9600 => "G3ruh9600",
        proto::Modulation::Qpsk => "Qpsk",
        proto::Modulation::Oqpsk => "Oqpsk",
        _ => "Unknown",
    }
}

/// Channel-level audio reader thread.
///
/// Owns the audio device.  Runs `SignalMeter` and `DcdTracker` once per
/// channel.  Distributes audio chunks to per-modulation demod threads
/// via crossbeam channels.
#[allow(clippy::too_many_arguments)]
pub fn run_reader(
    channel_id: String,
    sample_rate: u32,
    mut audio_in: Box<dyn AudioInput>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
    dcd_active: Arc<AtomicBool>,
    dcd_tx: broadcast::Sender<crate::proto::DcdEvent>,
    audio_outs: Vec<crossbeam_channel::Sender<Arc<[f32]>>>,
    hw_channels: u16,
    shutdown: Arc<AtomicBool>,
    dcd_hold_ms: f64,
) {
    let sr = sample_rate as f32;
    let start_time = Instant::now();
    let mut signal_meter = crate::signal_meter::SignalMeter::new(sr);
    let mut dcd_tracker = crate::dcd::DcdTracker::new(dcd_hold_ms, sr);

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
            std::thread::sleep(std::time::Duration::from_millis(1));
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
            let _ = dcd_tx.send(crate::proto::DcdEvent {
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

/// Emit a frame to the broadcast channel, deduplicating by content.
#[allow(clippy::too_many_arguments)]
fn emit_frame(
    channel_id: &str,
    framing: proto::Framing,
    modulation: proto::Modulation,
    data: Bytes,
    rs_corrections: usize,
    signal_rms: f64,
    noise_rms: f64,
    timestamp_ns: i64,
    frame_tx: &broadcast::Sender<proto::Frame>,
    recent: &mut RecentFrames,
    last_frame_ns: &mut i64,
    collision_det: &mut crate::collision::CollisionDetector,
    shared_telemetry: &std::sync::Arc<std::sync::Mutex<crate::telemetry::ChannelTelemetry>>,
) {
    let hash = crate::collision::simple_hash(&data);
    if !recent.insert(hash) {
        return;
    }

    let framing_str = framing_name(framing);
    let mod_str = modulation_name(modulation);

    // Collision detection.
    if collision_det.record_frame(timestamp_ns, &data) {
        shared_telemetry.lock().unwrap().collisions += 1;
        crate::metrics::record_collision(channel_id);
    }

    // OTel metrics (no-op if telemetry disabled).
    crate::metrics::record_decoded(channel_id, framing_str, mod_str);

    // Inter-frame timing.
    if *last_frame_ns > 0 {
        let delta_ns = timestamp_ns - *last_frame_ns;
        crate::metrics::record_inter_frame_time(channel_id, delta_ns as f64 / 1e9);
    }
    *last_frame_ns = timestamp_ns;

    // RS corrections OTel metric.
    if rs_corrections > 0 {
        crate::metrics::record_rs_corrections(channel_id, rs_corrections as u64);
    }

    let snr_db = if noise_rms > 0.0 {
        20.0 * (signal_rms / noise_rms).log10()
    } else {
        0.0
    };

    let _ = frame_tx.send(proto::Frame {
        channel: channel_id.into(),
        framing: framing.into(),
        modulation: modulation.into(),
        payload: data.to_vec(),
        signal: Some(proto::SignalReport {
            level: signal_rms as f32,
            noise_floor: noise_rms as f32,
            snr_db: snr_db as f32,
            rs_corrections: rs_corrections as i32,
        }),
        timestamp_ns,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demod_thread_does_not_write_signal_telemetry() {
        // Structural proof: run_channel accepts Receiver<Arc<[f32]>>,
        // not AudioInput.  When the channel is immediately closed,
        // the demod thread exits without writing signal fields.
        let (tx, rx) = crossbeam_channel::bounded::<Arc<[f32]>>(1);
        drop(tx); // close immediately

        let telem = Arc::new(Mutex::new(ChannelTelemetry::new()));
        let (frame_tx, _) = broadcast::channel(16);
        let shutdown = Arc::new(AtomicBool::new(false));

        // Should exit immediately (channel closed).
        run_channel(
            "test".into(),
            config::ModulationConfig::Afsk1200(vec![]),
            vec![config::Framing::Hdlc],
            48000,
            rx,
            frame_tx,
            telem.clone(),
            shutdown,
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

        let (tx1, rx1) = crossbeam_channel::bounded::<Arc<[f32]>>(4);
        let (tx2, rx2) = crossbeam_channel::bounded::<Arc<[f32]>>(4);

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

    #[test]
    fn dcd_loopback_asserts_on_tone_deasserts_on_silence() {
        use twaudio::backend::{AudioOutput, loopback_pair};

        let sr = 48000.0;
        let (mut tx_out, rx_in) = loopback_pair(48000 * 4);

        // 2s silence to settle noise floor, then 0.5s tone, then 0.5s silence.
        let silence_settle: Vec<f32> = vec![0.0; (sr * 2.0) as usize];
        let tone: Vec<f32> = (0..(sr * 0.5) as usize)
            .map(|i| 0.5 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr).sin())
            .collect();
        let silence_after: Vec<f32> = vec![0.0; (sr * 0.5) as usize];

        tx_out.write(&silence_settle);
        tx_out.write(&tone);
        tx_out.write(&silence_after);

        let telem = Arc::new(Mutex::new(ChannelTelemetry::new()));
        let dcd_active = Arc::new(AtomicBool::new(false));
        let (dcd_tx, mut dcd_rx) = broadcast::channel::<crate::proto::DcdEvent>(64);
        let shutdown = Arc::new(AtomicBool::new(false));

        // No demod consumers — just testing the reader's DCD output.
        let audio_outs: Vec<crossbeam_channel::Sender<Arc<[f32]>>> = vec![];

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
            );
        });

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
}
