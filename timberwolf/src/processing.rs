#![allow(dead_code)]
//! Per-channel processing thread.
//!
//! Each channel runs a dedicated OS thread (not async) that reads
//! audio samples, runs the modem demodulator, fans out to L2 decoders,
//! and sends decoded frames to the broadcast channel.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bytes::Bytes;
use tokio::sync::broadcast;

use twaudio::backend::AudioInput;
use twl2::fx25::Fx25Decoder;
use twl2::hdlc::HdlcDecoder;
use twl2::il2p::Il2pDecoder;
use twmodem::afsk::Afsk1200Demod;
use twmodem::g3ruh::G3ruh9600Demod;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::nrzi::NrziDecoder;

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
    }
}

/// Map config framing to proto framing.
fn proto_framing(f: config::Framing) -> proto::Framing {
    match f {
        config::Framing::Hdlc => proto::Framing::Hdlc,
        config::Framing::Fx25 => proto::Framing::Fx25,
        config::Framing::Il2p => proto::Framing::Il2p,
        config::Framing::Ieee802154 => proto::Framing::Ieee802154,
    }
}

/// Demodulator abstraction — hides AFSK vs G3RUH behind a common interface.
enum Demod {
    Afsk(Afsk1200Demod),
    G3ruh(G3ruh9600Demod),
}

impl Demod {
    fn process(&mut self, samples: &[f32]) -> Vec<bool> {
        match self {
            Demod::Afsk(d) => d.process(samples),
            Demod::G3ruh(d) => d.process(samples),
        }
    }
}

/// Run the processing loop for one channel and one modulation.
///
/// This runs on a dedicated OS thread (not async). It reads audio,
/// demodulates, decodes, and sends frames to the broadcast channel.
pub fn run_channel(
    channel_id: String,
    modulation: config::Modulation,
    framings: Vec<config::Framing>,
    sample_rate: u32,
    mut audio_in: Box<dyn AudioInput>,
    frame_tx: broadcast::Sender<proto::Frame>,
    shared_telemetry: Arc<Mutex<ChannelTelemetry>>,
) {
    let start_time = Instant::now();
    let proto_mod = proto_modulation(modulation);

    // Demodulator.
    let mut demod = match modulation {
        config::Modulation::Afsk1200 => Demod::Afsk(Afsk1200Demod::new(sample_rate as f32)),
        config::Modulation::G3ruh9600 => Demod::G3ruh(G3ruh9600Demod::new(sample_rate as f32)),
    };

    // NRZI decoder (AFSK and G3RUH both use NRZI; IL2P bypasses it).
    let mut nrzi = NrziDecoder::new();

    // G3RUH descrambler (only for G3RUH modulation).
    let mut descrambler = match modulation {
        config::Modulation::G3ruh9600 => Some(G3ruhDescrambler::new()),
        _ => None,
    };

    // L2 decoders.
    let has_framing = |f: config::Framing| framings.contains(&f);

    let mut hdlc = if has_framing(config::Framing::Hdlc) {
        Some(HdlcDecoder::new())
    } else {
        None
    };
    let mut fx25 = if has_framing(config::Framing::Fx25) {
        Some(Fx25Decoder::new())
    } else {
        None
    };
    let mut il2p = if has_framing(config::Framing::Il2p) {
        Some(Il2pDecoder::new())
    } else {
        None
    };

    let mut hdlc_buf = [0u8; HDLC_BUF_SIZE];
    let mut signal_meter = crate::signal_meter::SignalMeter::new(sample_rate as f32);
    let mut recent_frames: HashSet<Vec<u8>> = HashSet::new();
    let mut audio_buf = [0.0f32; CHUNK_SIZE];

    loop {
        let n = audio_in.read(&mut audio_buf);
        if n == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }

        let samples = &audio_buf[..n];

        // Update signal level measurement.
        signal_meter.process(samples);

        let symbols = demod.process(samples);

        // Lock telemetry for this chunk.
        let mut telemetry = shared_telemetry.lock().unwrap();
        let sig = signal_meter.snapshot();
        telemetry.signal_rms = sig.signal_rms;
        telemetry.noise_rms = sig.noise_rms;
        telemetry.occupancy = sig.occupancy;

        for sym in symbols {
            // For G3RUH: descramble then NRZI decode.
            // For AFSK: just NRZI decode.
            let nrzi_bit = if let Some(ref mut ds) = descrambler {
                let descrambled = ds.descramble_bit(sym);
                nrzi.decode(descrambled)
            } else {
                nrzi.decode(sym)
            };

            let timestamp_ns = start_time.elapsed().as_nanos() as i64;

            // HDLC.
            if let Some(ref mut h) = hdlc {
                match h.push_bit(nrzi_bit, &mut hdlc_buf) {
                    Ok(Some(frame)) => {
                        telemetry.record_frame(config::Framing::Hdlc, modulation, 0);
                        emit_frame(
                            &channel_id,
                            proto::Framing::Hdlc,
                            proto_mod,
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

            // FX.25 (also uses NRZI-decoded bits).
            if let Some(ref mut f) = fx25 {
                match f.push_bit(nrzi_bit) {
                    Ok(Some(frame)) => {
                        telemetry.record_frame(config::Framing::Fx25, modulation, 0);
                        emit_frame(
                            &channel_id,
                            proto::Framing::Fx25,
                            proto_mod,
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
            if let Some(ref mut i) = il2p {
                match i.push_bit(sym) {
                    Ok(Some(frame)) => {
                        telemetry.record_frame(config::Framing::Il2p, modulation, 0);
                        emit_frame(
                            &channel_id,
                            proto::Framing::Il2p,
                            proto_mod,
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
