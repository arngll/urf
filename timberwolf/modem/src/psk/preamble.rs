// SPDX-License-Identifier: ISC

//! Measures the carrier's frequency and phase and the symbol timing over a
//! preamble, without using a loop.
//!
//! When the Costas and timing loops acquire together on HDLC's flags, they
//! can settle into a false lock.  The constellation is then 45 degrees off
//! and one symbol in four is sampled early, and each loop's error averages
//! zero over the flags' four-symbol pattern.  With no carrier offset, some
//! carrier phases lead to this.  With a carrier 25 Hz off at 1600 symbols a
//! second, most starting points do.  The demodulator therefore measures the
//! burst over its preamble.  If the loops are further from the measurement
//! than they would be if they were tracking, it sets them to the
//! measurement, and they track from there.
//!
//! HDLC's flags and IL2P's 0x1b octets repeat every four QPSK symbols.
//! Over a preamble, the received signal therefore repeats every four
//! symbols, except that the carrier turns it: if r(n) = s(n)·e^(jωn) and
//! s(n + P) = s(n), then r(n)·conj(r(n - P)) = |s(n)|²·e^(jωP).  The phase
//! of that product, summed over a window, is ωP.  It is unambiguous while
//! |ω|·P < π, which is 200 Hz at 1600 symbols a second.
//!
//! The magnitude of the sum, divided by the sum of the products'
//! magnitudes, is near 1 only when the signal repeats in this way, so it
//! also shows when the window holds a preamble.  The measurement is made
//! when the window has repeated for its whole length.  It is made once per
//! preamble, except that with O-QPSK it is made again after each further
//! window length for as long as it gives the phase.
//!
//! The timing comes from Oerder and Meyr's method.  |r(n)|² has a spectral
//! line at the symbol rate, and the phase of the line gives the decision
//! instants, whatever the carrier is.  For a four-symbol pattern, that line
//! is the product of the pattern's two components at half the symbol rate.
//! These are equal, so the pattern does not bias the phase.  A pattern
//! without such components carries no timing.  One example is the single
//! repeated point that 0x55 octets produce.  The line's magnitude relative
//! to the window's energy shows whether there is timing to measure.
//!
//! The carrier's phase comes from the M-th power of the samples, where M is
//! the order of the constellation.  QPSK's points raised to the fourth
//! power are all -1, and BPSK's points squared are all 1.  The window's
//! samples at the decision instants are turned by the measured frequency to
//! the present sample, raised to the M-th power and summed.  The phase of
//! the sum is M times the carrier's phase, plus the phase of the points'
//! own M-th power.  This gives the carrier's phase within the
//! constellation's ambiguity (90 degrees for QPSK, 180 for BPSK).
//!
//! Design: [QPSK/I/Q Modem](/docs/timberwolf/design/qpsk-iq-modem.md)

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

use crate::iq::Iq;

use super::Mode;
use super::delay::Line;

/// The number of symbols that the measurement sums over.
const WINDOW_SYMBOLS: f32 = 16.0;

/// The ratio of the sum's magnitude to the sum of the products' magnitudes
/// above which the window counts as repeating, and is measured as a
/// preamble.  The ratio must fall below `ENDED_BELOW` before another
/// preamble is measured.
const REPEATING_ABOVE: f32 = 0.9;
const ENDED_BELOW: f32 = 0.5;

/// The smallest symbol-rate line in |r(n)|², relative to the window's
/// energy, from which the timing is measured.  HDLC's flags give 0.034 at
/// 1600 symbols a second, and 0x55 octets give none.
const TIMED_ABOVE: f32 = 0.01;

const STAGGERED_TIMED_ABOVE: f32 = 0.04;

const SPARSELY_SAMPLED_STAGGERED_TIMED_ABOVE: f32 = 0.06;

/// The smallest agreement between the M-th powers of the decision samples
/// from which the carrier's phase is measured.  The agreement is the
/// magnitude of their sum divided by the sum of their magnitudes.
const AGREEING_ABOVE: f32 = 0.5;

pub(super) const TIMED_SAMPLES_PER_SYMBOL: f32 = 4.0;

const SEARCHED_INSTANTS: usize = 32;

const SEARCHED_PHASES: usize = 64;

const OPEN_ABOVE: f32 = 0.9;

