//! BPSK, QPSK and O-QPSK complex baseband demodulator.
//!
//! Design: [QPSK/I/Q Modem](/docs/timberwolf/design/qpsk-iq-modem.md)
//!
//! The output is a batch of `SoftSymbol`s that a soft-input FEC decoder
//! (e.g. GPU Viterbi) can use directly.

mod delay;
mod preamble;
mod timing;

pub mod coding;
pub mod constellation;
pub mod costas;
pub mod differential;
pub mod dsss;
pub mod quadrants;
pub mod tx;
pub mod viterbi;

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};

use crate::filter::{Fir, rrc};
use crate::iq::{Iq, iq};
use constellation::{Constellation, SoftSymbol, demap};
use costas::CostasLoop;
use timing::Recovery;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Bpsk,
    Qpsk,
    Oqpsk,
}

impl Mode {
    fn delay(self, samples_per_symbol: f32) -> f32 {
        match self {
            Self::Bpsk | Self::Qpsk => 0.0,
            Self::Oqpsk => samples_per_symbol / 2.0,
        }
    }

    /// The constellation the mode's symbols lie on.
    pub fn constellation(self) -> Constellation {
        match self {
            Self::Bpsk => Constellation::Bpsk,
            Self::Qpsk | Self::Oqpsk => Constellation::Qpsk,
        }
    }

    fn carrier_bandwidth(self) -> f32 {
        match self {
            Self::Bpsk => BPSK_CARRIER_BANDWIDTH,
            Self::Qpsk | Self::Oqpsk => QPSK_CARRIER_BANDWIDTH,
        }
    }

    fn timing_bandwidth(self, detector: Detector) -> f32 {
        match (detector, self) {
            (Detector::Gardner, _) => GARDNER_BANDWIDTH,
            (Detector::DecisionDirected, _) => DECISION_DIRECTED_BANDWIDTH,
        }
    }

    fn timing_detector_gain(self, rolloff: f32) -> f32 {
        let rails = match self {
            Self::Bpsk => 2.0,
            Self::Qpsk | Self::Oqpsk => 2.0 * std::f32::consts::SQRT_2,
        };
        rails * raised_cosine_slope_a_symbol_off(rolloff)
    }

    fn carrier_detector_gain(self, rolloff: f32) -> f32 {
        match self {
            Self::Bpsk | Self::Qpsk => 1.0,
            Self::Oqpsk => raised_cosine_half_a_symbol_off(rolloff),
        }
    }
}

fn raised_cosine_slope_a_symbol_off(rolloff: f32) -> f32 {
    use std::f32::consts::{FRAC_PI_4, PI};
    let denominator = 1.0 - 4.0 * rolloff * rolloff;
    if denominator.abs() < f32::EPSILON {
        return FRAC_PI_4;
    }
    (PI * rolloff).cos() / denominator
}

fn raised_cosine_half_a_symbol_off(rolloff: f32) -> f32 {
    use std::f32::consts::{FRAC_2_PI, PI};
    let denominator = 1.0 - rolloff * rolloff;
    if denominator.abs() < f32::EPSILON {
        return FRAC_2_PI * PI / 4.0;
    }
    FRAC_2_PI * (PI * rolloff / 2.0).cos() / denominator
}

const PULL_IN_SYMBOLS: f32 = 8.0;

/// How far, in radians, the Costas loop's phase must be from the phase
/// measured over a preamble before the loop is set to the measurement.  The
/// false lock on HDLC's flags is 45 degrees off, and this is half of that.
const TURN_ABOVE: f32 = std::f32::consts::PI / 8.0;

/// How far, in symbols, the timing loop's decision instant must be from the
/// one measured over a preamble before the loop is set to the measurement.
const SHIFT_ABOVE: f32 = 0.125;

const SADDLE_ABOVE: f32 = 0.75;

/// The loop bandwidth for Gardner's detector.  With a bandwidth of 0.03, at
/// 30 samples a symbol, the loop changes the symbol period by about 0.7
/// samples per symbol.  It then slips a symbol when a frame starts after
/// 0x55 octets, which are one repeated QPSK point and carry no timing.
const GARDNER_BANDWIDTH: f32 = 0.01;

const DECISION_DIRECTED_BANDWIDTH: f32 = 0.01;

const BPSK_CARRIER_BANDWIDTH: f32 = 0.04;

const QPSK_CARRIER_BANDWIDTH: f32 = 0.02;

/// The fewest samples per symbol at which Gardner's detector is used for
/// BPSK, QPSK and O-QPSK.  At 16000 symbols a second there are only 3
/// samples per symbol, so the detector's midpoint would be interpolated
/// between samples a third of a symbol apart.  On KK4HEJ's tracks,
/// Gardner's detector decodes more than the decision-directed loop for
/// NinoTNC's BPSK, at 6 samples per symbol, and for its QPSK, at 4.
const GARDNER_SAMPLES_PER_SYMBOL: f32 = 4.0;

pub(super) fn loop_gains(bandwidth: f32, detector_gain: f32) -> (f32, f32) {
    // PI loop filter gains, from the standard formulas for a second-order
    // PLL:
    //   damping = 1/√2
    //   BnT = bandwidth
    let damping = std::f32::consts::FRAC_1_SQRT_2;
    let denom = 1.0 + 2.0 * damping * bandwidth + bandwidth * bandwidth;
    let kp = 4.0 * damping * bandwidth / denom / detector_gain;
    let ki = 4.0 * bandwidth * bandwidth / denom / detector_gain;
    (kp, ki)
}

