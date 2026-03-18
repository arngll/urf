//! AFSK 1200 modulator and demodulator.
//!
//! The demodulator pipeline is:
//! audio samples → [optional pre-emphasis] → mark/space correlator
//! → timing recovery (DPLL or Mueller & Müller) → raw symbols.
//!
//! The demodulator outputs raw mark/space symbols (`true` = mark,
//! `false` = space).  Protocol-level encoding (NRZI for HDLC/FX.25,
//! nothing for IL2P) is the caller's responsibility.
//!
//! The modulator (TX) pipeline is:
//! data bits → NRZI encode → continuous-phase sine synthesis → audio samples.

mod bandpass;
pub(crate) mod clock_recovery;
pub(crate) mod correlator;
mod discriminator;
pub(crate) mod emphasis;
mod mueller_muller;
pub mod tx;

use bandpass::BiquadBandpass;
use clock_recovery::ClockRecovery;
use correlator::Correlator;
use discriminator::Discriminator;
use emphasis::PreEmphasis;
use mueller_muller::AfskMuellerMuller;

use crate::dc_block::{Agc, DcBlocker};

/// Mark tone frequency (Hz) — binary 1.
pub(crate) const MARK_FREQ: f32 = 1200.0;

/// Space tone frequency (Hz) — binary 0.
pub(crate) const SPACE_FREQ: f32 = 2200.0;

/// Baud rate (symbols per second).
pub(crate) const BAUD_RATE: f32 = 1200.0;

/// Default sample rate (Hz).
pub const DEFAULT_SAMPLE_RATE: f32 = 48000.0;

/// Default DPLL phase correction factor.
const DEFAULT_PHASE_CORRECTION: f32 = 0.07;

/// Default Q factor for bandpass filters in envelope mode.
const DEFAULT_Q: f32 = 6.0;

/// Discriminator implementation choice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DiscriminatorType {
    /// Correlation-based (matched filter). Best for most signals.
    Correlator,
    /// Bandpass + envelope detection. Different error characteristics;
    /// useful as a diversity demod alongside Correlator.
    Envelope,
    /// Correlator for frequency discrimination with Mueller & Müller
    /// timing recovery instead of the DPLL.
    CorrelatorMM,
}

/// Internal discriminator that dispatches to the selected implementation.
enum DiscriminatorImpl {
    Correlator(Correlator),
    Envelope {
        mark_filter: BiquadBandpass,
        space_filter: BiquadBandpass,
        disc: Discriminator,
    },
    /// Correlator + Mueller & Müller: the correlator provides the
    /// soft signal and M&M handles timing recovery internally.
    CorrelatorMM {
        correlator: Correlator,
        mm: AfskMuellerMuller,
    },
}

impl DiscriminatorImpl {
    /// Feed one sample through the discriminator. Returns the soft
    /// discriminator output (positive = mark, negative = space).
    ///
    /// For `CorrelatorMM` this returns the raw correlator output on
    /// every sample; timing recovery is handled separately.
    fn process(&mut self, sample: f32) -> f32 {
        match self {
            Self::Correlator(c) => c.process(sample),
            Self::Envelope {
                mark_filter,
                space_filter,
                disc,
            } => {
                let mark = mark_filter.process(sample);
                let space = space_filter.process(sample);
                disc.decide(mark, space)
            }
            Self::CorrelatorMM { correlator, .. } => correlator.process(sample),
        }
    }
}

/// Builder for configuring an AFSK 1200 demodulator.
///
/// # Example
/// ```
/// use twmodem::afsk::Afsk1200DemodBuilder;
///
/// let demod = Afsk1200DemodBuilder::new(48000.0)
///     .pre_emphasis(true)
///     .phase_correction(0.07)
///     .build();
/// ```
pub struct Afsk1200DemodBuilder {
    sample_rate: f32,
    pre_emphasis: bool,
    phase_correction: f32,
    window_len: Option<usize>,
    discriminator_type: DiscriminatorType,
    q_factor: f32,
    dc_block: bool,
    agc: bool,
}