const CONTRAST_ABOVE: f32 = 0.03;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arming {
    Stretch,
    Window,
    Spent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Measured {
    Once,
    EachWindow,
}

#[derive(Clone, Copy)]
struct Frequency {
    bin: usize,
    cycles: f32,
    weight: f32,
}

struct Search {
    samples_per_symbol: f32,
    len: usize,
    symbols: usize,
    staggered: bool,
    twiddles: Vec<Iq>,
    frequencies: Vec<Frequency>,
    turns: Vec<Iq>,
    phases: Vec<(f32, Iq)>,
}

impl Frequency {
    fn turns(&self, ages: &[f32], len: usize) -> Vec<Iq> {
        let period = len as f32;
        ages.iter().map(|&age| Iq::from_polar(1.0, TAU * self.cycles * age / period)).collect()
    }

    fn of(len: usize) -> Vec<Self> {
        let period = len as f32;
        (0..len)
            .flat_map(|bin| {
                let k = bin as f32;
                let frequency = |cycles, weight| Self { bin, cycles, weight };
                match (2.0 * k).total_cmp(&period) {
                    std::cmp::Ordering::Less => vec![frequency(k, 1.0)],
                    std::cmp::Ordering::Equal => vec![frequency(k, 0.5), frequency(-k, 0.5)],
                    std::cmp::Ordering::Greater => vec![frequency(k - period, 1.0)],
                }
            })
            .collect()
    }
}

fn twiddles(len: usize) -> Vec<Iq> {
    let period = len as f32;
    (0..len)
        .flat_map(|k| {
            let k = k as f32;
            (0..len).map(move |age| Iq::from_polar(1.0 / period, -TAU * k * age as f32 / period))
        })
        .collect()
}

fn phases() -> Vec<(f32, Iq)> {
    (0..SEARCHED_PHASES)
        .map(|turn| PI * turn as f32 / SEARCHED_PHASES as f32)
        .map(|phase| (phase, Iq::from_polar(1.0, -phase)))
        .collect()
}

impl Search {
    fn new(samples_per_symbol: f32, len: usize, stagger: f32) -> Self {
        let frequencies = Frequency::of(len);
        let symbols = (len as f32 / samples_per_symbol).round() as usize;
        let offsets: &[f32] = if stagger == 0.0 { &[0.0] } else { &[stagger, 0.0] };
        let turns = (0..SEARCHED_INSTANTS)
            .flat_map(|step| {
                let q_age = samples_per_symbol * step as f32 / SEARCHED_INSTANTS as f32;
                let ages: Vec<f32> = (0..symbols)
                    .map(|symbol| q_age + samples_per_symbol * symbol as f32)
                    .flat_map(|age| offsets.iter().map(move |&offset| age + offset))
                    .collect();
                frequencies.iter().flat_map(move |frequency| frequency.turns(&ages, len))
            })
            .collect();
        Self {
            samples_per_symbol,
            len,
            symbols,
            staggered: offsets.len() == 2,
            twiddles: twiddles(len),
            frequencies,
            turns,
            phases: phases(),
        }
    }

    fn bins(&self, folded: &[Iq]) -> Vec<Iq> {
        let dft: Vec<Iq> = self
            .twiddles
            .chunks(self.len)
            .map(|twiddles| folded.iter().zip(twiddles).map(|(&x, &twiddle)| x * twiddle).sum())
            .collect();
        self.frequencies.iter().map(|frequency| dft[frequency.bin] * frequency.weight).collect()
    }

    fn rails(&self, bins: &[Iq], step: usize) -> Vec<(Iq, Iq)> {
        let ages = self.symbols * (1 + usize::from(self.staggered));
        let mut sums = vec![Iq::default(); ages];
        let step_turns = self.turns.chunks(ages * bins.len()).nth(step);
        for (&bin, turns) in bins.iter().zip(step_turns.into_iter().flat_map(|t| t.chunks(ages))) {
            for (sum, &turn) in sums.iter_mut().zip(turns) {
                *sum += bin * turn;
            }
        }
        if self.staggered {
            sums.as_chunks::<2>()
                .0
                .iter()
                .map(|&[staggered, aligned]| (staggered, aligned))
                .collect()
        } else {
            sums.into_iter().map(|aligned| (aligned, aligned)).collect()
        }
    }

    fn widest(&self, rails: &[(Iq, Iq)]) -> (f32, f32) {
        let mut sums = [0.0; SEARCHED_PHASES];
        let mut powers = [0.0; SEARCHED_PHASES];
        for &(i, q) in rails {
            for ((sum, power), &(_, turn)) in sums.iter_mut().zip(&mut powers).zip(&self.phases) {
                let (i, q) = ((i * turn).re, (q * turn).im);
                *sum = *sum + i.abs() + q.abs();
                *power = *power + i * i + q * q;
            }
        }
        sums.into_iter()
            .zip(powers)
            .zip(&self.phases)
            .map(|((sum, power), &(phase, _))| (opening(sum, power, rails.len()), phase))
            .fold(
                (0.0, 0.0),
                |widest, candidate| {
                    if candidate.0 > widest.0 { candidate } else { widest }
                },
            )
    }

    fn searched(&self, folded: &[Iq]) -> Option<(f32, f32)> {
        let sps = self.samples_per_symbol;
        let bins = self.bins(folded);
        let openings: Vec<(f32, f32, f32)> = (0..SEARCHED_INSTANTS)
            .map(|step| {
                let q_age = sps * step as f32 / SEARCHED_INSTANTS as f32;
                let (opening, phase) = self.widest(&self.rails(&bins, step));
                (opening, phase, q_age)
            })
            .collect();
        let least = openings.iter().map(|&(opening, _, _)| opening).fold(f32::MAX, f32::min);
        let (opening, phase, q_age) = openings.into_iter().max_by(|a, b| a.0.total_cmp(&b.0))?;
        (opening > OPEN_ABOVE && opening - least > CONTRAST_ABOVE)
            .then(|| (phase, (-q_age).rem_euclid(sps)))
    }
}

fn opening(sum: f32, power: f32, rails: usize) -> f32 {
    if power > 0.0 { sum * sum / (2.0 * rails as f32 * power) } else { 0.0 }
}

/// The carrier and timing of a burst, as measured over its preamble.
#[derive(Clone, Copy)]
pub(super) struct Acquisition {
    /// The carrier's frequency, in radians per sample.
    pub(super) frequency: f32,
    /// The carrier's phase at the present sample, in radians, within the
    /// constellation's ambiguity.  `None` if the preamble does not give a
    /// phase.
    pub(super) phase: Option<f32>,
    /// The number of samples from the present one to the next decision
    /// instant.  `None` if the preamble does not give the timing.
    pub(super) instant: Option<f32>,
}

pub(super) struct Preamble {
    samples_per_symbol: f32,
    mode: Mode,
    /// The samples in the window, and one period of samples before it.
    samples: Line<Iq>,
    /// The products r(n)·conj(r(n - P)) in the window.
    products: Line<Iq>,
    /// The sum of the products in the window, and the sum of their
    /// magnitudes.
    sum: Iq,
    magnitude: f32,
    /// The number of consecutive samples for which the window has repeated.
    repeated_for: usize,
    /// Whether the next repeating stretch is to be measured.
    armed: Arming,
    search: Option<Arc<Search>>,
}

#[derive(Clone)]
pub(super) struct Tables(Option<Arc<Search>>);

impl Tables {
    pub(super) fn new(samples_per_symbol: f32, mode: Mode, period_symbols: f32) -> Self {
        let period = period_of(samples_per_symbol, period_symbols);
        let stagger = match mode {
            Mode::Oqpsk => Some(samples_per_symbol / 2.0),
            Mode::Qpsk if samples_per_symbol < TIMED_SAMPLES_PER_SYMBOL => Some(0.0),
            Mode::Bpsk | Mode::Qpsk => None,
        };
        Self(stagger.map(|stagger| Arc::new(Search::new(samples_per_symbol, period, stagger))))
    }
}

fn samples(samples_per_symbol: f32, symbols: f32) -> usize {
    (symbols * samples_per_symbol).round() as usize
}

fn period_of(samples_per_symbol: f32, period_symbols: f32) -> usize {
    samples(samples_per_symbol, WINDOW_SYMBOLS + period_symbols)
        - samples(samples_per_symbol, WINDOW_SYMBOLS)
}

impl Preamble {
    #[cfg(test)]
    pub(super) fn new(samples_per_symbol: f32, mode: Mode, period_symbols: f32) -> Self {
        let tables = Tables::new(samples_per_symbol, mode, period_symbols);
        Self::sharing(samples_per_symbol, mode, period_symbols, tables)
    }

    pub(super) fn sharing(
        samples_per_symbol: f32,
        mode: Mode,
        period_symbols: f32,
        Tables(search): Tables,
    ) -> Self {
        let window = Line::new(samples(samples_per_symbol, WINDOW_SYMBOLS + period_symbols));
        let products = Line::new(samples(samples_per_symbol, WINDOW_SYMBOLS));
        Self {
            samples_per_symbol,
            mode,
            samples: window,
            products,
            sum: Iq::default(),
            magnitude: 0.0,
            repeated_for: 0,
            armed: Arming::Stretch,
            search,
        }
    }

    /// Adds one filtered sample to the window.  Returns the measurement of
    /// the burst if the sample completes a preamble.
    pub(super) fn push(&mut self, sample: Iq) -> Option<Acquisition> {
        self.samples.push(sample);
        let product = sample * self.samples.ago(self.period()).conj();
        let oldest = self.products.push(product);
        self.sum += product - oldest;
        self.magnitude += product.norm() - oldest.norm();
        if self.products.wrapped() {
            self.sum = self.products.held().iter().sum();
            self.magnitude = self.products.held().iter().map(|p| p.norm()).sum();
        }

        let repeating = if self.magnitude > 0.0 { self.sum.norm() / self.magnitude } else { 0.0 };
        self.repeated_for = if repeating > REPEATING_ABOVE { self.repeated_for + 1 } else { 0 };
        if self.armed != Arming::Spent && self.repeated_for >= self.products.len() {
            let (burst, measured) = self.measure(self.armed);
            self.armed = match measured {
                Measured::EachWindow => Arming::Window,
                Measured::Once => Arming::Spent,
            };
            self.repeated_for = 0;
            return Some(burst);
        }
        if repeating < ENDED_BELOW {
            self.armed = Arming::Stretch;
        }
        None
    }

    /// The pattern's period, in samples.
    fn period(&self) -> usize {
        self.samples.len() - self.products.len()
    }

    fn measure(&self, armed: Arming) -> (Acquisition, Measured) {
        let frequency = self.sum.arg() / self.period() as f32;
        match self.mode {
            Mode::Bpsk | Mode::Qpsk => (self.aligned(frequency, armed), Measured::Once),
            Mode::Oqpsk => self.staggered(frequency, armed),
        }
    }

    fn aligned(&self, frequency: f32, armed: Arming) -> Acquisition {
        let instant = self.instant();
        if let (None, Arming::Stretch, Some(search)) = (instant, armed, &self.search) {
            let searched = search.searched(&self.folded(frequency));
            return Acquisition {
                frequency,
                phase: searched.map(|(phase, _)| phase),
                instant: searched.map(|(_, instant)| instant),
            };
        }
        Acquisition { frequency, phase: self.phase(frequency, instant.unwrap_or(0.0)), instant }
    }

    fn staggered(&self, frequency: f32, armed: Arming) -> (Acquisition, Measured) {
        let sps = self.samples_per_symbol;
        let (above, below, magnitude) = (0..self.products.len())
            .map(|age| {
                let sample = self.samples.ago(age) * Iq::from_polar(1.0, frequency * age as f32);
                (TAU * age as f32 / sps, sample * sample)
            })
            .fold(
                (Iq::default(), Iq::default(), 0.0),
                |(above, below, magnitude), (turn, square)| {
                    (
                        above + square * Iq::from_polar(1.0, turn),
                        below + square * Iq::from_polar(1.0, -turn),
                        magnitude + square.norm(),
                    )
                },
            );
        let least = if sps < TIMED_SAMPLES_PER_SYMBOL {
            SPARSELY_SAMPLED_STAGGERED_TIMED_ABOVE
        } else {
            STAGGERED_TIMED_ABOVE
        };
        if above.norm().min(below.norm()) <= least * magnitude {
            let searched = self
                .search
                .as_ref()
                .filter(|_| armed == Arming::Stretch)
                .and_then(|search| search.searched(&self.folded(frequency)));
            let acquisition = Acquisition {
                frequency,
                phase: searched.map(|(phase, _)| phase),
                instant: searched.map(|(_, instant)| instant),
            };
            return (acquisition, Measured::Once);
        }
        let lag = ((below * above.conj()).arg() / 2.0).rem_euclid(PI);
        let acquisition = Acquisition {
            frequency,
            phase: Some((above.arg() + lag) / 2.0),
            instant: Some((lag / TAU * sps + sps / 2.0).rem_euclid(sps)),
        };
        (acquisition, Measured::EachWindow)
    }

    fn folded(&self, frequency: f32) -> Vec<Iq> {
        let period = self.period();
        let mut folded = vec![Iq::default(); period];
        for age in 0..self.products.len() {
            folded[age % period] +=
                self.samples.ago(age) * Iq::from_polar(1.0, frequency * age as f32);
        }
        folded
    }

    /// Returns the number of samples from the present one to the next
    /// decision instant.
    fn instant(&self) -> Option<f32> {
        let sps = self.samples_per_symbol;
        let (line, energy) = (0..self.products.len())
            .map(|age| (age as f32, self.samples.ago(age).norm_sqr()))
            .fold((Iq::default(), 0.0), |(line, energy), (age, power)| {
                (line + Iq::from_polar(power, TAU * age / sps), energy + power)
            });
        (line.norm() > TIMED_ABOVE * energy).then(|| (-line.arg() / TAU * sps).rem_euclid(sps))
    }

    /// Returns the carrier's phase at the present sample, if the M-th
    /// powers of the decision samples agree on one.  The next decision
    /// instant is `instant` samples after the present one, and the window's
    /// earlier ones are whole symbols before it.  `frequency` is used to
    /// turn each decision sample to the present.
    fn phase(&self, frequency: f32, instant: f32) -> Option<f32> {
        let sps = self.samples_per_symbol;
        let order = self.mode.constellation().order() as i32;
        let oldest = (self.products.len() - 1) as f32;
        let (power, magnitude) = (1..)
            .map(|symbols| symbols as f32 * sps - instant)
            .take_while(|&age| age < oldest)
            .map(|age| {
                let newer = age.floor();
                let weight = age - newer;
                let point = self.samples.ago(newer as usize) * (1.0 - weight)
                    + self.samples.ago(newer as usize + 1) * weight;
                (point * Iq::from_polar(1.0, frequency * age)).powi(order)
            })
            .fold((Iq::default(), 0.0), |(sum, magnitude), power| {
                (sum + power, magnitude + power.norm())
            });
        let points = self.mode.constellation().map(0).powi(order).arg();
        (power.norm() > AGREEING_ABOVE * magnitude).then(|| (power.arg() - points) / order as f32)
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};

    use super::*;
    use crate::filter::{Fir, rrc};
    use crate::framing::{self, Framing};
    use crate::iq::iq;
    use crate::psk::Mode;
    use crate::psk::coding::Code;
    use crate::psk::tx::Tx;

    const SAMPLE_RATE: f32 = 48000.0;
    /// The delay of each RRC filter, in samples.
    const FILTER_DELAY: usize = 32;

    /// Sends a preamble of `framing` and returns the measurement and the
    /// sample at which it was made.  The preamble is sent at `symbol_rate`
    /// after `delay` samples of silence, on a carrier that is off by
    /// `offset_hz` and starts at phase `phase`.
    fn measure(
        framing: Framing,
        mode: Mode,
        symbol_rate: f32,
        offset_hz: f32,
        phase: f32,
        delay: usize,
    ) -> (usize, Acquisition) {
        let modulation = crate::channel::Modulation::Psk {
            mode,
            symbol_rate,
            rrc_alpha: 0.25,
            coding: Code::None,
        };
        let bits = framing::preamble(framing, modulation, None);
        measure_bits(&bits, Code::None, mode, symbol_rate, offset_hz, phase, delay)
    }

    fn measure_bits(
        bits: &[bool],
        code: Code,
        mode: Mode,
        symbol_rate: f32,
        offset_hz: f32,
        phase: f32,
        delay: usize,
    ) -> (usize, Acquisition) {
        let mut tx = Tx::new(symbol_rate, SAMPLE_RATE, 0.25, 65, code).mode(mode);
        let mut sent = tx.modulate(bits).to_vec();
        sent.extend_from_slice(tx.finish());
        let turn = TAU * offset_hz / SAMPLE_RATE;
        let mut rrc_i = Fir::new(&rrc(0.25, symbol_rate, SAMPLE_RATE, 65));
        let mut rrc_q = Fir::new(&rrc(0.25, symbol_rate, SAMPLE_RATE, 65));
        let mut preamble =
            Preamble::new(SAMPLE_RATE / symbol_rate, mode, code.qpsk_symbols_per_octet());
        std::iter::repeat_n(Iq::default(), delay)
            .chain(
                sent.into_iter()
                    .enumerate()
                    .map(|(n, sample)| sample * Iq::from_polar(1.0, phase + turn * n as f32)),
            )
            .map(|sample| iq(rrc_i.process(sample.re), rrc_q.process(sample.im)))
            .enumerate()
            .find_map(|(n, sample)| preamble.push(sample).map(|burst| (n, burst)))
            .expect("the preamble is measured")
    }

    fn assert_the_carrier_and_the_decision_instants(
        framing: Framing,
        symbol_rate: f32,
        frequency_within: f32,
        phase_within: f32,
    ) {
        let sps = SAMPLE_RATE / symbol_rate;
        for (offset_hz, phase, delay) in
            [(0.0, 0.0, 0), (0.0, 1.0, 15), (25.0, 0.5, 7), (-40.0, 2.0, 22)]
        {
            let (n, burst) = measure(framing, Mode::Qpsk, symbol_rate, offset_hz, phase, delay);
            let turn = TAU * offset_hz / SAMPLE_RATE;
            let carrier = phase + turn * (n - delay - FILTER_DELAY) as f32;
            let error = burst.phase.expect("the fill has a phase") - carrier;
            let error = error - FRAC_PI_2 * (error / FRAC_PI_2).round();
            let instant = (delay + 2 * FILTER_DELAY) as f32 - n as f32;
            assert!(
                (burst.frequency - turn).abs() < frequency_within,
                "{offset_hz} Hz: {}",
                burst.frequency
            );
            assert!(error.abs() < phase_within, "{offset_hz} Hz: phase off by {error}");
            assert!(
                (burst.instant.expect("the fill has timing") - instant.rem_euclid(sps)).abs()
                    < 1e-3,
                "{offset_hz} Hz: instant {:?}",
                burst.instant
            );
        }
    }

    #[test]
    fn hdlc_flags_give_the_carrier_and_the_decision_instants() {
        assert_the_carrier_and_the_decision_instants(Framing::Hdlc, 1600.0, 1e-6, 1e-3);
    }

    #[test]
    fn il2p_fill_gives_the_carrier_and_the_decision_instants() {
        assert_the_carrier_and_the_decision_instants(
            Framing::Il2p(twl2::il2p::TrailingCrc::Absent),
            1600.0,
            1e-6,
            1e-3,
        );
    }

    #[test]
    fn one_repeated_point_gives_the_carrier_and_no_timing() {
        let bits: Vec<bool> = twl2::bits::msb_first(&[0x55; 32]).collect();
        let (n, burst) = measure_bits(&bits, Code::None, Mode::Qpsk, 1600.0, 25.0, 0.5, 0);
        let turn = TAU * 25.0 / SAMPLE_RATE;
        let carrier = 0.5 + turn * (n - FILTER_DELAY) as f32;
        let error = burst.phase.expect("one repeated point has a phase") - carrier;
        let error = error - FRAC_PI_2 * (error / FRAC_PI_2).round();
        assert!((burst.frequency - turn).abs() < 1e-5, "{}", burst.frequency);
        assert!(error.abs() < 1e-2, "phase off by {error}");
        assert_eq!(burst.instant, None);
    }

    #[test]
    fn k7_coded_flags_give_the_frequency() {
        let qpsk = crate::channel::Modulation::Psk {
            mode: Mode::Qpsk,
            symbol_rate: 1600.0,
            rrc_alpha: 0.25,
            coding: Code::ViterbiK7,
        };
        let bits = framing::preamble(Framing::Hdlc, qpsk, None);
        for mode in [Mode::Qpsk, Mode::Oqpsk] {
            let (_, burst) = measure_bits(&bits, Code::ViterbiK7, mode, 1600.0, 25.0, 0.5, 7);
            assert!(
                (burst.frequency - TAU * 25.0 / SAMPLE_RATE).abs() < 1e-6,
                "{mode:?}: {}",
                burst.frequency
            );
        }
    }

    #[test]
    fn at_three_samples_a_symbol_hdlc_flags_give_the_carrier_and_the_decision_instants() {
        assert_the_carrier_and_the_decision_instants(Framing::Hdlc, 16000.0, 1e-4, 3e-3);
    }

    #[test]
    fn at_three_samples_a_symbol_il2p_fill_gives_the_carrier_and_the_decision_instants() {
        assert_the_carrier_and_the_decision_instants(
            Framing::Il2p(twl2::il2p::TrailingCrc::Absent),
            16000.0,
            1e-4,
            3e-3,
        );
    }

    fn assert_one_pairing(symbol_rate: f32, frequency_within: f32) {
        let il2p = Framing::Il2p(twl2::il2p::TrailingCrc::Absent);
        let sps = SAMPLE_RATE / symbol_rate;
        for (offset_hz, phase, delay) in
            [(0.0, 0.0, 0), (0.0, 1.0, 15), (25.0, 0.5, 7), (-40.0, 2.0, 22)]
        {
            let (n, burst) = measure(il2p, Mode::Oqpsk, symbol_rate, offset_hz, phase, delay);
            let turn = TAU * offset_hz / SAMPLE_RATE;
            let carrier = phase + turn * (n - delay - FILTER_DELAY) as f32;
            let q_instant = (delay + 2 * FILTER_DELAY) as f32 + sps / 2.0 - n as f32;
            let shift = (burst.instant.expect("the fill has timing") - q_instant).rem_euclid(sps);
            let pairing = (shift / (sps / 2.0)).round();
            let late = shift - sps / 2.0 * pairing;
            let error = burst.phase.expect("the fill has a phase") - carrier - FRAC_PI_2 * pairing;
            let error = error - PI * (error / PI).round();
            assert!(
                (burst.frequency - turn).abs() < frequency_within,
                "{offset_hz} Hz: {}",
                burst.frequency
            );
            assert!(error.abs() < 1e-3, "{offset_hz} Hz: phase off by {error}");
            assert!(late.abs() < 1e-3, "{offset_hz} Hz: instant {late} late");
        }
    }

    #[test]
    fn il2p_fill_under_o_qpsk_gives_the_carrier_and_the_decision_instants_of_one_pairing() {
        assert_one_pairing(1600.0, 1e-6);
    }

    #[test]
    fn il2p_fill_under_o_qpsk_at_three_samples_a_symbol_gives_one_pairing() {
        assert_one_pairing(16000.0, 1e-4);
    }

    fn measured_at(framing: Framing, mode: Mode, symbol_rate: f32) -> Vec<usize> {
        let modulation = crate::channel::Modulation::Psk {
            mode,
            symbol_rate,
            rrc_alpha: 0.25,
            coding: Code::None,
        };
        let mut bits = framing::preamble(framing, modulation, None);
        bits.extend((0..600).map(|i| (i * 7 + 3) % 11 < 5));
        let mut tx = Tx::new(symbol_rate, SAMPLE_RATE, 0.25, 65, Code::None).mode(mode);
        let mut sent = tx.modulate(&bits).to_vec();
        sent.extend_from_slice(tx.finish());
        let mut rrc_i = Fir::new(&rrc(0.25, symbol_rate, SAMPLE_RATE, 65));
        let mut rrc_q = Fir::new(&rrc(0.25, symbol_rate, SAMPLE_RATE, 65));
        let mut preamble =
            Preamble::new(SAMPLE_RATE / symbol_rate, mode, Code::None.qpsk_symbols_per_octet());
        sent.into_iter()
            .map(|sample| iq(rrc_i.process(sample.re), rrc_q.process(sample.im)))
            .enumerate()
            .filter_map(|(n, sample)| preamble.push(sample).map(|_| n))
            .collect()
    }

    #[test]
    fn an_o_qpsk_preamble_that_gives_the_phase_is_measured_again_each_window_it_repeats_for() {
        let il2p = Framing::Il2p(twl2::il2p::TrailingCrc::Absent);
        let gaps = |at: Vec<usize>| at.windows(2).map(|pair| pair[1] - pair[0]).collect::<Vec<_>>();
        assert_eq!(gaps(measured_at(il2p, Mode::Oqpsk, 1600.0)), [480; 6]);
        assert_eq!(gaps(measured_at(il2p, Mode::Oqpsk, 16000.0)), [48; 6]);
        assert_eq!(measured_at(il2p, Mode::Qpsk, 1600.0).len(), 1);
        assert_eq!(measured_at(Framing::Hdlc, Mode::Oqpsk, 1600.0).len(), 1);
    }

    fn noisy(sent: &[Iq], snr_db: f32, seed: u32) -> Vec<Iq> {
        let power = sent.iter().map(|sample| sample.norm_sqr()).sum::<f32>() / sent.len() as f32;
        let sigma = (power / (2.0 * 10f32.powf(snr_db / 10.0))).sqrt();
        let mut state = seed.wrapping_mul(0x9e37_79b9) | 1;
        let mut uniform = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state as f32 + 1.0) / (u32::MAX as f32 + 2.0)
        };
        sent.iter()
            .map(|&sample| {
                let radius = sigma * (-2.0 * uniform().ln()).sqrt();
                sample + Iq::from_polar(radius, TAU * uniform())
            })
            .collect()
    }

    struct Keying {
        offset_hz: f32,
        phase: f32,
        delay: usize,
        snr_db: Option<(f32, u32)>,
    }

    fn searched(
        framing: Framing,
        code: Code,
        symbol_rate: f32,
        keying: &Keying,
    ) -> Option<(f32, f32)> {
        let modulation = crate::channel::Modulation::Psk {
            mode: Mode::Oqpsk,
            symbol_rate,
            rrc_alpha: 0.25,
            coding: code,
        };
        let bits = framing::preamble(framing, modulation, None);
        let sps = SAMPLE_RATE / symbol_rate;
        let mut tx = Tx::new(symbol_rate, SAMPLE_RATE, 0.25, 65, code).mode(Mode::Oqpsk);
        let mut sent = tx.modulate(&bits).to_vec();
        sent.extend_from_slice(tx.finish());
        let turn = TAU * keying.offset_hz / SAMPLE_RATE;
        let sent: Vec<Iq> =
            std::iter::repeat_n(Iq::default(), keying.delay)
                .chain(sent.into_iter().enumerate().map(|(n, sample)| {
                    sample * Iq::from_polar(1.0, keying.phase + turn * n as f32)
                }))
                .collect();
        let received = match keying.snr_db {
            Some((snr_db, seed)) => noisy(&sent, snr_db, seed),
            None => sent,
        };
        let mut rrc_i = Fir::new(&rrc(0.25, symbol_rate, SAMPLE_RATE, 65));
        let mut rrc_q = Fir::new(&rrc(0.25, symbol_rate, SAMPLE_RATE, 65));
        let mut preamble = Preamble::new(sps, Mode::Oqpsk, code.qpsk_symbols_per_octet());
        let (n, burst) = received
            .into_iter()
            .map(|sample| iq(rrc_i.process(sample.re), rrc_q.process(sample.im)))
            .enumerate()
            .find_map(|(n, sample)| preamble.push(sample).map(|burst| (n, burst)))
            .expect("the preamble is measured");
        let carrier = keying.phase + turn * (n - keying.delay - FILTER_DELAY) as f32;
        let q_instant = (keying.delay + 2 * FILTER_DELAY) as f32 + sps / 2.0 - n as f32;
        let (Some(phase), Some(instant)) = (burst.phase, burst.instant) else {
            return None;
        };
        let shift = (instant - q_instant).rem_euclid(sps);
        let pairing = (shift / (sps / 2.0)).round();
        let late = shift - sps / 2.0 * pairing;
        let error = phase - carrier - FRAC_PI_2 * pairing;
        Some((error - PI * (error / PI).round(), late / sps))
    }

    const KEYINGS: [Keying; 6] = [
        Keying { offset_hz: 0.0, phase: 0.0, delay: 0, snr_db: None },
        Keying { offset_hz: 0.0, phase: 1.0, delay: 15, snr_db: None },
        Keying { offset_hz: 25.0, phase: 0.5, delay: 7, snr_db: None },
        Keying { offset_hz: -40.0, phase: 2.0, delay: 22, snr_db: None },
        Keying { offset_hz: 10.0, phase: FRAC_PI_4, delay: 3, snr_db: None },
        Keying { offset_hz: 0.0, phase: -FRAC_PI_4, delay: 11, snr_db: None },
    ];

    const SEARCHED_PHASE_WITHIN: f32 = 0.05;
    const SEARCHED_INSTANT_WITHIN: f32 = 1.0 / 32.0;

    fn assert_searched(framing: Framing, code: Code) {
        for symbol_rate in [1600.0, 16000.0] {
            for keying in &KEYINGS {
                let (error, late) = searched(framing, code, symbol_rate, keying)
                    .expect("the preamble gives the carrier and the decision instants");
                assert!(
                    error.abs() < SEARCHED_PHASE_WITHIN && late.abs() < SEARCHED_INSTANT_WITHIN,
                    "{symbol_rate}, {} Hz, {}: phase off by {error}, instant {late} symbols late",
                    keying.offset_hz,
                    keying.phase
                );
            }
        }
    }

    #[test]
    fn hdlc_flags_under_o_qpsk_give_the_carrier_and_the_decision_instants_of_one_pairing() {
        assert_searched(Framing::Hdlc, Code::None);
    }

    #[test]
    fn k7_coded_flags_under_o_qpsk_give_the_carrier_and_the_decision_instants_of_one_pairing() {
        assert_searched(Framing::Hdlc, Code::ViterbiK7);
    }

    #[test]
    fn k7_coded_il2p_fill_under_o_qpsk_gives_the_carrier_and_the_decision_instants_of_one_pairing()
    {
        assert_searched(Framing::Il2p(twl2::il2p::TrailingCrc::Absent), Code::ViterbiK7);
    }

    #[test]
    fn k7_coded_il2p_fill_under_o_qpsk_at_16000_symbols_a_second_and_6_db_gives_the_carrier() {
        for seed in 1..=8 {
            let keying =
                Keying { offset_hz: 25.0, phase: 0.9, delay: 1, snr_db: Some((6.0, seed)) };
            let (error, late) = searched(
                Framing::Il2p(twl2::il2p::TrailingCrc::Absent),
                Code::ViterbiK7,
                16000.0,
                &keying,
            )
            .expect("the preamble gives the carrier and the decision instants");
            assert!(
                error.abs() < 10f32.to_radians() && late.abs() < 0.125,
                "seed {seed}: phase off by {error}, instant {late} symbols late"
            );
        }
    }

    #[test]
    fn k7_coded_flags_under_qpsk_at_three_samples_a_symbol_give_the_carrier_and_the_decision_instants()
     {
        let qpsk = crate::channel::Modulation::Psk {
            mode: Mode::Qpsk,
            symbol_rate: 16000.0,
            rrc_alpha: 0.25,
            coding: Code::ViterbiK7,
        };
        let bits = framing::preamble(Framing::Hdlc, qpsk, None);
        let sps = SAMPLE_RATE / 16000.0;
        for keying in &KEYINGS {
            let (n, burst) = measure_bits(
                &bits,
                Code::ViterbiK7,
                Mode::Qpsk,
                16000.0,
                keying.offset_hz,
                keying.phase,
                keying.delay,
            );
            let turn = TAU * keying.offset_hz / SAMPLE_RATE;
            let carrier = keying.phase + turn * (n - keying.delay - FILTER_DELAY) as f32;
            let error = burst.phase.expect("the flags give a phase") - carrier;
            let error = error - FRAC_PI_2 * (error / FRAC_PI_2).round();
            let instant = ((keying.delay + 2 * FILTER_DELAY) as f32 - n as f32).rem_euclid(sps);
            let late = burst.instant.expect("the flags give timing") - instant;
            let late = (late - sps * (late / sps).round()) / sps;
            assert!(
                error.abs() < SEARCHED_PHASE_WITHIN && late.abs() < SEARCHED_INSTANT_WITHIN,
                "{} Hz, {}: phase off by {error}, instant {late} symbols late",
                keying.offset_hz,
                keying.phase
            );
        }
    }

    #[test]
    fn an_ieee_802154_preamble_under_o_qpsk_gives_the_carrier_and_the_decision_instants_of_one_pairing()
     {
        let bits: Vec<bool> = (0..4).flat_map(|_| crate::psk::dsss::spread_byte(0x00)).collect();
        let sps = SAMPLE_RATE / 16000.0;
        for keying in &KEYINGS {
            let mut tx = Tx::new(16000.0, SAMPLE_RATE, 0.25, 65, Code::None).mode(Mode::Oqpsk);
            let mut sent = tx.modulate(&bits).to_vec();
            sent.extend_from_slice(tx.finish());
            let turn = TAU * keying.offset_hz / SAMPLE_RATE;
            let mut rrc_i = Fir::new(&rrc(0.25, 16000.0, SAMPLE_RATE, 65));
            let mut rrc_q = Fir::new(&rrc(0.25, 16000.0, SAMPLE_RATE, 65));
            let mut preamble =
                Preamble::new(sps, Mode::Oqpsk, crate::psk::dsss::SPREAD_QPSK_SYMBOLS);
            let (n, burst) = std::iter::repeat_n(Iq::default(), keying.delay)
                .chain(sent.into_iter().enumerate().map(|(n, sample)| {
                    sample * Iq::from_polar(1.0, keying.phase + turn * n as f32)
                }))
                .map(|sample| iq(rrc_i.process(sample.re), rrc_q.process(sample.im)))
                .enumerate()
                .find_map(|(n, sample)| preamble.push(sample).map(|burst| (n, burst)))
                .expect("the preamble is measured");
            let carrier = keying.phase + turn * (n - keying.delay - FILTER_DELAY) as f32;
            let q_instant = (keying.delay + 2 * FILTER_DELAY) as f32 + sps / 2.0 - n as f32;
            let shift =
                (burst.instant.expect("the preamble gives timing") - q_instant).rem_euclid(sps);
            let pairing = (shift / (sps / 2.0)).round();
            let late = (shift - sps / 2.0 * pairing) / sps;
            let error =
                burst.phase.expect("the preamble gives a phase") - carrier - FRAC_PI_2 * pairing;
            let error = error - PI * (error / PI).round();
            assert!(
                error.abs() < SEARCHED_PHASE_WITHIN && late.abs() < SEARCHED_INSTANT_WITHIN,
                "{} Hz, {}: phase off by {error}, instant {late} symbols late",
                keying.offset_hz,
                keying.phase
            );
        }
    }

    fn interpolated(period: &[Iq], age: f32) -> Iq {
        let len = period.len() as f32;
        let bin = |k: f32| -> Iq {
            period
                .iter()
                .enumerate()
                .map(|(age, &x)| x * Iq::from_polar(1.0 / len, -TAU * k * age as f32 / len))
                .sum()
        };
        (0..period.len())
            .flat_map(|k| {
                let k = k as f32;
                match (2.0 * k).total_cmp(&len) {
                    std::cmp::Ordering::Less => vec![(k, bin(k))],
                    std::cmp::Ordering::Equal => vec![(k, bin(k) * 0.5), (-k, bin(k) * 0.5)],
                    std::cmp::Ordering::Greater => vec![(k - len, bin(k))],
                }
            })
            .map(|(k, bin)| bin * Iq::from_polar(1.0, TAU * k * age / len))
            .sum()
    }

    fn bits(rails: &[(Iq, Iq)]) -> Vec<[u32; 4]> {
        rails.iter().map(|(i, q)| [i.re, i.im, q.re, q.im].map(f32::to_bits)).collect()
    }

    #[test]
    fn a_search_takes_each_rail_as_the_folded_periods_interpolant_at_its_age_bit_for_bit() {
        for (sps, symbols, stagger) in
            [(30.0, 8, 15.0), (30.0, 4, 15.0), (3.0, 16, 1.5), (3.0, 8, 0.0)]
        {
            let len = (sps * symbols as f32).round() as usize;
            let folded: Vec<Iq> =
                (0..len).map(|n| Iq::from_polar(1.0 + 0.01 * n as f32, 0.7 * n as f32)).collect();
            let search = Search::new(sps, len, stagger);
            let bins = search.bins(&folded);
            for step in 0..SEARCHED_INSTANTS {
                let q_age = sps * step as f32 / SEARCHED_INSTANTS as f32;
                let expected: Vec<(Iq, Iq)> = (0..symbols)
                    .map(|symbol| q_age + sps * symbol as f32)
                    .map(|age| (interpolated(&folded, age + stagger), interpolated(&folded, age)))
                    .collect();
                assert_eq!(
                    bits(&search.rails(&bins, step)),
                    bits(&expected),
                    "{sps} samples a symbol, {symbols} symbols, step {step}"
                );
            }
        }
    }

    fn widest_directly(rails: &[(Iq, Iq)]) -> (f32, f32) {
        (0..SEARCHED_PHASES)
            .map(|turn| PI * turn as f32 / SEARCHED_PHASES as f32)
            .map(|phase| {
                let turn = Iq::from_polar(1.0, -phase);
                let (sum, power) = rails.iter().fold((0.0, 0.0), |(sum, power), &(i, q)| {
                    let (i, q) = ((i * turn).re, (q * turn).im);
                    (sum + i.abs() + q.abs(), power + i * i + q * q)
                });
                let opening =
                    if power > 0.0 { sum * sum / (2.0 * rails.len() as f32 * power) } else { 0.0 };
                (opening, phase)
            })
            .fold(
                (0.0, 0.0),
                |widest, candidate| {
                    if candidate.0 > widest.0 { candidate } else { widest }
                },
            )
    }

    #[test]
    fn a_search_finds_each_instants_widest_opening_over_its_phases_bit_for_bit() {
        let sps = 3.0;
        let len = 24;
        let folded: Vec<Iq> =
            (0..len).map(|n| Iq::from_polar(1.0 + 0.01 * n as f32, 0.7 * n as f32)).collect();
        let search = Search::new(sps, len, sps / 2.0);
        let bins = search.bins(&folded);
        for step in 0..SEARCHED_INSTANTS {
            let rails = search.rails(&bins, step);
            let (opening, phase) = search.widest(&rails);
            let (expected_opening, expected_phase) = widest_directly(&rails);
            assert_eq!(
                (opening.to_bits(), phase.to_bits()),
                (expected_opening.to_bits(), expected_phase.to_bits()),
                "step {step}"
            );
        }
    }

    #[test]
    fn one_repeated_point_under_o_qpsk_gives_neither_phase_nor_timing() {
        let bits: Vec<bool> = std::iter::repeat_n(0x55u8, 32)
            .flat_map(|octet| (0..8).rev().map(move |bit| (octet >> bit) & 1 != 0))
            .collect();
        for symbol_rate in [1600.0, 16000.0] {
            let (_, burst) =
                measure_bits(&bits, Code::None, Mode::Oqpsk, symbol_rate, 25.0, 0.5, 7);
            assert_eq!((burst.phase, burst.instant), (None, None), "{symbol_rate}");
        }
    }
}