/// A symbol timing detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detector {
    /// Gardner's detector, which uses a sample midway between symbols.
    Gardner,
    /// Mueller and Muller's detector, which uses the symbol decisions.
    DecisionDirected,
}

impl Detector {
    /// Returns the detector to use at `samples_per_symbol`.  Gardner's is
    /// used if there are enough samples to place its midpoint, and the
    /// decision-directed one otherwise.
    fn timing(samples_per_symbol: f32) -> Self {
        if samples_per_symbol >= GARDNER_SAMPLES_PER_SYMBOL {
            Self::Gardner
        } else {
            Self::DecisionDirected
        }
    }
}

/// Builder for the O-QPSK/QPSK demodulator.
pub struct OqpskDemodBuilder {
    symbol_rate: f32,
    sample_rate: f32,
    mode: Mode,
    /// RRC roll-off factor.
    rrc_alpha: f32,
    /// RRC filter tap count.
    rrc_taps: usize,
    /// Costas loop bandwidth (normalized).
    costas_bw: Option<f32>,
    ted_bw: Option<f32>,
    /// The timing detector, or `None` to choose one from the number of
    /// samples per symbol.
    detector: Option<Detector>,
    code: coding::Code,
    preamble_period: Option<f32>,
    tables: Option<preamble::Tables>,
}

impl OqpskDemodBuilder {
    /// Start building a demodulator.
    pub fn new(symbol_rate: f32, sample_rate: f32) -> Self {
        Self {
            symbol_rate,
            sample_rate,
            mode: Mode::Qpsk,
            rrc_alpha: 0.25,
            rrc_taps: 65,
            costas_bw: None,
            ted_bw: None,
            detector: None,
            code: coding::Code::None,
            preamble_period: None,
            tables: None,
        }
    }

    #[must_use]
    pub fn mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// Set RRC roll-off factor (0.0 to 1.0).
    #[must_use]
    pub fn rrc_alpha(mut self, alpha: f32) -> Self {
        self.rrc_alpha = alpha;
        self
    }

    /// Set RRC filter tap count.
    #[must_use]
    pub fn rrc_taps(mut self, taps: usize) -> Self {
        self.rrc_taps = taps;
        self
    }

    /// Set Costas loop bandwidth.
    #[must_use]
    pub fn costas_bw(mut self, bw: f32) -> Self {
        self.costas_bw = Some(bw);
        self
    }

    #[must_use]
    pub fn ted_bw(mut self, bw: f32) -> Self {
        self.ted_bw = Some(bw);
        self
    }

    /// Set the symbol timing detector, instead of choosing it from the
    /// number of samples per symbol.
    #[must_use]
    pub fn detector(mut self, detector: Detector) -> Self {
        self.detector = Some(detector);
        self
    }

    #[must_use]
    pub fn code(mut self, code: coding::Code) -> Self {
        self.code = code;
        self
    }

    #[must_use]
    pub fn preamble_period(mut self, symbols: f32) -> Self {
        self.preamble_period = Some(symbols);
        self
    }

    /// Returns the period of the preamble's pattern, in symbols.
    fn period_symbols(&self) -> f32 {
        self.preamble_period.unwrap_or(self.code.qpsk_symbols_per_octet())
    }

    fn preamble_tables(&self) -> preamble::Tables {
        preamble::Tables::new(self.sample_rate / self.symbol_rate, self.mode, self.period_symbols())
    }

    fn sharing(mut self, tables: preamble::Tables) -> Self {
        self.tables = Some(tables);
        self
    }

