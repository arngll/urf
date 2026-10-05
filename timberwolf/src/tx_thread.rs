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
use twmodem::channel::{Signal, Tx};

use crate::config::{self, Modulation, ModulationConfig};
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

struct TxEncoder {
    modulator: Tx,
    iq_adapter: IqAdapter,
}

impl TxEncoder {
    fn audio(&mut self, signal: Signal) -> Vec<f32> {
        match signal {
            Signal::Real(samples) => samples,
            Signal::Iq(samples) => {
                let mut real = vec![0.0; samples.len() * 2];
                let len = self.iq_adapter.from_iq(&samples, &mut real);
                real.truncate(len);
                real
            }
        }
    }

    #[cfg(test)]
    fn encode_frame(&mut self, bits: &[bool], framing: config::Framing) -> Vec<f32> {
        let signal = self.modulator.burst(bits, framing);
        self.audio(signal)
    }

    #[cfg(test)]
    fn encode(&mut self, bits: &[bool]) -> Vec<f32> {
        let signal = self.modulator.modulate(bits, config::Framing::Hdlc);
        self.audio(signal)
    }
}

fn build_encoders(
    modulations: &[ModulationConfig],
    sample_rate: f32,
) -> HashMap<Modulation, TxEncoder> {
    modulations
        .iter()
        .map(|modulation| {
            let iq_mode = match modulation {
                ModulationConfig::Qpsk(psk) | ModulationConfig::Oqpsk(psk) => match psk.baseband {
                    config::BasebandMode::Direct => IqMode::Direct,
                    config::BasebandMode::Carrier { carrier_hz } => IqMode::Carrier { carrier_hz },
                },
                _ => IqMode::Direct,
            };
            (
                modulation.modulation_type(),
                TxEncoder {
                    modulator: Tx::new(modulation.modem(), sample_rate),
                    iq_adapter: IqAdapter::new(iq_mode, sample_rate),
                },
            )
        })
        .collect()
}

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

        let signal = match encoder
            .modulator
            .encode(&req.payload, req.framing, tx_delay, tx_tail)
        {
            Ok(signal) => signal,
            Err(error) => {
                let _ = req.reply.send(TxResult::Error(error));
                continue;
            }
        };
        let samples = encoder.audio(signal);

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

#[cfg(test)]
mod tests {
    mod drain;
    mod dsss;
    mod ldpc;
    mod legacy;
    mod oqpsk;

    use super::*;
}
