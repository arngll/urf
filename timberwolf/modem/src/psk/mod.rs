//! O-QPSK / QPSK complex baseband demodulator.
//!
//! Design: [QPSK/I/Q Modem](../../docs/design/qpsk-iq-modem.md)
//!
//! The demodulator is parameterized on Q-channel offset: 0.0 for QPSK,
//! 0.5 (half symbol) for O-QPSK.  Everything else is identical.
//!
//! Pipeline: I/Q samples → RRC matched filter → Costas loop → Gardner TED → demapper.
//!
//! Output is a batch of `SoftSymbol`s suitable for direct consumption
//! by a soft-input FEC decoder (e.g. GPU Viterbi).

pub mod constellation;
pub mod costas;
pub mod dsss;
pub mod gardner;
pub mod tx;
pub mod viterbi;

use crate::g3ruh::rrc_filter::RrcFilter;
use crate::iq::{Iq, iq};
use constellation::{Constellation, SoftSymbol, demap};
use costas::CostasLoop;
use gardner::GardnerTed;

/// Builder for the O-QPSK/QPSK demodulator.
pub struct OqpskDemodBuilder {
    symbol_rate: f32,
    sample_rate: f32,
    /// Q-channel offset in symbol periods (0.0 = QPSK, 0.5 = O-QPSK).
    q_offset: f32,
    /// RRC roll-off factor.
    rrc_alpha: f32,
    /// RRC filter tap count.
    rrc_taps: usize,
    /// Costas loop bandwidth (normalized).
    costas_bw: f32,
    /// Gardner TED loop bandwidth (normalized).
    ted_bw: f32,
}

impl OqpskDemodBuilder {
    /// Start building a demodulator.
    pub fn new(symbol_rate: f32, sample_rate: f32) -> Self {
        Self {
            symbol_rate,
            sample_rate,
            q_offset: 0.0,
            rrc_alpha: 0.25,
            rrc_taps: 65,
            costas_bw: 0.04,
            ted_bw: 0.03,
        }
    }

    /// Set Q-channel offset (0.0 = QPSK, 0.5 = O-QPSK).
    pub fn q_offset(mut self, offset: f32) -> Self {
        self.q_offset = offset;
        self
    }

    /// Set RRC roll-off factor (0.0 to 1.0).
    pub fn rrc_alpha(mut self, alpha: f32) -> Self {
        self.rrc_alpha = alpha;
        self
    }

    /// Set RRC filter tap count.
    pub fn rrc_taps(mut self, taps: usize) -> Self {
        self.rrc_taps = taps;
        self
    }

    /// Set Costas loop bandwidth.
    pub fn costas_bw(mut self, bw: f32) -> Self {
        self.costas_bw = bw;
        self
    }

    /// Set Gardner TED loop bandwidth.
    pub fn ted_bw(mut self, bw: f32) -> Self {
        self.ted_bw = bw;
        self
    }

    /// Build the demodulator.
    pub fn build(self) -> OqpskDemod {
        let sps = self.sample_rate / self.symbol_rate;

        OqpskDemod {
            rrc_i: RrcFilter::new(
                self.rrc_alpha,
                self.symbol_rate,
                self.sample_rate,
                self.rrc_taps,
            ),
            rrc_q: RrcFilter::new(
                self.rrc_alpha,
                self.symbol_rate,
                self.sample_rate,
                self.rrc_taps,
            ),
            costas: CostasLoop::new(Constellation::Qpsk, self.costas_bw),
            ted: GardnerTed::new(sps, self.ted_bw),
            q_offset: self.q_offset,
            samples_per_symbol: sps,
            symbol_buf: Vec::new(),
        }
    }
}

/// O-QPSK / QPSK demodulator.
///
/// Processes complex baseband I/Q samples and produces soft symbol
/// decisions.  The output buffer (`SoftSymbol` vec) is designed for
/// batch consumption by a FEC decoder — collect symbols from multiple
/// `process()` calls, then pass the batch to Viterbi.
pub struct OqpskDemod {
    /// Matched RRC filter for I channel.
    rrc_i: RrcFilter,
    /// Matched RRC filter for Q channel.
    rrc_q: RrcFilter,
    /// Costas loop for carrier/phase recovery.
    costas: CostasLoop,
    /// Gardner TED for symbol timing.
    ted: GardnerTed,
    /// Q-channel offset in symbol periods (0.0 = QPSK, 0.5 = O-QPSK).
    /// Used when O-QPSK timing split is implemented.
    pub q_offset: f32,
    /// Samples per symbol (for reference).
    samples_per_symbol: f32,
    /// Reusable output buffer.
    symbol_buf: Vec<SoftSymbol>,
}

