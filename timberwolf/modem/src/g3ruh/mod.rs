//! G3RUH 9600 baud modulator and demodulator.
//!
//! G3RUH 9600 is a direct FSK mode used for high-speed packet radio.
//! Unlike AFSK 1200, there are no mark/space tones -- the signal is
//! baseband NRZ data shaped by a root raised cosine filter. A
//! self-synchronizing scrambler (polynomial x^17 + x^12 + 1) provides
//! DC balance and transition density, eliminating the need for NRZI.
//!
//! Demodulator pipeline:
//!   audio samples -> DC block -> RRC matched filter -> timing recovery -> descramble -> data bits.
//!
//! Modulator (TX) pipeline:
//!   data bits -> scramble -> NRZ baseband -> RRC pulse shaping -> audio samples.

pub mod clock_recovery;
mod dc_block;
pub mod descrambler;
mod mueller_muller;
mod polyphase;
pub mod rrc_filter;
pub(crate) mod soft_viterbi;
pub mod tx;

use dc_block::DcBlocker;
use descrambler::G3ruhDescrambler;
use mueller_muller::MuellerMuller;
use polyphase::PolyphaseInterpolator;
use rrc_filter::RrcFilter;

use crate::nrzi::NrziDecoder;

/// RX-side matched RRC filter taps at native sample rate.
/// At 48kHz/9600baud = 5 samples/symbol, we need a short filter.
/// Span of 4 symbols * 5 samples = 20 taps (must be odd).
const RX_RRC_TAPS: usize = 21;

/// Internal upsampling factor. 48kHz / 9600 = 5 samples/bit.
/// 3x gives 15 samples/bit for reliable DPLL tracking.
const UPSAMPLE: usize = 3;

/// Polyphase interpolation filter length (total taps, must be multiple of UPSAMPLE).
const INTERP_TAPS: usize = 60;

/// Baud rate for G3RUH 9600.
pub(crate) const BAUD_RATE_9600: f32 = 9600.0;

/// Default DPLL phase correction factor.
const DEFAULT_DPLL_CORRECTION: f32 = 0.08;

/// Timing recovery algorithm selection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimingRecovery {
    /// Zero-crossing DPLL with polyphase 3x upsampling (default).
    ZeroCrossing,
    /// Mueller & Müller symbol-rate timing recovery.
    MuellerMuller,
}

/// Internal timing recovery implementation.
enum TimingImpl {
    ZeroCrossing {
        interp: PolyphaseInterpolator,
        phase: f32,
        phase_inc: f32,
        last_sample: f32,
        lpf_state: f32,
        lpf_alpha: f32,
        dpll_correction: f32,
    },
    MuellerMuller(MuellerMuller),
}

/// Default lowpass filter coefficient (tuned empirically, optimal 0.20-0.26).
const DEFAULT_LPF_ALPHA: f32 = 0.25;

/// Builder for configuring a G3RUH 9600 demodulator.
pub struct G3ruh9600DemodBuilder {
    sample_rate: f32,
    dpll_correction: f32,
    lpf_alpha: f32,
    start_phase: f32,
    timing: TimingRecovery,
    mm_kp_ki: Option<(f32, f32)>,
    matched_rrc: bool,
}