impl Afsk1200DemodBuilder {
    /// Start building a demodulator for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            pre_emphasis: false,
            phase_correction: DEFAULT_PHASE_CORRECTION,
            window_len: None,
            discriminator_type: DiscriminatorType::Correlator,
            q_factor: DEFAULT_Q,
            dc_block: false,
            agc: false,
        }
    }

    /// Enable or disable 6 dB/octave pre-emphasis filter.
    ///
    /// Use this when the input audio has been de-emphasized (e.g., from
    /// a receiver with hardware de-emphasis applied).
    pub fn pre_emphasis(mut self, enable: bool) -> Self {
        self.pre_emphasis = enable;
        self
    }

    /// Set the DPLL phase correction factor.
    ///
    /// Higher values (0.5–1.0) track frequency/phase changes faster
    /// but may be noisier. Lower values (0.01–0.1) are smoother but
    /// slower to lock.
    pub fn phase_correction(mut self, factor: f32) -> Self {
        self.phase_correction = factor;
        self
    }

    /// Set the correlator window length in samples.
    ///
    /// By default this is one symbol period (sample_rate / baud_rate).
    /// Shorter windows respond faster to transitions at the cost of
    /// reduced noise rejection. Only applies to Correlator discriminator.
    pub fn window_len(mut self, len: usize) -> Self {
        self.window_len = Some(len);
        self
    }

    /// Set the discriminator type.
    pub fn discriminator(mut self, disc_type: DiscriminatorType) -> Self {
        self.discriminator_type = disc_type;
        self
    }

    /// Set the Q factor for bandpass filters (Envelope discriminator only).
    pub fn q_factor(mut self, q: f32) -> Self {
        self.q_factor = q;
        self
    }

    /// Enable DC-blocking highpass filter on input audio.
    pub fn dc_block(mut self, enable: bool) -> Self {
        self.dc_block = enable;
        self
    }

    /// Enable AGC (automatic gain control) on input audio.
    pub fn agc(mut self, enable: bool) -> Self {
        self.agc = enable;
        self
    }

    /// Build the configured demodulator.
    pub fn build(self) -> Afsk1200Demod {
        let uses_mm = self.discriminator_type == DiscriminatorType::CorrelatorMM;

        let disc = match self.discriminator_type {
            DiscriminatorType::Correlator => {
                let corr = match self.window_len {
                    Some(len) => Correlator::with_window(self.sample_rate, len),
                    None => Correlator::new(self.sample_rate),
                };
                DiscriminatorImpl::Correlator(corr)
            }
            DiscriminatorType::Envelope => DiscriminatorImpl::Envelope {
                mark_filter: BiquadBandpass::new(MARK_FREQ, self.q_factor, self.sample_rate),
                space_filter: BiquadBandpass::new(SPACE_FREQ, self.q_factor, self.sample_rate),
                disc: Discriminator::new(self.sample_rate),
            },
            DiscriminatorType::CorrelatorMM => {
                let correlator = match self.window_len {
                    Some(len) => Correlator::with_window(self.sample_rate, len),
                    None => Correlator::new(self.sample_rate),
                };
                let mm = AfskMuellerMuller::new(self.sample_rate, BAUD_RATE);
                DiscriminatorImpl::CorrelatorMM { correlator, mm }
            }
        };

        // DPLL clock is only used by Correlator and Envelope modes.
        // For CorrelatorMM the M&M handles timing recovery internally.
        let clock = if uses_mm {
            None
        } else {
            Some(ClockRecovery::with_correction(
                self.sample_rate,
                BAUD_RATE,
                self.phase_correction,
            ))
        };

        let pre_emphasis = if self.pre_emphasis {
            Some(PreEmphasis::new(self.sample_rate))
        } else {
            None
        };

        let dc_blocker = if self.dc_block {
            Some(DcBlocker::new(0.998))
        } else {
            None
        };
        let agc = if self.agc {
            // Attack=100 samples (~2ms), release=2000 samples (~42ms) at 48kHz.
            Some(Agc::new(0.5, 100.0, 2000.0))
        } else {
            None
        };

        Afsk1200Demod {
            dc_blocker,
            agc,
            pre_emphasis,
            disc,
            clock,
        }
    }
}

/// AFSK 1200 demodulator.
///
/// Outputs raw mark/space symbols.  The caller applies NRZI decoding
/// (or not) depending on the L2 protocol in use.
pub struct Afsk1200Demod {
    dc_blocker: Option<DcBlocker>,
    agc: Option<Agc>,
    pre_emphasis: Option<PreEmphasis>,
    disc: DiscriminatorImpl,
    clock: Option<ClockRecovery>,
}

impl Afsk1200Demod {
    /// Create a new AFSK 1200 demodulator with default settings.
    pub fn new(sample_rate: f32) -> Self {
        Afsk1200DemodBuilder::new(sample_rate).build()
    }

    /// Process a buffer of audio samples and return raw symbols.
    ///
    /// Samples should be normalized to the range -1.0 to 1.0.
    /// Returns raw mark/space symbols (`true` = mark, `false` = space).
    /// The caller is responsible for NRZI decoding if needed.
    pub fn process(&mut self, samples: &[f32]) -> Vec<bool> {
        self.process_soft(samples)
            .into_iter()
            .map(|(sym, _)| sym)
            .collect()
    }