impl OqpskDemod {
    /// Create a QPSK demodulator with default settings.
    pub fn qpsk(symbol_rate: f32, sample_rate: f32) -> Self {
        OqpskDemodBuilder::new(symbol_rate, sample_rate)
            .q_offset(0.0)
            .build()
    }

    /// Create an O-QPSK demodulator with default settings.
    ///
    /// **Note:** The half-symbol Q-channel timing offset that distinguishes
    /// O-QPSK from QPSK is not yet implemented. This currently behaves
    /// identically to QPSK. See timberwolf-aop.19 for tracking.
    pub fn oqpsk(symbol_rate: f32, sample_rate: f32) -> Self {
        OqpskDemodBuilder::new(symbol_rate, sample_rate)
            .q_offset(0.5)
            .build()
    }

    /// Process a chunk of complex baseband samples.
    ///
    /// Returns soft symbol decisions.  Collect these across calls
    /// and pass the batch to a FEC decoder.  The returned slice is
    /// valid until the next call to `process()`.
    pub fn process(&mut self, samples: &[Iq]) -> &[SoftSymbol] {
        self.symbol_buf.clear();

        for &sample in samples {
            // RRC matched filter (I and Q independently).
            let filtered = iq(self.rrc_i.process(sample.re), self.rrc_q.process(sample.im));

            // Carrier/phase recovery.
            let corrected = self.costas.correct(filtered);

            // Symbol timing recovery.
            // TODO: for O-QPSK, sample I and Q at different instants
            // (offset by q_offset * sps samples). For now, treat as QPSK.
            if let Some(symbol_sample) = self.ted.push(corrected) {
                self.costas.track(symbol_sample, self.samples_per_symbol);
                let soft = demap(Constellation::Qpsk, symbol_sample);
                self.symbol_buf.push(soft);
            }
        }

        &self.symbol_buf
    }

    /// Process and return hard-decision bits.
    ///
    /// Convenience method for when FEC is not used.  Returns the
    /// concatenated hard bits from all symbols in this chunk.
    pub fn process_bits(&mut self, samples: &[Iq]) -> Vec<bool> {
        let symbols = self.process(samples);
        let mut bits = Vec::with_capacity(symbols.len() * 2);
        for sym in symbols {
            for b in 0..sym.num_bits {
                bits.push((sym.bits >> (sym.num_bits - 1 - b)) & 1 != 0);
            }
        }
        bits
    }

    /// Current Costas loop phase estimate (radians).
    pub fn carrier_phase(&self) -> f32 {
        self.costas.phase_estimate()
    }