impl G3ruh9600DemodBuilder {
    /// Start building a demodulator for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            dpll_correction: DEFAULT_DPLL_CORRECTION,
            lpf_alpha: DEFAULT_LPF_ALPHA,
            start_phase: 0.0,
            timing: TimingRecovery::ZeroCrossing,
            mm_kp_ki: None,
            matched_rrc: false,
        }
    }

    /// Enable RX-side matched RRC filter before timing recovery.
    pub fn matched_rrc(mut self, enable: bool) -> Self {
        self.matched_rrc = enable;
        self
    }

    /// Set the DPLL phase correction factor.
    pub fn dpll_correction(mut self, correction: f32) -> Self {
        self.dpll_correction = correction;
        self
    }

    /// Set the lowpass filter coefficient.
    pub fn lpf_alpha(mut self, alpha: f32) -> Self {
        self.lpf_alpha = alpha;
        self
    }

    /// Set the initial DPLL phase (0.0 to 1.0).
    pub fn start_phase(mut self, phase: f32) -> Self {
        self.start_phase = phase;
        self
    }

    /// Set the timing recovery algorithm.
    pub fn timing(mut self, timing: TimingRecovery) -> Self {
        self.timing = timing;
        self
    }

    /// Override the Mueller & Muller PI loop gains.
    ///
    /// Only takes effect when `timing` is set to `MuellerMuller`.
    pub fn mm_gains(mut self, kp: f32, ki: f32) -> Self {
        self.mm_kp_ki = Some((kp, ki));
        self
    }

    /// Build the configured demodulator.
    pub fn build(self) -> G3ruh9600Demod {
        let timing = match self.timing {
            TimingRecovery::ZeroCrossing => {
                let upsampled_rate = self.sample_rate * UPSAMPLE as f32;
                TimingImpl::ZeroCrossing {
                    interp: PolyphaseInterpolator::new(UPSAMPLE, INTERP_TAPS, self.sample_rate),
                    phase: self.start_phase,
                    phase_inc: BAUD_RATE_9600 / upsampled_rate,
                    last_sample: 0.0,
                    lpf_state: 0.0,
                    lpf_alpha: self.lpf_alpha,
                    dpll_correction: self.dpll_correction,
                }
            }
            TimingRecovery::MuellerMuller => {
                let mm = match self.mm_kp_ki {
                    Some((kp, ki)) => {
                        MuellerMuller::with_gains(self.sample_rate, BAUD_RATE_9600, kp, ki)
                    }
                    None => MuellerMuller::new(self.sample_rate, BAUD_RATE_9600),
                };
                TimingImpl::MuellerMuller(mm)
            }
        };
        let matched_rrc = if self.matched_rrc {
            Some(RrcFilter::new(
                rrc_filter::DEFAULT_ALPHA,
                BAUD_RATE_9600,
                self.sample_rate,
                RX_RRC_TAPS,
            ))
        } else {
            None
        };

        G3ruh9600Demod {
            dc_block: DcBlocker::new(),
            matched_rrc,
            timing,
            nrzi: NrziDecoder::new(),
            descrambler: G3ruhDescrambler::new(),
        }
    }
}

pub struct G3ruh9600Demod {
    dc_block: DcBlocker,
    matched_rrc: Option<RrcFilter>,
    timing: TimingImpl,
    nrzi: NrziDecoder,
    descrambler: G3ruhDescrambler,
}

impl G3ruh9600Demod {
    /// Create a new G3RUH 9600 demodulator with default settings.
    pub fn new(sample_rate: f32) -> Self {
        G3ruh9600DemodBuilder::new(sample_rate).build()
    }

    /// Process a buffer of audio samples and return recovered data bits.
    ///
    /// Samples should be normalized to the range -1.0 to 1.0. Returns
    /// descrambled data bits after NRZI decoding.
    pub fn process(&mut self, samples: &[f32]) -> Vec<bool> {
        self.process_soft(samples)
            .into_iter()
            .map(|(bit, _)| bit)
            .collect()
    }

