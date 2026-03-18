#![allow(dead_code)]
//! Per-channel processing thread.
//!
//! Each channel runs a dedicated OS thread (not async) that reads
//! audio samples, runs the modem demodulator, fans out to L2 decoders,
//! and sends decoded frames to the broadcast channel.

use std::collections::HashSet;
use std::time::Instant;

use bytes::Bytes;
use tokio::sync::broadcast;

use twaudio::backend::AudioInput;
use twl2::fx25::Fx25Decoder;
use twl2::hdlc::HdlcDecoder;
use twl2::il2p::Il2pDecoder;
use twmodem::afsk::Afsk1200Demod;
use twmodem::nrzi::NrziDecoder;

use crate::proto;
use crate::telemetry::{ChannelTelemetry, FramingType};

const CHUNK_SIZE: usize = 1024;
const HDLC_BUF_SIZE: usize = 4096;

/// Configuration for a processing channel.
#[derive(Debug, Clone)]
pub struct ChannelConfig {
    pub id: String,
    pub sample_rate: u32,
    pub modulation: Modulation,
    pub framing: Vec<FramingType>,
}

/// Modulation type.
#[derive(Debug, Clone, Copy)]
pub enum Modulation {
    Afsk1200,
    G3ruh9600,
}

/// Run the processing loop for one channel.
///
/// This runs on a dedicated OS thread (not async). It reads audio,
/// demodulates, decodes, and sends frames to the broadcast channel.
pub fn run_channel(
    config: ChannelConfig,
    mut audio_in: Box<dyn AudioInput>,
    frame_tx: broadcast::Sender<proto::Frame>,
) {
    let sample_rate = config.sample_rate as f32;
    let start_time = Instant::now();

    // Demodulator.
    let mut demod = Afsk1200Demod::new(sample_rate);
    // TODO: match on config.modulation for G3RUH etc.

    // L2 decoders.
    let mut nrzi = NrziDecoder::new();
    let mut hdlc = if config.framing.contains(&FramingType::Hdlc) {
        Some(HdlcDecoder::new())
    } else {
        None
    };
    let mut fx25 = if config.framing.contains(&FramingType::Fx25) {
        Some(Fx25Decoder::new())
    } else {
        None
    };
    let mut il2p = if config.framing.contains(&FramingType::Il2p) {
        Some(Il2pDecoder::new())
    } else {
        None
    };

    let mut hdlc_buf = [0u8; HDLC_BUF_SIZE];
    let mut telemetry = ChannelTelemetry::new();

    // Recent frame hashes for dedup.
    let mut recent_frames: HashSet<Vec<u8>> = HashSet::new();

    let mut audio_buf = [0.0f32; CHUNK_SIZE];

    loop {
        let n = audio_in.read(&mut audio_buf);
        if n == 0 {
            // No audio available — yield briefly.
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        }

        let samples = &audio_buf[..n];
        let symbols = demod.process(samples);

        for sym in symbols {
            let nrzi_bit = nrzi.decode(sym);
            let timestamp_ns = start_time.elapsed().as_nanos() as i64;

            // HDLC.
            if let Some(ref mut h) = hdlc {
                match h.push_bit(nrzi_bit, &mut hdlc_buf) {
                    Ok(Some(frame)) => {
                        telemetry.record_frame(FramingType::Hdlc, 0);
                        emit_frame(
                            &config.id,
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
                        telemetry.record_failure(FramingType::Hdlc);
                        *h = HdlcDecoder::new();
                    }
                }
            }

            // FX.25 (also uses NRZI-decoded bits).
            if let Some(ref mut f) = fx25 {
                match f.push_bit(nrzi_bit) {
                    Ok(Some(frame)) => {
                        telemetry.record_frame(FramingType::Fx25, 0);
                        emit_frame(
                            &config.id,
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
                        telemetry.record_failure(FramingType::Fx25);
                    }
                }
            }

            // IL2P (raw symbols, no NRZI).
            if let Some(ref mut i) = il2p {
                match i.push_bit(sym) {
                    Ok(Some(frame)) => {
                        telemetry.record_frame(FramingType::Il2p, 0);
                        emit_frame(
                            &config.id,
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
                        telemetry.record_failure(FramingType::Il2p);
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
    // Simple dedup: skip if we've seen this exact content recently.
    let key = data.to_vec();
    if !recent.insert(key) {
        return; // already seen
    }

    // Bound the dedup set size.
    if recent.len() > 1000 {
        recent.clear();
    }

    let _ = frame_tx.send(proto::Frame {
        channel: channel_id.into(),
        framing: framing.into(),
        modulation: modulation.into(),
        payload: data.to_vec(),
        signal: None, // TODO: populate from AGC/noise estimator
        timestamp_ns,
    });
}