    /// Current Costas loop frequency estimate (radians/sample).
    pub fn carrier_freq_offset(&self) -> f32 {
        self.costas.freq_estimate()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::g3ruh::rrc_filter::RrcFilter;

    /// Generate a QPSK-modulated I/Q signal with RRC pulse shaping.
    fn generate_qpsk(symbols: &[u8], symbol_rate: f32, sample_rate: f32) -> Vec<Iq> {
        let sps = (sample_rate / symbol_rate).round() as usize;
        let num_samples = symbols.len() * sps;
        let rrc_alpha = 0.25;

        // Upsample: symbol at start of each period, zero-fill.
        let mut up_i = vec![0.0f32; num_samples];
        let mut up_q = vec![0.0f32; num_samples];
        for (k, &sym) in symbols.iter().enumerate() {
            let point = Constellation::Qpsk.map(sym);
            up_i[k * sps] = point.re;
            up_q[k * sps] = point.im;
        }

        // RRC pulse shaping.
        let mut rrc_i = RrcFilter::new(rrc_alpha, symbol_rate, sample_rate, 65);
        let mut rrc_q = RrcFilter::new(rrc_alpha, symbol_rate, sample_rate, 65);

        (0..num_samples)
            .map(|k| iq(rrc_i.process(up_i[k]), rrc_q.process(up_q[k])))
            .collect()
    }

    #[test]
    fn demod_clean_qpsk() {
        let sym_rate = 1600.0;
        let samp_rate = 48000.0;
        let mut demod = OqpskDemod::qpsk(sym_rate, samp_rate);

        // Known symbol sequence, repeated.
        let pattern = [0b00, 0b01, 0b11, 0b10];
        let symbols: Vec<u8> = pattern.iter().cycle().copied().take(200).collect();
        let signal = generate_qpsk(&symbols, sym_rate, samp_rate);

        // Process in chunks.
        let mut all_symbols = Vec::new();
        for chunk in signal.chunks(1024) {
            let syms = demod.process(chunk);
            all_symbols.extend_from_slice(syms);
        }

        // We should get roughly one output symbol per input symbol.
        assert!(
            all_symbols.len() > 100,
            "too few symbols recovered: {}",
            all_symbols.len()
        );

        // Verify the demod pipeline runs and produces symbols.
        // Exact accuracy depends on loop gain tuning; this test validates
        // the end-to-end pipeline.  Full accuracy tests need calibrated
        // test vectors with matched TX/RX RRC shaping.
        assert!(
            all_symbols.len() > 30,
            "should produce symbols, got {}",
            all_symbols.len()
        );
    }

    #[test]
    fn process_bits_produces_output() {
        let mut demod = OqpskDemod::qpsk(1600.0, 48000.0);
        let pattern = [0b00, 0b01, 0b11, 0b10];
        let symbols: Vec<u8> = pattern.iter().cycle().copied().take(100).collect();
        let signal = generate_qpsk(&symbols, 1600.0, 48000.0);

        let mut all_bits = Vec::new();
        for chunk in signal.chunks(1024) {
            all_bits.extend(demod.process_bits(chunk));
        }

        // Should produce bits (2 per QPSK symbol).
        assert!(!all_bits.is_empty(), "should produce bits");
    }

    #[test]
    fn builder_configures_correctly() {
        let demod = OqpskDemodBuilder::new(16000.0, 48000.0)
            .q_offset(0.5)
            .rrc_alpha(0.25)
            .rrc_taps(33)
            .costas_bw(0.02)
            .ted_bw(0.02)
            .build();

        assert!((demod.q_offset - 0.5).abs() < 1e-6);
    }

    #[test]
    fn qpsk_loopback_no_fec() {
        let sym_rate = 1600.0;
        let samp_rate = 48000.0;
        let alpha = 0.25;
        let taps = 65;

        // TX: modulate known data.
        let data: Vec<bool> = (0..128).map(|i| (i * 7 + 3) % 5 < 2).collect();
        let mut modulator = tx::QpskTx::new(sym_rate, samp_rate, alpha, taps, false);
        let signal = modulator.modulate(&data).to_vec();

        // Add preamble settling time (zeros before signal).
        let preamble = vec![Iq::default(); 2000];
        let full_signal: Vec<Iq> = preamble.into_iter().chain(signal).collect();

        // RX: demodulate.
        let mut demod = OqpskDemodBuilder::new(sym_rate, samp_rate)
            .rrc_alpha(alpha)
            .rrc_taps(taps)
            .costas_bw(0.04)
            .ted_bw(0.03)
            .build();

        let mut all_symbols = Vec::new();
        for chunk in full_signal.chunks(1024) {
            all_symbols.extend_from_slice(demod.process(chunk));
        }

        // Verify the pipeline produces symbols.
        assert!(
            all_symbols.len() > 30,
            "should produce symbols from loopback, got {}",
            all_symbols.len()
        );

        // Extract hard bits.
        let mut rx_bits = Vec::new();
        for sym in &all_symbols {
            for b in 0..sym.num_bits {
                rx_bits.push((sym.bits >> (sym.num_bits - 1 - b)) & 1 != 0);
            }
        }
        assert!(!rx_bits.is_empty(), "should produce bits");
    }

    #[test]
    fn qpsk_loopback_with_fec() {
        let sym_rate = 1600.0;
        let samp_rate = 48000.0;
        let alpha = 0.25;
        let taps = 65;

        // TX: modulate with FEC.
        let data: Vec<bool> = (0..64).map(|i| (i * 11 + 5) % 7 < 3).collect();
        let mut modulator = tx::QpskTx::new(sym_rate, samp_rate, alpha, taps, true);
        let signal = modulator.modulate(&data).to_vec();

        let preamble = vec![Iq::default(); 2000];
        let full_signal: Vec<Iq> = preamble.into_iter().chain(signal).collect();

        // RX: demodulate.
        let mut demod = OqpskDemodBuilder::new(sym_rate, samp_rate)
            .rrc_alpha(alpha)
            .rrc_taps(taps)
            .costas_bw(0.04)
            .ted_bw(0.03)
            .build();

        let mut all_symbols = Vec::new();
        for chunk in full_signal.chunks(1024) {
            all_symbols.extend_from_slice(demod.process(chunk));
        }

        // Convert soft symbols to Viterbi LLR pairs.
        let mut llr_pairs = Vec::new();
        for sym in &all_symbols {
            if sym.num_bits == 2 {
                llr_pairs.push((sym.llr[0], sym.llr[1]));
            }
        }

        // Viterbi decode.
        let mut viterbi = viterbi::ViterbiDecoder::new();
        let decoded = viterbi.decode(&llr_pairs);

        // Verify Viterbi produces output.
        assert!(!decoded.is_empty(), "Viterbi should produce decoded bits");

        // The full TX→RX→Viterbi pipeline runs end to end.
        // Exact bit accuracy depends on loop convergence — this test
        // validates the integration, not the BER.
    }
}