    /// Process samples and return soft-decision bits.
    ///
    /// Each element is (bit_decision, confidence) where confidence is the
    /// absolute sample magnitude at the decision point. Higher magnitude
    /// means higher confidence in the bit decision.
    pub fn process_soft(&mut self, samples: &[f32]) -> Vec<(bool, f32)> {
        let mut bits = Vec::new();
        let nrzi = &mut self.nrzi;
        let descrambler = &mut self.descrambler;

        // Helper closure for NRZI + descramble.
        let mut decode_symbol = |symbol: bool, confidence: f32| {
            let nrzi_bit = nrzi.decode(symbol);
            let data_bit = descrambler.descramble_bit(nrzi_bit);
            bits.push((data_bit, confidence));
        };

        for &raw in samples {
            // Optional matched RRC filter at native sample rate.
            let sample = match &mut self.matched_rrc {
                Some(rrc) => rrc.process(raw),
                None => raw,
            };
            match &mut self.timing {
                TimingImpl::ZeroCrossing {
                    interp,
                    phase,
                    phase_inc,
                    last_sample,
                    lpf_state,
                    lpf_alpha,
                    dpll_correction,
                } => {
                    let mut interp_out = [0.0f32; UPSAMPLE];
                    interp.interpolate(sample, &mut interp_out);

                    for &s in &interp_out {
                        *lpf_state += *lpf_alpha * (s - *lpf_state);
                        let filtered = *lpf_state;

                        let crossed = (*last_sample >= 0.0) != (filtered >= 0.0);
                        *last_sample = filtered;

                        if crossed {
                            if *phase < 0.5 {
                                *phase += *phase * *dpll_correction;
                            } else {
                                *phase -= (1.0 - *phase) * *dpll_correction;
                            }
                        }

                        *phase += *phase_inc;

                        if *phase >= 1.0 {
                            *phase -= 1.0;
                            decode_symbol(filtered >= 0.0, filtered.abs());
                        }
                    }
                }
                TimingImpl::MuellerMuller(mm) => {
                    if let Some(symbol) = mm.push_sample(sample) {
                        decode_symbol(symbol, sample.abs());
                    }
                }
            }
        }

        bits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tx::G3ruh9600Tx;

    const SAMPLE_RATE: f32 = 48000.0;

    #[test]
    fn demod_alternating_bits() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        // Alternating bits — easy for clock recovery.
        let bits: Vec<bool> = (0..300).map(|i| i % 2 == 0).collect();

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        // Should recover a reasonable number of bits.
        assert!(
            recovered.len() >= 100,
            "Expected at least 100 recovered bits, got {}",
            recovered.len()
        );
    }

    #[test]
    fn round_trip_with_preamble() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        // Preamble for clock lock + scrambler sync.
        let mut bits = Vec::new();
        for i in 0..100 {
            bits.push(i % 2 == 0);
        }

        let payload = [
            true, true, false, true, false, false, true, true, false, true, true, true, false,
            false, false, true,
        ];
        bits.extend_from_slice(&payload);

        // Postamble.
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        let found = recovered.windows(payload.len()).any(|w| w == payload);

        assert!(
            found,
            "Payload not found in recovered bits.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn demod_all_ones() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        // Preamble (alternating for clock lock).
        let mut bits = Vec::new();
        for i in 0..100 {
            bits.push(i % 2 == 0);
        }

        // Payload of all ones.
        let payload = vec![true; 30];
        bits.extend_from_slice(&payload);

        // Postamble.
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        // Look for a run of at least 20 consecutive ones.
        let target = vec![true; 20];
        let found = recovered
            .windows(target.len())
            .any(|w| w == target.as_slice());

        assert!(
            found,
            "Expected a run of at least 20 consecutive ones.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn demod_all_zeros() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        let mut bits = Vec::new();
        for i in 0..100 {
            bits.push(i % 2 == 0);
        }

        let payload = vec![false; 30];
        bits.extend_from_slice(&payload);

        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        // Look for a run of at least 20 consecutive zeros.
        let target = vec![false; 20];
        let found = recovered
            .windows(target.len())
            .any(|w| w == target.as_slice());

        assert!(
            found,
            "Expected a run of at least 20 consecutive zeros.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn round_trip_at_44100() {
        let sample_rate = 44100.0;
        let mut tx = G3ruh9600Tx::new(sample_rate);
        let mut demod = G3ruh9600Demod::new(sample_rate);

        let mut bits = Vec::new();
        for i in 0..100 {
            bits.push(i % 2 == 0);
        }

        let payload = [true, true, false, true, false, false, true, true];
        bits.extend_from_slice(&payload);

        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        let found = recovered.windows(payload.len()).any(|w| w == payload);

        assert!(
            found,
            "Payload not found at 44100 Hz.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn pseudo_random_payload_round_trip() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        let mut bits = Vec::new();
        for i in 0..120 {
            bits.push(i % 2 == 0);
        }

        // Pseudo-random payload.
        let payload: Vec<bool> = (0..60).map(|i| (i * 7 + 3) % 11 > 5).collect();
        bits.extend_from_slice(&payload);

        for i in 0..80 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        let found = recovered
            .windows(payload.len())
            .any(|w| w == payload.as_slice());

        assert!(
            found,
            "Pseudo-random payload not found.\nPayload: {payload:?}\nRecovered ({} bits): {recovered:?}",
            recovered.len()
        );
    }
}