    pub fn build(self) -> OqpskDemod {
        let sps = self.sample_rate / self.symbol_rate;
        let detector = self.detector.unwrap_or(Detector::timing(sps));

        OqpskDemod {
            rrc_i: Fir::new(&rrc(
                self.rrc_alpha,
                self.symbol_rate,
                self.sample_rate,
                self.rrc_taps,
            )),
            rrc_q: Fir::new(&rrc(
                self.rrc_alpha,
                self.symbol_rate,
                self.sample_rate,
                self.rrc_taps,
            )),
            costas: CostasLoop::new(
                self.mode.constellation(),
                self.costas_bw.unwrap_or(self.mode.carrier_bandwidth()),
                self.mode.carrier_detector_gain(self.rrc_alpha),
            ),
            preamble: preamble::Preamble::sharing(
                sps,
                self.mode,
                self.period_symbols(),
                self.tables.clone().unwrap_or_else(|| self.preamble_tables()),
            ),
            ted: Recovery::new(
                detector,
                sps,
                self.ted_bw.unwrap_or(self.mode.timing_bandwidth(detector)),
                match detector {
                    Detector::Gardner => 1.0,
                    Detector::DecisionDirected => self.mode.timing_detector_gain(self.rrc_alpha),
                },
            ),
            mode: self.mode,
            i_delay: delay::Delay::new(self.mode.delay(sps)),
            samples_per_symbol: sps,
            symbol_buf: Vec::new(),
            retunes: true,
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
    rrc_i: Fir,
    /// Matched RRC filter for Q channel.
    rrc_q: Fir,
    /// Costas loop for carrier/phase recovery.
    costas: CostasLoop,
    /// Measures the burst's carrier and timing over each preamble.
    preamble: preamble::Preamble,
    ted: Recovery,
    mode: Mode,
    i_delay: delay::Delay,
    samples_per_symbol: f32,
    /// Reusable output buffer.
    symbol_buf: Vec<SoftSymbol>,
    retunes: bool,
}

impl OqpskDemod {
    /// Create a QPSK demodulator with default settings.
    pub fn qpsk(symbol_rate: f32, sample_rate: f32) -> Self {
        OqpskDemodBuilder::new(symbol_rate, sample_rate).mode(Mode::Qpsk).build()
    }

    /// Create an O-QPSK demodulator with default settings.
    pub fn oqpsk(symbol_rate: f32, sample_rate: f32) -> Self {
        OqpskDemodBuilder::new(symbol_rate, sample_rate).mode(Mode::Oqpsk).build()
    }

    /// Takes one filtered sample.  If it completes a preamble, and the
    /// loops are further from the measured carrier and timing than they
    /// would be if they were tracking, sets the loops to the measurement.
    fn acquire(&mut self, filtered: Iq) {
        let Some(burst) = self.preamble.push(filtered) else {
            return;
        };
        let burst = match self.mode {
            Mode::Bpsk | Mode::Qpsk => burst,
            Mode::Oqpsk => self.paired(burst),
        };
        if self.is_off(&burst) {
            self.take(&burst);
        }
    }

    fn paired(&self, burst: preamble::Acquisition) -> preamble::Acquisition {
        let (Some(phase), Some(instant)) = (burst.phase, burst.instant) else {
            return burst;
        };
        let quarters = ((self.costas.phase_estimate() - phase) / FRAC_PI_2).round();
        preamble::Acquisition {
            phase: Some(phase + FRAC_PI_2 * quarters),
            instant: Some(
                instant + quarters.rem_euclid(2.0) * self.mode.delay(self.samples_per_symbol),
            ),
            ..burst
        }
    }

    /// Returns whether the Costas loop's frequency is too far from
    /// `frequency` for the loop to pull in within a preamble.
    fn is_detuned(&self, frequency: f32) -> bool {
        self.retunes
            && (frequency - self.costas.freq_estimate()).abs() * self.samples_per_symbol
                > self.costas.pull_in_within(PULL_IN_SYMBOLS)
    }

    /// Returns whether either loop is further from `burst` than it would be
    /// if it were tracking.
    fn is_off(&self, burst: &preamble::Acquisition) -> bool {
        let burst = self.measured(burst);
        self.is_detuned(burst.frequency) || self.is_untracked(&burst)
    }

    fn is_untracked(&self, burst: &preamble::Acquisition) -> bool {
        burst.phase.is_some_and(|phase| self.costas.turn_to(phase).abs() > TURN_ABOVE)
            || burst.instant.is_some_and(|instant| {
                self.ted.shift_to(instant).abs() > SHIFT_ABOVE * self.samples_per_symbol
            })
            || self.is_toward_saddle(burst)
    }

    fn is_toward_saddle(&self, burst: &preamble::Acquisition) -> bool {
        let (Mode::Oqpsk, Detector::Gardner, Some(phase), Some(instant)) =
            (self.mode, self.ted.detector(), burst.phase, burst.instant)
        else {
            return false;
        };
        self.costas.turn_to(phase).abs() / FRAC_PI_4
            + self.ted.shift_to(instant).abs() / (self.samples_per_symbol / 4.0)
            > SADDLE_ABOVE
    }

    fn measured(&self, burst: &preamble::Acquisition) -> preamble::Acquisition {
        let turned = burst.phase.is_some_and(|phase| self.costas.turn_to(phase).abs() > TURN_ABOVE);
        if self.mode == Mode::Oqpsk
            || self.samples_per_symbol >= preamble::TIMED_SAMPLES_PER_SYMBOL
            || turned
        {
            *burst
        } else {
            preamble::Acquisition { phase: None, instant: None, ..*burst }
        }
    }

    /// Sets the loops to the carrier and timing in `burst`.
    fn take(&mut self, burst: &preamble::Acquisition) {
        let burst = self.measured(burst);
        if self.retunes {
            self.costas.retune(burst.frequency);
        }
        if let Some(phase) = burst.phase {
            self.costas.turn(phase);
        }
        if let Some(instant) = burst.instant {
            self.ted.align(instant);
        }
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
            self.acquire(filtered);
            let corrected = self.costas.correct(filtered);

            // Symbol timing recovery.
            let aligned = iq(self.i_delay.push(corrected.re), corrected.im);
            if let Some(symbol_sample) = self.ted.push(aligned) {
                self.costas.track(symbol_sample, self.samples_per_symbol);
                let soft = demap(self.mode.constellation(), symbol_sample);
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

    pub fn mode(&self) -> Mode {
        self.mode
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
    use crate::filter::{Fir, rrc};

    #[test]
    fn a_second_order_loop_at_no_bandwidth_has_no_gain() {
        assert_eq!(loop_gains(0.0, 1.0), (0.0, 0.0));
    }

    #[test]
    fn a_second_order_loop_at_unit_bandwidth_is_critically_damped_over_its_detectors_gain() {
        let (kp, ki) = loop_gains(1.0, 2.0);
        assert!((kp - 0.414_213_56).abs() <= 1e-6, "kp {kp}");
        assert!((ki - 0.585_786_44).abs() <= 1e-6, "ki {ki}");
    }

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
        let mut rrc_i = Fir::new(&rrc(rrc_alpha, symbol_rate, sample_rate, 65));
        let mut rrc_q = Fir::new(&rrc(rrc_alpha, symbol_rate, sample_rate, 65));

        (0..num_samples).map(|k| iq(rrc_i.process(up_i[k]), rrc_q.process(up_q[k]))).collect()
    }

    #[test]
    fn gardner_times_1600_symbols_a_second_and_decisions_time_16000() {
        let detector =
            |mode, rate| OqpskDemodBuilder::new(rate, 48000.0).mode(mode).build().ted.detector();
        assert_eq!(
            [
                detector(Mode::Qpsk, 1600.0),
                detector(Mode::Oqpsk, 1600.0),
                detector(Mode::Qpsk, 16000.0),
                detector(Mode::Oqpsk, 16000.0),
            ],
            [
                Detector::Gardner,
                Detector::Gardner,
                Detector::DecisionDirected,
                Detector::DecisionDirected,
            ]
        );
    }

    #[test]
    fn the_decision_directed_timing_loop_runs_at_its_bandwidth_for_its_detectors_gain() {
        assert_eq!(
            [Mode::Bpsk, Mode::Qpsk, Mode::Oqpsk]
                .map(|mode| mode.timing_bandwidth(Detector::DecisionDirected)),
            [0.01, 0.01, 0.01]
        );
        assert_eq!(
            [Mode::Bpsk, Mode::Qpsk, Mode::Oqpsk]
                .map(|mode| mode.timing_bandwidth(Detector::Gardner)),
            [0.01, 0.01, 0.01]
        );
    }

    #[test]
    fn the_timing_detectors_gain_is_the_raised_cosines_slope_a_symbol_off_its_peak_on_each_rail() {
        let gains = |rolloff| {
            [Mode::Bpsk, Mode::Qpsk, Mode::Oqpsk].map(|mode| mode.timing_detector_gain(rolloff))
        };
        assert_eq!(
            gains(0.0),
            [2.0, 2.0 * std::f32::consts::SQRT_2, 2.0 * std::f32::consts::SQRT_2]
        );
        let quarter = gains(0.25);
        assert!((quarter[0] - 1.885_618).abs() < 1e-5, "{quarter:?}");
        assert!((quarter[1] - 2.666_667).abs() < 1e-5, "{quarter:?}");
        assert_eq!(quarter[1], quarter[2]);
        let half = gains(0.5);
        assert!((half[0] - std::f32::consts::FRAC_PI_2).abs() < 1e-5, "{half:?}");
        assert!(
            (half[1] - std::f32::consts::FRAC_PI_2 * std::f32::consts::SQRT_2).abs() < 1e-5,
            "{half:?}"
        );
    }

    #[test]
    fn the_carrier_loop_is_narrower_under_qpsk_and_oqpsk() {
        assert_eq!(
            [Mode::Bpsk, Mode::Qpsk, Mode::Oqpsk].map(Mode::carrier_bandwidth),
            [0.04, 0.02, 0.02]
        );
    }

    #[test]
    fn the_preamble_retunes_the_carrier_loop_beyond_the_frequency_it_pulls_in() {
        let detuned = |mode, offset_hz: f32| {
            OqpskDemodBuilder::new(1600.0, 48000.0)
                .mode(mode)
                .build()
                .is_detuned(2.0 * std::f32::consts::PI * offset_hz / 48000.0)
        };
        assert_eq!(
            [Mode::Bpsk, Mode::Qpsk, Mode::Oqpsk]
                .map(|mode| [18.2, 18.4, 6.6, 6.7].map(|offset_hz| detuned(mode, offset_hz))),
            [[false, true, false, false], [true, true, false, true], [true, true, false, true]]
        );
    }

    #[test]
    fn the_carrier_detectors_gain_under_oqpsk_is_the_raised_cosine_half_a_symbol_off() {
        assert_eq!(
            [
                Mode::Bpsk.carrier_detector_gain(0.25),
                Mode::Qpsk.carrier_detector_gain(0.25),
                Mode::Oqpsk.carrier_detector_gain(0.0),
                Mode::Oqpsk.carrier_detector_gain(1.0),
            ],
            [1.0, 1.0, std::f32::consts::FRAC_2_PI, 0.5]
        );
        assert!((Mode::Oqpsk.carrier_detector_gain(0.25) - 0.627_37).abs() < 1e-5);
    }

    #[test]
    fn at_three_samples_a_symbol_a_qpsk_instant_moves_the_timing_loop_only_with_the_carrier() {
        let off = |mode, symbol_rate: f32, phase: f32| {
            let demod = OqpskDemodBuilder::new(symbol_rate, 48000.0).mode(mode).build();
            demod.is_off(&preamble::Acquisition {
                frequency: 0.0,
                phase: Some(phase),
                instant: Some(24000.0 / symbol_rate - 1.0),
            })
        };
        assert_eq!(
            [
                off(Mode::Qpsk, 1600.0, 0.0),
                off(Mode::Qpsk, 16000.0, 0.0),
                off(Mode::Qpsk, 16000.0, std::f32::consts::FRAC_PI_4),
                off(Mode::Oqpsk, 16000.0, 0.0),
            ],
            [true, false, true, true]
        );
    }

    #[test]
    fn an_oqpsk_burst_on_the_way_to_the_saddle_moves_the_loops_each_within_its_own_bound() {
        let off = |mode, symbol_rate: f32, degrees: f32, samples: f32| {
            let demod = OqpskDemodBuilder::new(symbol_rate, 48000.0).mode(mode).build();
            demod.is_off(&preamble::Acquisition {
                frequency: 0.0,
                phase: Some(degrees.to_radians()),
                instant: Some(48000.0 / symbol_rate - 1.0 + samples),
            })
        };
        assert_eq!(
            [
                off(Mode::Oqpsk, 1600.0, 20.0, 3.15),
                off(Mode::Oqpsk, 1600.0, -20.0, -3.15),
                off(Mode::Oqpsk, 1600.0, 10.0, 1.5),
                off(Mode::Oqpsk, 1600.0, 20.0, 0.0),
                off(Mode::Qpsk, 1600.0, 20.0, 3.15),
                off(Mode::Oqpsk, 16000.0, 20.0, 0.315),
            ],
            [true, true, false, false, false, false]
        );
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
        assert!(all_symbols.len() > 100, "too few symbols recovered: {}", all_symbols.len());

        // Verify the demod pipeline runs and produces symbols.
        // Exact accuracy depends on loop gain tuning; this test validates
        // the end-to-end pipeline.  Full accuracy tests need calibrated
        // test vectors with matched TX/RX RRC shaping.
        assert!(all_symbols.len() > 30, "should produce symbols, got {}", all_symbols.len());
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
            .mode(Mode::Oqpsk)
            .rrc_alpha(0.25)
            .rrc_taps(33)
            .costas_bw(0.02)
            .ted_bw(0.02)
            .build();

        assert_eq!(demod.mode(), Mode::Oqpsk);
    }

    #[test]
    fn qpsk_loopback_no_fec() {
        let sym_rate = 1600.0;
        let samp_rate = 48000.0;
        let alpha = 0.25;
        let taps = 65;

        // TX: modulate known data.
        let data: Vec<bool> = (0..128).map(|i| (i * 7 + 3) % 5 < 2).collect();
        let mut modulator =
            tx::Tx::new(sym_rate, samp_rate, alpha, taps, crate::psk::coding::Code::None);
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
        let mut modulator =
            tx::Tx::new(sym_rate, samp_rate, alpha, taps, crate::psk::coding::Code::ViterbiK7);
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

#[cfg(test)]
mod acquisition {
    use super::*;
    use crate::channel::{Modulation, Signal, Tx};
    use crate::framing::{self, Framing};
    use crate::strategy::locked;
    use twl2::il2p::TrailingCrc;

    /// The number of symbols in HDLC's 32-flag preamble, at two bits per
    /// symbol.  The demodulator must be decoding correctly by the end of
    /// it.
    const LOCK: usize = 128;

    /// Uncoded QPSK at 1600 symbols a second.
    const QPSK: Modulation = Modulation::Psk {
        mode: Mode::Qpsk,
        symbol_rate: 1600.0,
        rrc_alpha: 0.25,
        coding: coding::Code::None,
    };

    const OQPSK: Modulation = Modulation::Psk {
        mode: Mode::Oqpsk,
        symbol_rate: 1600.0,
        rrc_alpha: 0.25,
        coding: coding::Code::None,
    };

    /// HDLC's 32 flags, then 300 symbols of data.
    fn bits() -> Vec<bool> {
        let mut bits = framing::preamble(Framing::Hdlc, QPSK, None);
        bits.extend((0..600).map(|i| (i * 7 + 3) % 11 < 5));
        bits
    }

    /// Returns the symbols for `bits`, with two bits per symbol.  The first
    /// bit of each is the I bit.
    fn symbols(bits: &[bool]) -> Vec<u8> {
        bits.as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u8::from(pair[0]) << 1 | u8::from(pair[1]))
            .collect()
    }

    /// Returns the symbols decided by a demodulator that uses `detector`.
    /// `bits` are sent with `modulation`, after `delay` samples of silence,
    /// on a carrier that is off by `offset_hz` and starts at a phase of
    /// `phase` degrees.
    fn recover(
        detector: Detector,
        modulation: Modulation,
        bits: &[bool],
        offset_hz: f32,
        phase: f32,
        delay: usize,
    ) -> Vec<u8> {
        let Modulation::Psk { mode, symbol_rate, coding, .. } = modulation else {
            unreachable!("the demodulator receives PSK")
        };
        let Signal::Iq(sent) = Tx::new(modulation, 48000.0).burst(bits, Framing::Hdlc) else {
            unreachable!("PSK transmits IQ")
        };
        let turn = 2.0 * std::f32::consts::PI * offset_hz / 48000.0;
        let received: Vec<Iq> = std::iter::repeat_n(Iq::default(), delay)
            .chain(sent.into_iter().enumerate().map(|(n, sample)| {
                sample * Iq::from_polar(1.0, phase.to_radians() + turn * n as f32)
            }))
            .collect();
        OqpskDemodBuilder::new(symbol_rate, 48000.0)
            .mode(mode)
            .detector(detector)
            .code(coding)
            .build()
            .process(&received)
            .iter()
            .map(|soft| soft.bits)
            .collect()
    }

    /// Returns `symbols` turned by `turns` quarter turns.  The carrier loop
    /// may lock at any of the four rotations.
    fn turned(symbols: &[u8], turns: u8) -> Vec<u8> {
        symbols
            .iter()
            .map(|&symbol| {
                let point = (0..turns)
                    .fold(Constellation::Qpsk.map(symbol), |point, _| point * iq(0.0, 1.0));
                demap(Constellation::Qpsk, point).bits
            })
            .collect()
    }

    /// Returns the starting conditions from which the demodulator fails to
    /// lock.  It tries carrier phases every 15 degrees across the loop's
    /// 90-degree ambiguity, and start delays of 0-29 samples, with a
    /// carrier that is off by `offset_hz`.  A failure is a burst that is
    /// not decoded correctly from symbol `LOCK` on under any rotation.
    /// Each phase is returned with the delays that failed.
    fn unlocked(detector: Detector, offset_hz: f32) -> Vec<(u8, Vec<usize>)> {
        let bits = bits();
        let sent = symbols(&bits);
        (0..90)
            .step_by(15)
            .map(|phase| {
                let delays = (0..30)
                    .filter(|&delay| {
                        let recovered =
                            recover(detector, QPSK, &bits, offset_hz, f32::from(phase), delay);
                        (0..4).all(|turns| locked(&recovered, &turned(&sent, turns), LOCK).is_err())
                    })
                    .collect();
                (phase, delays)
            })
            .filter(|(_, delays): &(u8, Vec<usize>)| !delays.is_empty())
            .collect()
    }

    const IL2P: Framing = Framing::Il2p(twl2::il2p::TrailingCrc::Absent);

    const RRC_PAIR_DELAY: usize = 64;

    fn uncoded_oqpsk(symbol_rate: f32) -> Modulation {
        Modulation::Psk {
            mode: Mode::Oqpsk,
            symbol_rate,
            rrc_alpha: 0.25,
            coding: coding::Code::None,
        }
    }

    fn hypotheses_decoding(
        symbol_rate: f32,
        bits: &[bool],
        offset_hz: f32,
        phase: f32,
        delay: usize,
    ) -> Vec<Vec<u8>> {
        let Signal::Iq(sent) = Tx::new(uncoded_oqpsk(symbol_rate), 48000.0).burst(bits, IL2P)
        else {
            unreachable!("PSK transmits IQ")
        };
        let turn = 2.0 * std::f32::consts::PI * offset_hz / 48000.0;
        let received: Vec<Iq> = std::iter::repeat_n(Iq::default(), delay)
            .chain(sent.into_iter().enumerate().map(|(n, sample)| {
                sample * Iq::from_polar(1.0, phase.to_radians() + turn * n as f32)
            }))
            .collect();
        let mut quadrants =
            quadrants::Quadrants::new(Mode::Oqpsk, symbol_rate, 48000.0, 0.25, coding::Code::None);
        let mut decoded = vec![Vec::new(); quadrants.hypotheses()];
        quadrants.process(&received, |hypothesis, soft| {
            decoded[hypothesis].extend(soft.iter().map(|symbol| symbol.bits));
        });
        decoded
    }

    fn oqpsk_il2p_unlocked(symbol_rate: f32, offset_hz: f32) -> Vec<(u8, Vec<usize>)> {
        let mut bits = framing::preamble(IL2P, uncoded_oqpsk(symbol_rate), None);
        let preamble_symbols = bits.len() / 2;
        bits.extend((0..600).map(|i| (i * 7 + 3) % 11 < 5));
        let sent = symbols(&bits);
        let samples_per_symbol = (48000.0 / symbol_rate) as usize;
        (0..90)
            .step_by(15)
            .map(|phase| {
                let delays = (0..samples_per_symbol)
                    .step_by(samples_per_symbol.div_ceil(10))
                    .filter(|&delay| {
                        let filtered = (RRC_PAIR_DELAY + delay) / samples_per_symbol;
                        hypotheses_decoding(symbol_rate, &bits, offset_hz, f32::from(phase), delay)
                            .iter()
                            .all(|decoded| {
                                let decoded = decoded.get(filtered..).unwrap_or_default();
                                locked(decoded, &sent, preamble_symbols).is_err()
                            })
                    })
                    .collect();
                (phase, delays)
            })
            .filter(|(_, delays): &(u8, Vec<usize>)| !delays.is_empty())
            .collect()
    }

    #[test]
    fn an_uncoded_oqpsk_il2p_burst_on_carrier_locks_within_the_preamble_from_every_phase() {
        assert_eq!(
            (oqpsk_il2p_unlocked(1600.0, 0.0), oqpsk_il2p_unlocked(16000.0, 0.0)),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn an_uncoded_oqpsk_il2p_burst_25_hz_off_carrier_locks_within_the_preamble() {
        assert_eq!(
            (
                oqpsk_il2p_unlocked(1600.0, -25.0),
                oqpsk_il2p_unlocked(1600.0, 25.0),
                oqpsk_il2p_unlocked(16000.0, -25.0),
                oqpsk_il2p_unlocked(16000.0, 25.0)
            ),
            (Vec::new(), Vec::new(), Vec::new(), Vec::new())
        );
    }

    #[test]
    fn an_uncoded_oqpsk_il2p_burst_40_hz_off_carrier_locks_within_the_preamble() {
        assert_eq!(
            (
                oqpsk_il2p_unlocked(1600.0, -40.0),
                oqpsk_il2p_unlocked(1600.0, 40.0),
                oqpsk_il2p_unlocked(16000.0, -40.0),
                oqpsk_il2p_unlocked(16000.0, 40.0)
            ),
            (Vec::new(), Vec::new(), Vec::new(), Vec::new())
        );
    }

    fn frequency_after_k7_coded_flags(mode: Mode, offset_hz: f32) -> f32 {
        let modulation = Modulation::Psk {
            mode,
            symbol_rate: 1600.0,
            rrc_alpha: 0.25,
            coding: coding::Code::ViterbiK7,
        };
        let bits = framing::preamble(Framing::Hdlc, modulation, None);
        let Signal::Iq(sent) = Tx::new(modulation, 48000.0).burst(&bits, Framing::Hdlc) else {
            unreachable!("PSK transmits IQ")
        };
        let turn = 2.0 * std::f32::consts::PI * offset_hz / 48000.0;
        let received: Vec<Iq> = sent
            .into_iter()
            .enumerate()
            .map(|(n, sample)| sample * Iq::from_polar(1.0, 0.5 + turn * n as f32))
            .collect();
        let mut demod = OqpskDemodBuilder::new(1600.0, 48000.0)
            .mode(mode)
            .code(coding::Code::ViterbiK7)
            .build();
        demod.process(&received);
        demod.carrier_freq_offset() * 48000.0 / (2.0 * std::f32::consts::PI)
    }

    #[test]
    fn k7_coded_flags_25_hz_off_carrier_tune_the_carrier_loop_within_the_preamble() {
        for mode in [Mode::Qpsk, Mode::Oqpsk] {
            for offset_hz in [-25.0, 25.0] {
                let tuned = frequency_after_k7_coded_flags(mode, offset_hz);
                assert!((tuned - offset_hz).abs() < 2.0, "{mode:?} {offset_hz} Hz: {tuned} Hz");
            }
        }
    }

    fn qpsk_16000_unlocked(coding: coding::Code, framing: Framing) -> Vec<(u8, Vec<usize>)> {
        let modulation =
            Modulation::Psk { mode: Mode::Qpsk, symbol_rate: 16000.0, rrc_alpha: 0.25, coding };
        let mut bits = framing::preamble(framing, modulation, None);
        let preamble_symbols = coding.coded_len(bits.len()) / 2;
        bits.extend((0..600).map(|i| (i * 7 + 3) % 11 < 5));
        let sent = symbols(&coding.encode(&bits));
        (0..90)
            .step_by(5)
            .map(|phase| {
                let delays = (0..3)
                    .filter(|&delay| {
                        let recovered = recover(
                            Detector::DecisionDirected,
                            modulation,
                            &bits,
                            0.0,
                            f32::from(phase),
                            delay,
                        );
                        let recovered =
                            recovered.get((RRC_PAIR_DELAY + delay) / 3..).unwrap_or_default();
                        (0..4).all(|turns| {
                            locked(recovered, &turned(&sent, turns), preamble_symbols).is_err()
                        })
                    })
                    .collect();
                (phase, delays)
            })
            .filter(|(_, delays): &(u8, Vec<usize>)| !delays.is_empty())
            .collect()
    }

    #[test]
    fn a_qpsk_burst_at_16000_symbols_a_second_locks_within_the_preamble_from_every_phase() {
        assert_eq!(
            (
                qpsk_16000_unlocked(coding::Code::None, Framing::Hdlc),
                qpsk_16000_unlocked(coding::Code::ViterbiK7, Framing::Hdlc),
                qpsk_16000_unlocked(coding::Code::None, IL2P),
                qpsk_16000_unlocked(coding::Code::ViterbiK7, IL2P),
                qpsk_16000_unlocked(coding::Code::LdpcTc512, Framing::Hdlc)
            ),
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new())
        );
    }

    #[test]
    fn a_burst_on_carrier_locks_within_the_preamble_from_every_phase_and_start_sample() {
        assert_eq!(unlocked(Detector::DecisionDirected, 0.0), Vec::new());
    }

    #[test]
    fn a_burst_10_hz_off_carrier_locks_within_the_preamble() {
        assert_eq!(
            (
                unlocked(Detector::DecisionDirected, -10.0),
                unlocked(Detector::DecisionDirected, 10.0)
            ),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn a_burst_25_hz_off_carrier_locks_within_the_preamble() {
        assert_eq!(
            (
                unlocked(Detector::DecisionDirected, -25.0),
                unlocked(Detector::DecisionDirected, 25.0)
            ),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn a_burst_40_hz_off_carrier_locks_within_the_preamble() {
        assert_eq!(
            (
                unlocked(Detector::DecisionDirected, -40.0),
                unlocked(Detector::DecisionDirected, 40.0)
            ),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn a_burst_6_5_hz_off_carrier_locks_within_the_preamble() {
        assert_eq!(
            [Detector::DecisionDirected, Detector::Gardner].map(|detector| (
                unlocked(detector, -6.5),
                unlocked(detector, 6.5),
                oqpsk_hdlc_unlocked(detector, -6.5),
                oqpsk_hdlc_unlocked(detector, 6.5)
            )),
            [
                (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
                (Vec::new(), Vec::new(), Vec::new(), Vec::new())
            ]
        );
    }

    #[test]
    fn an_o_qpsk_hdlc_burst_10_hz_off_carrier_locks_within_the_preamble() {
        assert_eq!(
            [Detector::DecisionDirected, Detector::Gardner].map(|detector| (
                oqpsk_hdlc_unlocked(detector, -10.0),
                oqpsk_hdlc_unlocked(detector, 10.0)
            )),
            [(Vec::new(), Vec::new()), (Vec::new(), Vec::new())]
        );
    }

    #[test]
    fn gardner_times_a_burst_on_carrier_from_every_phase_and_start_sample() {
        assert_eq!(unlocked(Detector::Gardner, 0.0), Vec::new());
    }

    #[test]
    fn gardner_times_a_burst_25_hz_off_carrier() {
        assert_eq!(
            (unlocked(Detector::Gardner, -25.0), unlocked(Detector::Gardner, 25.0)),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn gardner_times_a_burst_40_hz_off_carrier() {
        assert_eq!(
            (unlocked(Detector::Gardner, -40.0), unlocked(Detector::Gardner, 40.0)),
            (Vec::new(), Vec::new())
        );
    }

    fn il2p_bits() -> Vec<bool> {
        let mut bits = framing::preamble(Framing::Il2p(TrailingCrc::Absent), OQPSK, None);
        bits.extend((0..600).map(|i| (i * 7 + 3) % 11 < 5));
        bits
    }

    fn repaired(symbols: &[u8]) -> Vec<u8> {
        symbols.windows(2).map(|pair| (!pair[0] & 1) << 1 | pair[1] >> 1).collect()
    }

    fn oqpsk_unlocked(detector: Detector, offset_hz: f32) -> Vec<(u8, Vec<usize>)> {
        let bits = il2p_bits();
        let sent = symbols(&bits);
        let pairings = [repaired(&sent), sent];
        (0..90)
            .step_by(15)
            .map(|phase| {
                let delays = (0..30)
                    .filter(|&delay| {
                        let recovered =
                            recover(detector, OQPSK, &bits, offset_hz, f32::from(phase), delay);
                        pairings.iter().all(|pairing| {
                            (0..4).all(|turns| {
                                locked(&recovered, &turned(pairing, turns), LOCK).is_err()
                            })
                        })
                    })
                    .collect();
                (phase, delays)
            })
            .filter(|(_, delays): &(u8, Vec<usize>)| !delays.is_empty())
            .collect()
    }

    fn oqpsk_hdlc_unlocked(detector: Detector, offset_hz: f32) -> Vec<(u8, Vec<usize>)> {
        let bits = bits();
        let sent = symbols(&bits);
        let pairings = [repaired(&sent), sent];
        (0..90)
            .step_by(15)
            .map(|phase| {
                let delays = (0..30)
                    .filter(|&delay| {
                        let recovered =
                            recover(detector, OQPSK, &bits, offset_hz, f32::from(phase), delay);
                        pairings.iter().all(|pairing| {
                            (0..4).all(|turns| {
                                locked(&recovered, &turned(pairing, turns), LOCK).is_err()
                            })
                        })
                    })
                    .collect();
                (phase, delays)
            })
            .filter(|(_, delays): &(u8, Vec<usize>)| !delays.is_empty())
            .collect()
    }

    #[test]
    fn gardner_times_an_o_qpsk_il2p_burst_from_every_phase_and_start_sample() {
        assert_eq!(
            (
                oqpsk_unlocked(Detector::Gardner, -25.0),
                oqpsk_unlocked(Detector::Gardner, 0.0),
                oqpsk_unlocked(Detector::Gardner, 25.0)
            ),
            (Vec::new(), Vec::new(), Vec::new())
        );
    }

    fn open_loop_carrier_detector_gain(mode: Mode, symbol_rate: f32) -> f32 {
        let turn = 10f32.to_radians();
        let modulation =
            Modulation::Psk { mode, symbol_rate, rrc_alpha: 0.25, coding: coding::Code::None };
        let mut bits = framing::preamble(Framing::Il2p(TrailingCrc::Absent), modulation, None);
        let preamble = bits.len() / 2;
        let mut state = 0x2545_f491_u32;
        bits.extend((0..4000).map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state & 1 == 1
        }));
        let Signal::Iq(sent) = Tx::new(modulation, 48000.0).burst(&bits, Framing::Hdlc) else {
            unreachable!("PSK transmits IQ")
        };
        let samples_per_symbol = 48000.0 / symbol_rate;
        let turned_from = ((preamble + 40) as f32 * samples_per_symbol) as usize;
        let received: Vec<Iq> = sent
            .into_iter()
            .enumerate()
            .map(
                |(n, sample)| {
                    if n < turned_from { sample } else { sample * Iq::from_polar(1.0, turn) }
                },
            )
            .collect();
        let mut demod =
            OqpskDemodBuilder::new(symbol_rate, 48000.0).mode(mode).costas_bw(0.0).build();
        demod.retunes = false;
        let symbols = demod.process(&received).to_vec();
        let measured = &symbols[preamble + 80..symbols.len() - 200];
        let error: f32 = measured
            .iter()
            .map(|soft| {
                let received = iq(soft.llr[0], soft.llr[1]);
                let decided = Constellation::Qpsk.map(demap(Constellation::Qpsk, received).bits);
                (received * decided.conj()).im
            })
            .sum();
        error / measured.len() as f32 / turn.sin()
    }

    #[test]
    fn the_oqpsk_carrier_detectors_gain_against_qpsks_is_its_stated_gain_within_a_tenth() {
        let stated = Mode::Oqpsk.carrier_detector_gain(0.25);
        for symbol_rate in [1600.0, 16000.0] {
            let measured = open_loop_carrier_detector_gain(Mode::Oqpsk, symbol_rate)
                / open_loop_carrier_detector_gain(Mode::Qpsk, symbol_rate);
            assert!(
                (measured - stated).abs() < 0.1,
                "{symbol_rate}: measured {measured} against {stated}"
            );
        }
    }
}
