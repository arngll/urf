//! PSK transmit modulator.
//!
//! Encodes data bits with the channel code, if there is one, maps them to
//! constellation points, and shapes the points with an RRC filter.  The
//! output is complex baseband I/Q samples for the audio adapter.

use super::coding::{Code, Encoder};
use super::constellation::Constellation;
use super::{Mode, delay::Delay};
use crate::filter::{Fir, rrc};
use crate::iq::{Iq, iq};

/// PSK transmit modulator.
pub struct Tx {
    constellation: Constellation,
    rrc_i: Fir,
    rrc_q: Fir,
    samples_per_symbol: usize,
    encoder: Encoder,
    output_buf: Vec<Iq>,
    q_delay: Delay,
    filter_tail: usize,
    mode: Mode,
    pending: bool,
}

impl Tx {
    /// Create a QPSK transmitter.
    pub fn new(
        symbol_rate: f32,
        sample_rate: f32,
        rrc_alpha: f32,
        rrc_taps: usize,
        coding: Code,
    ) -> Self {
        let sps = (sample_rate / symbol_rate).round() as usize;
        Self {
            constellation: Constellation::Qpsk,
            rrc_i: Fir::new(&rrc(rrc_alpha, symbol_rate, sample_rate, rrc_taps)),
            rrc_q: Fir::new(&rrc(rrc_alpha, symbol_rate, sample_rate, rrc_taps)),
            samples_per_symbol: sps,
            encoder: coding.encoder(),
            output_buf: Vec::new(),
            q_delay: Delay::new(0.0),
            filter_tail: rrc_taps.saturating_sub(1),
            mode: Mode::Qpsk,
            pending: false,
        }
    }

    #[must_use]
    pub fn mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self.constellation = mode.constellation();
        self.q_delay = Delay::new(mode.delay(self.samples_per_symbol as f32));
        self
    }

    pub fn finish(&mut self) -> &[Iq] {
        self.output_buf.clear();
        if std::mem::take(&mut self.pending) {
            let channel_bits = self.encoder.finish();
            self.shape(&channel_bits);
            let stagger = self.mode.delay(self.samples_per_symbol as f32).ceil() as usize;
            for _ in 0..self.filter_tail + stagger {
                let i = self.rrc_i.process(0.0);
                let q = self.rrc_q.process(0.0);
                self.output_buf.push(iq(i, self.q_delay.push(q)));
            }
            self.rrc_i.clear();
            self.rrc_q.clear();
            self.q_delay = Delay::new(self.mode.delay(self.samples_per_symbol as f32));
        }
        &self.output_buf
    }

    /// Modulate data bits into complex baseband samples.
    ///
    /// The output is RRC-shaped I/Q ready for the audio adapter.
    pub fn modulate(&mut self, data_bits: &[bool]) -> &[Iq] {
        self.output_buf.clear();

        self.pending |= !data_bits.is_empty();
        let channel_bits = self.encoder.encode(data_bits);
        self.shape(&channel_bits);

        &self.output_buf
    }

    fn shape(&mut self, channel_bits: &[bool]) {
        // Map each group of bits to a symbol.
        let bits_per_sym = self.constellation.bits_per_symbol() as usize;
        for chunk in channel_bits.chunks(bits_per_sym) {
            let mut sym = 0u8;
            for (j, &bit) in chunk.iter().enumerate() {
                if bit {
                    sym |= 1 << (bits_per_sym - 1 - j);
                }
            }
            let point = self.constellation.map(sym);

            // Upsample by following the symbol's point with sps-1 zeros, and
            // shape the result with the RRC filters.
            let shaped_i = self.rrc_i.process(point.re);
            let shaped_q = self.rrc_q.process(point.im);
            self.output_buf.push(iq(shaped_i, self.q_delay.push(shaped_q)));

            for _ in 1..self.samples_per_symbol {
                let si = self.rrc_i.process(0.0);
                let sq = self.rrc_q.process(0.0);
                self.output_buf.push(iq(si, self.q_delay.push(sq)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_is_empty_until_symbols_are_pending() {
        let mut tx = Tx::new(16000.0, 48000.0, 0.25, 65, Code::None);
        assert_eq!(tx.finish(), &[]);
        assert_eq!(tx.modulate(&[false, false]).len(), 3);
        assert_eq!(tx.finish().len(), 64);
        assert_eq!(tx.finish(), &[]);
        assert_eq!(tx.modulate(&[]), &[]);
        assert_eq!(tx.finish(), &[]);
    }

    #[test]
    fn modulate_produces_samples() {
        let mut tx = Tx::new(1600.0, 48000.0, 0.25, 65, crate::psk::coding::Code::None);
        let bits: Vec<bool> = (0..32).map(|i| i % 3 == 0).collect();
        let samples = tx.modulate(&bits);
        // 32 bits / 2 bits per QPSK symbol = 16 symbols.
        // 16 symbols * 30 samples/symbol = 480 samples.
        assert!(samples.len() > 400, "got {} samples", samples.len());
    }

    #[test]
    fn modulate_with_fec_produces_more_samples() {
        let bits: Vec<bool> = (0..32).map(|i| i % 3 == 0).collect();

        let mut tx_no_fec = Tx::new(1600.0, 48000.0, 0.25, 65, crate::psk::coding::Code::None);
        let no_fec_len = tx_no_fec.modulate(&bits).len();

        let mut tx_fec = Tx::new(1600.0, 48000.0, 0.25, 65, crate::psk::coding::Code::ViterbiK7);
        let fec_len = tx_fec.modulate(&bits).len();

        // The rate-1/2 code doubles the number of bits.
        assert!(
            fec_len > no_fec_len,
            "FEC should produce more samples: {} vs {}",
            fec_len,
            no_fec_len
        );
    }

    #[test]
    fn output_has_energy() {
        let mut tx = Tx::new(1600.0, 48000.0, 0.25, 65, crate::psk::coding::Code::None);
        let bits: Vec<bool> = (0..64).map(|i| i % 2 == 0).collect();
        let samples = tx.modulate(&bits);

        let energy: f32 = samples.iter().map(|s| s.norm_sqr()).sum::<f32>() / samples.len() as f32;
        assert!(energy > 0.001, "output should have energy, got {}", energy);
    }
}