    /// Process samples and return soft-decision symbols.
    ///
    /// Each element is `(symbol, confidence)` where confidence is the
    /// absolute value of the correlator output at the decision point. Higher
    /// values indicate greater certainty in the symbol decision.
    /// `true` = mark, `false` = space.
    pub fn process_soft(&mut self, samples: &[f32]) -> Vec<(bool, f32)> {
        let mut symbols = Vec::new();

        for &raw in samples {
            // Optional input conditioning.
            let dc_out = match &mut self.dc_blocker {
                Some(dc) => dc.process(raw),
                None => raw,
            };
            let agc_out = match &mut self.agc {
                Some(agc) => agc.process(dc_out),
                None => dc_out,
            };
            let filtered = match &mut self.pre_emphasis {
                Some(filter) => filter.process(agc_out),
                None => agc_out,
            };

            let disc_out = self.disc.process(filtered);

            // Recover symbol timing — either via M&M (embedded in the
            // CorrelatorMM discriminator) or via the external DPLL.
            let symbol = if let DiscriminatorImpl::CorrelatorMM { mm, .. } = &mut self.disc {
                mm.push_sample(disc_out)
            } else if let Some(clock) = &mut self.clock {
                clock.push_sample(disc_out)
            } else {
                unreachable!()
            };

            if let Some(sym) = symbol {
                symbols.push((sym, disc_out.abs()));
            }
        }

        symbols
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nrzi::NrziDecoder;
    use tx::Afsk1200Tx;

    const SAMPLE_RATE: f32 = 48000.0;

    /// NRZI-decode raw symbols from the demod to recover data bits.
    fn nrzi_decode(symbols: &[bool]) -> Vec<bool> {
        let mut nrzi = NrziDecoder::new();
        symbols.iter().map(|&s| nrzi.decode(s)).collect()
    }

    #[test]
    fn demod_all_marks() {
        let mut tx = Afsk1200Tx::new(SAMPLE_RATE);
        let mut demod = Afsk1200Demod::new(SAMPLE_RATE);

        // Preamble to let the demod lock.
        let preamble: Vec<bool> = (0..60).map(|i| i % 2 == 0).collect();
        // All marks (1s).
        let payload = vec![true; 30];
        // Postamble.
        let postamble: Vec<bool> = (0..30).map(|i| i % 2 == 0).collect();

        let mut all_bits = preamble;
        all_bits.extend_from_slice(&payload);
        all_bits.extend_from_slice(&postamble);

        let samples = tx.encode_bits(&all_bits);
        let recovered = nrzi_decode(&demod.process(&samples));

        // The payload (30 consecutive 1s) should appear in the recovered stream.
        let target = vec![true; 20]; // Look for at least 20 consecutive 1s.
        let found = recovered
            .windows(target.len())
            .any(|w| w == target.as_slice());

        assert!(
            found,
            "Expected a run of at least 20 consecutive marks in recovered bits.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn demod_alternating_bits() {
        let mut tx = Afsk1200Tx::new(SAMPLE_RATE);
        let mut demod = Afsk1200Demod::new(SAMPLE_RATE);

        // Alternating pattern: easy for clock recovery.
        let bits: Vec<bool> = (0..200).map(|i| i % 2 == 0).collect();

        let samples = tx.encode_bits(&bits);
        let recovered = nrzi_decode(&demod.process(&samples));

        // After lock-in, should see alternating pattern.
        assert!(
            recovered.len() >= 100,
            "Expected at least 100 recovered bits, got {}",
            recovered.len()
        );

        // Count alternating transitions in the stable region.
        let stable = &recovered[20..];
        let transitions: usize = stable.windows(2).filter(|w| w[0] != w[1]).count();
        let ratio = transitions as f32 / (stable.len() - 1) as f32;

        assert!(
            ratio > 0.85,
            "Expected mostly alternating pattern, got transition ratio {ratio}"
        );
    }

    #[test]
    fn round_trip_at_44100() {
        let sample_rate = 44100.0;
        let mut tx = Afsk1200Tx::new(sample_rate);
        let mut demod = Afsk1200Demod::new(sample_rate);

        let mut bits = Vec::new();
        // Preamble.
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }
        // Payload pattern.
        let payload = [true, true, false, true, false, false, true, true];
        bits.extend_from_slice(&payload);
        // Postamble.
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = nrzi_decode(&demod.process(&samples));

        assert!(
            recovered.len() >= payload.len(),
            "Recovered too few bits at 44100 Hz: {}",
            recovered.len()
        );

        let found = recovered.windows(payload.len()).any(|w| w == payload);

        assert!(
            found,
            "Payload not found in recovered bits at 44100 Hz.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn builder_with_pre_emphasis() {
        let mut tx = Afsk1200Tx::new(SAMPLE_RATE);
        let mut demod = Afsk1200DemodBuilder::new(SAMPLE_RATE)
            .pre_emphasis(true)
            .build();

        // Pre-emphasis on clean synthetic signal should still decode.
        let mut bits = Vec::new();
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }
        let payload = [true, true, false, true, false, false, true, true];
        bits.extend_from_slice(&payload);
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = nrzi_decode(&demod.process(&samples));

        let found = recovered.windows(payload.len()).any(|w| w == payload);
        assert!(
            found,
            "Payload not found with pre-emphasis enabled.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn builder_custom_correction() {
        let mut tx = Afsk1200Tx::new(SAMPLE_RATE);
        let mut demod = Afsk1200DemodBuilder::new(SAMPLE_RATE)
            .phase_correction(0.5)
            .build();

        let mut bits = Vec::new();
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }
        let payload = [true, true, false, true, false, false, true, true];
        bits.extend_from_slice(&payload);
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = nrzi_decode(&demod.process(&samples));

        let found = recovered.windows(payload.len()).any(|w| w == payload);
        assert!(
            found,
            "Payload not found with custom correction.\nRecovered: {recovered:?}"
        );
    }
}
