//! Per-channel TX thread.
//!
//! Owns the audio output, PTT, and all TX encoders for a channel's
//! configured modulations.  Receives TxRequests, selects the matching
//! encoder, L2 encodes, modulates, keys PTT, writes audio, and replies.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use twaudio::backend::AudioOutput;
use twaudio::iq_adapter::{IqAdapter, IqMode};
use twmodem::afsk::tx::Afsk1200Tx;
use twmodem::g3ruh::tx::G3ruh9600Tx;
use twmodem::psk::tx::Tx;

use crate::config::{self, Modulation, ModulationConfig};
use crate::processing::l2_encode;
use crate::ptt::Ptt;
use crate::tx::{TxRequest, TxResult};

/// RAII guard that unkeys PTT on drop. Ensures the transmitter is never
/// left keyed regardless of how the scope exits (return, break, panic).
struct PttGuard<'a> {
    ptt: &'a mut dyn crate::ptt::Ptt,
    ptt_active: &'a std::sync::Arc<std::sync::atomic::AtomicBool>,
    channel_id: &'a str,
}

impl Drop for PttGuard<'_> {
    fn drop(&mut self) {
        if let Err(e) = self.ptt.unkey() {
            // PTT hardware failed to unkey — flag stays true (PTT IS still active).
            tracing::error!(channel = %self.channel_id, error = %e, "PTT guard: failed to unkey — radio may be stuck keyed");
        } else {
            self.ptt_active
                .store(false, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// A TX encoder for one modulation type.
enum TxEncoder {
    Afsk(Afsk1200Tx),
    G3ruh(G3ruh9600Tx),
    Psk {
        modulator: Tx,
        iq_adapter: IqAdapter,
    },
}

impl TxEncoder {
    fn encode_frame(&mut self, bits: &[bool], framing: config::Framing) -> Vec<f32> {
        match (self, framing) {
            (Self::Afsk(tx), config::Framing::Il2p) => tx.encode_symbols(bits),
            (Self::G3ruh(tx), config::Framing::Il2p) => tx.encode_symbols(bits),
            (encoder, _) => {
                let mut samples = encoder.encode(bits);
                if let Self::Psk {
                    modulator,
                    iq_adapter,
                } = encoder
                {
                    samples.extend(Self::psk_audio(modulator.finish(), iq_adapter));
                }
                samples
            }
        }
    }

    fn psk_audio(samples: &[twmodem::iq::Iq], adapter: &mut IqAdapter) -> Vec<f32> {
        let mut real = vec![0.0; samples.len() * 2];
        let len = adapter.from_iq(samples, &mut real);
        real.truncate(len);
        real
    }

    /// Encode bits to audio samples.
    fn encode(&mut self, bits: &[bool]) -> Vec<f32> {
        match self {
            TxEncoder::Afsk(tx) => tx.encode_bits(bits),
            TxEncoder::G3ruh(tx) => tx.encode_bits(bits),
            TxEncoder::Psk {
                modulator,
                iq_adapter,
            } => Self::psk_audio(modulator.modulate(bits), iq_adapter),
        }
    }
}

/// Build TX encoders for a channel's configured modulations.
fn build_encoders(
    modulations: &[ModulationConfig],
    sample_rate: f32,
) -> HashMap<Modulation, TxEncoder> {
    let mut map = HashMap::new();
    for m in modulations {
        match m {
            ModulationConfig::Afsk1200(_) => {
                map.insert(
                    Modulation::Afsk1200,
                    TxEncoder::Afsk(Afsk1200Tx::new(sample_rate)),
                );
            }
            ModulationConfig::G3ruh9600 => {
                map.insert(
                    Modulation::G3ruh9600,
                    TxEncoder::G3ruh(G3ruh9600Tx::new(sample_rate)),
                );
            }
            ModulationConfig::Qpsk(psk) | ModulationConfig::Oqpsk(psk) => {
                let modulator = Tx::new(
                    psk.symbol_rate,
                    sample_rate,
                    psk.rrc_alpha,
                    65,
                    psk.fec.into(),
                )
                .mode(if matches!(m, ModulationConfig::Oqpsk(_)) {
                    twmodem::psk::Mode::Oqpsk
                } else {
                    twmodem::psk::Mode::Qpsk
                });
                let iq_mode = match &psk.baseband {
                    config::BasebandMode::Direct => IqMode::Direct,
                    config::BasebandMode::Carrier { carrier_hz } => IqMode::Carrier {
                        carrier_hz: *carrier_hz,
                    },
                };
                let iq_adapter = IqAdapter::new(iq_mode, sample_rate);
                let mod_type = m.modulation_type();
                map.insert(
                    mod_type,
                    TxEncoder::Psk {
                        modulator,
                        iq_adapter,
                    },
                );
            }
        }
    }
    map
}

const TX_PREAMBLE_FLAGS: usize = 32;
const TX_TAIL_FLAGS: usize = 4;

/// What a channel transmits with: how it is modulated, at what rate,
/// and how long it keys up around a frame.
pub struct Transmitting {
    pub channel_id: String,
    pub modulations: Vec<ModulationConfig>,
    pub sample_rate: u32,
    pub tx_delay: Option<std::time::Duration>,
    pub tx_tail: Option<std::time::Duration>,
}

/// Run the TX thread for one channel.
///
/// Blocks forever, processing TX requests from the mpsc receiver.
/// Returns when the sender is dropped (shutdown).
pub fn run_tx(
    channel: Transmitting,
    mut audio_out: Box<dyn AudioOutput>,
    mut ptt: Box<dyn Ptt>,
    ptt_active: Arc<AtomicBool>,
    rx: std::sync::mpsc::Receiver<TxRequest>,
) {
    let Transmitting {
        channel_id,
        modulations,
        sample_rate,
        tx_delay,
        tx_tail,
    } = channel;
    let _sr = sample_rate as f32;
    let sr = sample_rate as f32;
    let mut encoders = build_encoders(&modulations, sr);

    let supported: Vec<Modulation> = modulations.iter().map(|m| m.modulation_type()).collect();

    loop {
        let req = match rx.recv() {
            Ok(r) => r,
            Err(_) => break, // sender dropped → shutdown
        };

        // Check if the requested modulation is configured on this channel.
        if !supported.contains(&req.modulation) {
            let _ = req.reply.send(TxResult::Error(format!(
                "modulation {:?} not configured on channel '{}' (available: {:?})",
                req.modulation, channel_id, supported,
            )));
            continue;
        }

        let encoder = match encoders.get_mut(&req.modulation) {
            Some(e) => e,
            None => {
                let _ = req
                    .reply
                    .send(TxResult::Error("encoder not available".into()));
                continue;
            }
        };

        // L2 encode.
        let encoded_bytes = match l2_encode(&req.payload, req.framing) {
            Ok(bytes) => bytes,
            Err(e) => {
                let _ = req.reply.send(TxResult::Error(e));
                continue;
            }
        };

        let filler = match req.framing {
            config::Framing::Hdlc | config::Framing::Fx25 => Some(0x7e),
            config::Framing::Il2p => Some(0x55),
            config::Framing::Ieee802154 => None,
        };
        let bit_rate = modulations
            .iter()
            .find(|m| m.modulation_type() == req.modulation)
            .map_or(1200.0, config::ModulationConfig::bit_rate);
        let preamble_count = if filler.is_some() {
            flags_for(tx_delay, bit_rate, TX_PREAMBLE_FLAGS)
        } else {
            0
        };
        let tail_count = if filler.is_some() {
            flags_for(tx_tail, bit_rate, TX_TAIL_FLAGS)
        } else {
            0
        };
        let mut bits =
            Vec::with_capacity(preamble_count * 8 + encoded_bytes.len() * 8 + tail_count * 8);
        for _ in 0..preamble_count {
            for bit_idx in (0..8).rev() {
                bits.push((filler.unwrap_or(0) >> bit_idx) & 1 != 0);
            }
        }
        if req.framing == config::Framing::Ieee802154 {
            bits.extend(
                encoded_bytes
                    .iter()
                    .flat_map(|&byte| twmodem::psk::dsss::spread_byte(byte)),
            );
        } else {
            for &byte in &encoded_bytes {
                for bit_idx in (0..8).rev() {
                    let shift = if req.framing == config::Framing::Fx25 {
                        7 - bit_idx
                    } else {
                        bit_idx
                    };
                    bits.push((byte >> shift) & 1 != 0);
                }
            }
        }
        for _ in 0..tail_count {
            for bit_idx in (0..8).rev() {
                bits.push((filler.unwrap_or(0) >> bit_idx) & 1 != 0);
            }
        }

        // Modulate.
        let samples = encoder.encode_frame(&bits, req.framing);

        // Key PTT.
        ptt_active.store(true, Ordering::Relaxed);
        if let Err(e) = ptt.as_mut().key() {
            ptt_active.store(false, Ordering::Relaxed);
            let _ = req.reply.send(TxResult::Error(format!("PTT key: {}", e)));
            continue;
        }

        {
            let _guard = PttGuard {
                ptt: ptt.as_mut(),
                ptt_active: &ptt_active,
                channel_id: &channel_id,
            };

            // Write audio with 5-second timeout.
            let write_start = std::time::Instant::now();
            let mut offset = 0;
            while offset < samples.len() {
                if write_start.elapsed() > std::time::Duration::from_secs(5) {
                    tracing::error!(channel = %channel_id, "TX audio write timeout");
                    break;
                }
                let written = audio_out.write(&samples[offset..]);
                if written == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                offset += written;
            }
        } // _guard drops here, unkeys PTT

        let _ = req.reply.send(TxResult::Accepted);
    }

    tracing::debug!(channel = %channel_id, "TX thread exiting");
}

fn flags_for(lead: Option<std::time::Duration>, bit_rate: f64, whole_flags: usize) -> usize {
    let Some(lead) = lead else { return whole_flags };
    if lead.is_zero() {
        return 0;
    }
    let flags = (lead.as_secs_f64() * bit_rate / 8.0).round() as usize;
    flags.max(1)
}

#[cfg(test)]
mod tests {
    mod drain;
    mod dsss;
    mod ldpc;
    mod legacy;
    mod oqpsk;

    use super::*;
    use std::time::Duration;

    #[test]
    fn a_channel_that_says_nothing_keys_up_for_as_long_as_it_always_did() {
        assert_eq!(flags_for(None, 1200.0, TX_PREAMBLE_FLAGS), 32);
        assert_eq!(flags_for(None, 9600.0, TX_TAIL_FLAGS), 4);
    }

    #[test]
    fn a_lead_in_milliseconds_is_as_many_flags_as_the_rate_sends() {
        // 32 flags at 1200 baud is what the constant was worth: 213ms.
        assert_eq!(flags_for(Some(Duration::from_millis(213)), 1200.0, 32), 32);
        assert_eq!(flags_for(Some(Duration::from_millis(27)), 1200.0, 4), 4);
        // The same milliseconds at 9600 are eight times the flags.
        assert_eq!(flags_for(Some(Duration::from_millis(213)), 9600.0, 32), 256);
        assert_eq!(flags_for(Some(Duration::from_millis(100)), 1200.0, 32), 15);
    }

    #[test]
    fn a_lead_of_nothing_sends_no_flags_and_any_lead_at_all_sends_one() {
        assert_eq!(flags_for(Some(Duration::ZERO), 1200.0, 32), 0);
        assert_eq!(flags_for(Some(Duration::from_millis(1)), 1200.0, 32), 1);
    }
}
