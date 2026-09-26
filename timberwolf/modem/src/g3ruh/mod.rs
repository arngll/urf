//! G3RUH 9600 baud modulator and demodulator.
//!
//! G3RUH 9600 is a direct FSK mode used for high-speed packet radio.
//! Unlike AFSK 1200, there are no mark/space tones -- the signal is
//! baseband NRZ data shaped by a root raised cosine filter.
//!
//! The demodulator outputs raw symbols only.  NRZI decoding and
//! descrambling are L2 concerns applied by the caller (the G3RUH HDLC
//! path needs NRZI + descramble, but other protocols on the same
//! modulation may not).
//!
//! Demodulator pipeline:
//!   audio samples -> DC block -> RRC matched filter -> timing recovery -> raw symbols.
//!
//! Modulator (TX) pipeline:
//!   data bits -> scramble -> NRZ baseband -> RRC pulse shaping -> audio samples.

pub mod clock_recovery;
pub mod descrambler;
mod mueller_muller;
mod polyphase;
pub mod rrc_filter;
pub mod tx;

use crate::dc_block::DcBlocker;
use mueller_muller::MuellerMuller;
use polyphase::PolyphaseInterpolator;
use rrc_filter::RrcFilter;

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
            dc_block: DcBlocker::new(0.998),
            matched_rrc,
            timing,
        }
    }
}

/// G3RUH 9600 demodulator.
///
/// Outputs raw symbols.  The caller applies NRZI decoding and
/// descrambling depending on the L2 protocol in use.
pub struct G3ruh9600Demod {
    dc_block: DcBlocker,
    matched_rrc: Option<RrcFilter>,
    timing: TimingImpl,
}

impl G3ruh9600Demod {
    /// Create a new G3RUH 9600 demodulator with default settings.
    pub fn new(sample_rate: f32) -> Self {
        G3ruh9600DemodBuilder::new(sample_rate).build()
    }

    /// Process a buffer of audio samples and return raw symbols.
    ///
    /// Samples should be normalized to the range -1.0 to 1.0. Returns
    /// raw slicer decisions (`true` = positive, `false` = negative).
    /// The caller is responsible for NRZI decoding and descrambling.
    pub fn process(&mut self, samples: &[f32]) -> Vec<bool> {
        self.process_soft(samples)
            .into_iter()
            .map(|(sym, _)| sym)
            .collect()
    }

    /// Process samples and return soft-decision symbols.
    ///
    /// Each element is (symbol, confidence) where confidence is the
    /// absolute sample magnitude at the decision point. Higher magnitude
    /// means higher confidence in the symbol decision.
    pub fn process_soft(&mut self, samples: &[f32]) -> Vec<(bool, f32)> {
        let mut symbols = Vec::new();

        for &raw in samples {
            // DC removal first, then optional matched RRC filter.
            let dc_removed = self.dc_block.process(raw);
            let sample = match &mut self.matched_rrc {
                Some(rrc) => rrc.process(dc_removed),
                None => dc_removed,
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
                            symbols.push((filtered >= 0.0, filtered.abs()));
                        }
                    }
                }
                TimingImpl::MuellerMuller(mm) => {
                    if let Some(symbol) = mm.push_sample(sample) {
                        symbols.push((symbol, sample.abs()));
                    }
                }
            }
        }

        symbols
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nrzi::NrziDecoder;
    use descrambler::G3ruhDescrambler;
    use tx::G3ruh9600Tx;

    const SAMPLE_RATE: f32 = 48000.0;

    fn descramble_nrzi(symbols: &[bool]) -> Vec<bool> {
        let mut nrzi = NrziDecoder::new();
        let mut descrambler = G3ruhDescrambler::new();
        symbols
            .iter()
            .map(|&s| {
                let descrambled = descrambler.descramble_bit(s);
                nrzi.decode(descrambled)
            })
            .collect()
    }

    #[test]
    fn demod_alternating_bits() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        // Alternating bits — easy for clock recovery.
        let bits: Vec<bool> = (0..300).map(|i| i % 2 == 0).collect();

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        // Should recover a reasonable number of symbols.
        assert!(
            recovered.len() >= 100,
            "Expected at least 100 recovered symbols, got {}",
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
        let recovered = descramble_nrzi(&demod.process(&samples));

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
        let recovered = descramble_nrzi(&demod.process(&samples));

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
        let recovered = descramble_nrzi(&demod.process(&samples));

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
        let recovered = descramble_nrzi(&demod.process(&samples));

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
        let recovered = descramble_nrzi(&demod.process(&samples));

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

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::strategy::{self, Clock, clocked_bits, locked};

    /// The largest rate error the zero-crossing loop holds, as a fraction
    /// of the baud rate.
    const RATE_ERROR: f64 = 0.002;
    /// The roll-off of the G3RUH pulse, its transmit and receive RRC
    /// filters together.
    const ROLLOFF: f64 = 0.5;
    /// Bits the loop takes to lock.
    /// The 1010 preamble ahead of the data, in symbols.
    const PREAMBLE: usize = 64;
    const LOCK: usize = PREAMBLE;

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_zero_crossing_loop_locks_to_any_phase_within_its_rate_error(
            phase in 0.0f64..1.0,
            rate_error in -RATE_ERROR..=RATE_ERROR,
            bits in clocked_bits(PREAMBLE, 6, 300),
        ) {
            let clock = Clock {
                samples_per_symbol: 48000.0 / f64::from(BAUD_RATE_9600),
                phase,
                rate_error,
            };
            let levels: Vec<f32> = bits.iter().map(|&bit| if bit { 1.0 } else { -1.0 }).collect();
            let recovered = G3ruh9600Demod::new(48000.0).process(&clock.raised_cosine(&levels, ROLLOFF));
            prop_assert_eq!(locked(&recovered, &bits, LOCK), Ok(()));
        }
    }
}
