//! Per-channel audio processing.
//!
//! Each channel has its own audio device, modem demodulator, L2 decoders,
//! and telemetry. The channel runs on a dedicated processing thread.

use bytes::Bytes;

use crate::backend::{AudioInput, AudioOutput};
use crate::ptt::{NullPtt, PttControl};
use crate::telemetry::{ChannelTelemetry, FramingType};

use twl2::fx25::Fx25Decoder;
use twl2::hdlc::HdlcDecoder;
use twl2::il2p::Il2pDecoder;
use twmodem::afsk::Afsk1200Demod;
use twmodem::nrzi::NrziDecoder;

const CHUNK_SIZE: usize = 1024;
const HDLC_BUF_SIZE: usize = 4096;

/// A decoded frame with metadata.
#[derive(Debug, Clone)]
pub struct ReceivedFrame {
    /// Channel ID that received this frame.
    pub channel_id: String,
    /// Framing type used.
    pub framing: FramingType,
    /// Raw frame bytes (opaque payload).
    pub data: Bytes,
    /// Signal level at time of decode (0.0-1.0, best effort).
    pub signal_level: f32,
}

/// Channel configuration.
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
    // Future: Qpsk, Psk8, etc.
}

/// A running channel that processes audio.
pub struct Channel {
    config: ChannelConfig,
    audio_in: Box<dyn AudioInput>,
    audio_out: Box<dyn AudioOutput>,
    ptt: Box<dyn PttControl>,
    telemetry: ChannelTelemetry,
    // RX state
    demod: Afsk1200Demod, // TODO: enum for modulation type
    nrzi: NrziDecoder,
    hdlc: Option<HdlcDecoder>,
    fx25: Option<Fx25Decoder>,
    il2p: Option<Il2pDecoder>,
    hdlc_buf: [u8; HDLC_BUF_SIZE],
}

impl Channel {
    /// Create a new channel from config and audio backend.
    pub fn new(
        config: ChannelConfig,
        audio_in: Box<dyn AudioInput>,
        audio_out: Box<dyn AudioOutput>,
    ) -> Self {
        let sample_rate = config.sample_rate as f32;
        let demod = Afsk1200Demod::new(sample_rate);

        let hdlc = if config.framing.contains(&FramingType::Hdlc)
            || config.framing.contains(&FramingType::Fx25)
        {
            Some(HdlcDecoder::new())
        } else {
            None
        };
        let fx25 = if config.framing.contains(&FramingType::Fx25) {
            Some(Fx25Decoder::new())
        } else {
            None
        };
        let il2p = if config.framing.contains(&FramingType::Il2p) {
            Some(Il2pDecoder::new())
        } else {
            None
        };

        Self {
            config,
            audio_in,
            audio_out,
            ptt: Box::new(NullPtt),
            telemetry: ChannelTelemetry::new(),
            demod,
            nrzi: NrziDecoder::new(),
            hdlc,
            fx25,
            il2p,
            hdlc_buf: [0u8; HDLC_BUF_SIZE],
        }
    }

    /// Set the PTT controller.
    pub fn set_ptt(&mut self, ptt: Box<dyn PttControl>) {
        self.ptt = ptt;
    }

    /// Process one chunk of audio, returning any decoded frames.
    pub fn process_chunk(&mut self) -> Vec<ReceivedFrame> {
        let mut audio_buf = [0.0f32; CHUNK_SIZE];
        let n = self.audio_in.read(&mut audio_buf);
        if n == 0 {
            return Vec::new();
        }

        let samples = &audio_buf[..n];
        self.telemetry.record_signal_level(samples);

        // Demodulate to raw symbols.
        let symbols = self.demod.process(samples);

        let mut frames = Vec::new();

        for sym in symbols {
            // NRZI decode for HDLC and FX.25 paths.
            let nrzi_bit = self.nrzi.decode(sym);

            // HDLC decoder.
            if let Some(ref mut hdlc) = self.hdlc {
                match hdlc.push_bit(nrzi_bit, &mut self.hdlc_buf) {
                    Ok(Some(frame)) => {
                        self.telemetry.record_frame(FramingType::Hdlc, 0);
                        frames.push(ReceivedFrame {
                            channel_id: self.config.id.clone(),
                            framing: FramingType::Hdlc,
                            data: frame,
                            signal_level: 0.0, // TODO
                        });
                    }
                    Ok(None) => {}
                    Err(_) => {
                        self.telemetry.record_failure(FramingType::Hdlc);
                        *hdlc = HdlcDecoder::new();
                    }
                }
            }

            // FX.25 decoder (also uses NRZI-decoded bits).
            if let Some(ref mut fx25) = self.fx25 {
                match fx25.push_bit(nrzi_bit) {
                    Ok(Some(frame)) => {
                        self.telemetry.record_frame(FramingType::Fx25, 0); // TODO: RS correction count
                        frames.push(ReceivedFrame {
                            channel_id: self.config.id.clone(),
                            framing: FramingType::Fx25,
                            data: frame,
                            signal_level: 0.0,
                        });
                    }
                    Ok(None) => {}
                    Err(_) => {
                        self.telemetry.record_failure(FramingType::Fx25);
                    }
                }
            }

            // IL2P decoder (raw symbols, no NRZI).
            if let Some(ref mut il2p) = self.il2p {
                match il2p.push_bit(sym) {
                    Ok(Some(frame)) => {
                        self.telemetry.record_frame(FramingType::Il2p, 0);
                        frames.push(ReceivedFrame {
                            channel_id: self.config.id.clone(),
                            framing: FramingType::Il2p,
                            data: frame.data,
                            signal_level: 0.0,
                        });
                    }
                    Ok(None) => {}
                    Err(_) => {
                        self.telemetry.record_failure(FramingType::Il2p);
                    }
                }
            }
        }

        frames
    }

    /// Get a snapshot of the channel's telemetry.
    pub fn telemetry_snapshot(&self) -> crate::telemetry::TelemetrySnapshot {
        self.telemetry.snapshot()
    }

    /// Channel ID.
    pub fn id(&self) -> &str {
        &self.config.id
    }
}
