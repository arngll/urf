//! Gardner timing error detector (TED) for PSK symbol timing recovery.
//!
//! The Gardner TED operates on complex samples and estimates the timing
//! error from the midpoint between symbols:
//!
//!   e = Re((y[n] - y[n-1]) * conj(y_mid))
//!
//! where y_mid is the sample at the midpoint between decision instants.
//! This works for both QPSK and O-QPSK — the Q offset is handled by
//! the caller sampling I and Q at different instants.

use crate::iq::Iq;

/// Gardner TED with interpolating symbol timing recovery.
///
/// Operates at the sample rate, uses a PI loop filter to track
/// symbol timing, and outputs one complex sample per symbol period
/// at the optimal decision instant.
pub struct GardnerTed {
    /// Samples per symbol (fractional).
    sps: f32,
    period_correction: f32,
    /// PI loop filter: proportional gain.
    kp: f32,
    /// PI loop filter: integral gain.
    ki: f32,
    /// Integrator state.
    integrator: f32,
    /// Previous symbol sample (for Gardner error computation).
    prev_symbol: Iq,
    /// Midpoint sample (between prev_symbol and current).
    midpoint: Iq,
    /// Previous input sample (for linear interpolation).
    prev_sample: Iq,
    /// Sample counter within current symbol period.
    counter: f32,
    /// Whether we've seen the midpoint this symbol period.
    have_midpoint: bool,
}

impl GardnerTed {
    /// Create a Gardner TED for the given samples-per-symbol ratio.
    ///
    /// `loop_bw` is the normalized loop bandwidth (typically 0.01–0.04).
    pub fn new(samples_per_symbol: f32, loop_bw: f32) -> Self {
        let damping = std::f32::consts::FRAC_1_SQRT_2;
        let denom = 1.0 + 2.0 * damping * loop_bw + loop_bw * loop_bw;
        let kp = samples_per_symbol * 4.0 * damping * loop_bw / denom;
        let ki = samples_per_symbol * 4.0 * loop_bw * loop_bw / denom;

        Self {
            sps: samples_per_symbol,
            period_correction: 0.0,
            kp,
            ki,
            integrator: 0.0,
            prev_symbol: Iq::default(),
            midpoint: Iq::default(),
            prev_sample: Iq::default(),
            counter: 0.0,
            have_midpoint: false,
        }
    }

    /// Push one input sample.  Returns `Some(symbol)` at decision instants.
    pub fn push(&mut self, sample: Iq) -> Option<Iq> {
        self.counter += 1.0;
        let period = self.sps + self.period_correction;
        let half_sps = period / 2.0;

        let mut result = None;

        // Check if we've crossed the midpoint.
        if !self.have_midpoint && self.counter >= half_sps {
            // Linear interpolation at the midpoint.
            let frac = half_sps - (self.counter - 1.0);
            self.midpoint = lerp_iq(self.prev_sample, sample, frac);
            self.have_midpoint = true;
        }

        // Check if we've crossed the symbol boundary.
        if self.counter >= period {
            // Linear interpolation at the decision instant.
            let frac = period - (self.counter - 1.0);
            let symbol = lerp_iq(self.prev_sample, sample, frac);

            // Gardner timing error.
            if self.have_midpoint {
                let error = gardner_error(self.prev_symbol, symbol, self.midpoint);
                // PI loop filter.
                self.integrator -= self.ki * error;
                self.integrator = self.integrator.clamp(-self.sps / 4.0, self.sps / 4.0);
                self.period_correction = -self.kp * error + self.integrator;
            }

            self.prev_symbol = symbol;
            self.have_midpoint = false;
            self.counter -= period;
            result = Some(symbol);
        }

        self.prev_sample = sample;
        result
    }
}

/// Gardner timing error: Re((y_curr - y_prev) * conj(y_mid)).
fn gardner_error(prev: Iq, curr: Iq, mid: Iq) -> f32 {
    ((curr - prev) * mid.conj()).re
}

/// Linear interpolation between two complex samples.
fn lerp_iq(a: Iq, b: Iq, t: f32) -> Iq {
    a * (1.0 - t) + b * t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iq::iq;

    /// Generate a QPSK signal at the given samples-per-symbol with RRC-like shaping.
    fn generate_qpsk_signal(symbols: &[Iq], sps: f32, num_samples: usize) -> Vec<Iq> {
        let mut output = vec![Iq::default(); num_samples];

        // Simple rectangular pulse shaping (for testing — real system uses RRC).
        let sps_int = sps.round() as usize;
        for (i, &sym) in symbols.iter().enumerate() {
            let start = i * sps_int;
            for j in 0..sps_int {
                if start + j < num_samples {
                    output[start + j] = sym;
                }
            }
        }

        output
    }

    #[test]
    fn recovers_symbol_timing() {
        let sps = 8.0;
        let s = std::f32::consts::FRAC_1_SQRT_2;

        // Known symbol sequence.
        let symbols: Vec<Iq> = [0b00, 0b01, 0b11, 0b10, 0b00, 0b11, 0b01, 0b10]
            .iter()
            .cycle()
            .take(100)
            .map(|&sym| {
                let i = if sym & 0b10 == 0 { s } else { -s };
                let q = if sym & 0b01 == 0 { s } else { -s };
                iq(i, q)
            })
            .collect();

        let signal = generate_qpsk_signal(&symbols, sps, symbols.len() * sps as usize);

        let mut ted = GardnerTed::new(sps, 0.03);
        let mut recovered = Vec::new();
        for &sample in &signal {
            if let Some(sym) = ted.push(sample) {
                recovered.push(sym);
            }
        }

        // Should recover roughly one symbol per input symbol.
        let expected = symbols.len();
        assert!(
            recovered.len() > expected / 2,
            "too few symbols recovered: {} (expected ~{})",
            recovered.len(),
            expected
        );

        // Verify the TED runs and produces symbols at roughly the right rate.
        assert!(
            recovered.len() > 20,
            "should produce symbols after convergence, got {}",
            recovered.len()
        );
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::framing::{self, Framing};
    use crate::iq::iq;
    use crate::psk::constellation::{Constellation, demap};
    use crate::strategy::{self, Clock, locked};

    /// The roll-off of the PSK pulse, the demodulator's default RRC
    /// filters together.
    const ROLLOFF: f64 = 0.25;
    /// Samples a symbol at 1600 symbols a second and 48 kHz.
    const SAMPLES_PER_SYMBOL: f32 = 30.0;
    /// The symbols of HDLC's 32-flag preamble at two bits a symbol: the
    /// loop must be locked by the time it ends.
    const LOCK: usize = 128;
    /// The largest rate error the loop holds, as a fraction of the symbol rate.
    const RATE_ERROR: f64 = 0.001;

    /// The symbols of `bits`, two a symbol, the first the I bit.
    fn symbols(bits: &[bool]) -> Vec<u8> {
        bits.as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u8::from(pair[0]) << 1 | u8::from(pair[1]))
            .collect()
    }

    /// The loop's decisions on `symbols` sent QPSK from `phase` of a
    /// symbol before its decision instant, `rate_error` fast.
    fn recover(symbols: &[u8], phase: f64, rate_error: f64) -> Vec<u8> {
        let clock = Clock {
            samples_per_symbol: f64::from(SAMPLES_PER_SYMBOL),
            phase,
            rate_error,
        };
        let points: Vec<Iq> = symbols
            .iter()
            .map(|&s| Constellation::Qpsk.map(s))
            .collect();
        let i: Vec<f32> = points.iter().map(|p| p.re).collect();
        let q: Vec<f32> = points.iter().map(|p| p.im).collect();
        let mut ted = GardnerTed::new(SAMPLES_PER_SYMBOL, crate::psk::GARDNER_BANDWIDTH);
        clock
            .raised_cosine(&i, ROLLOFF)
            .into_iter()
            .zip(clock.raised_cosine(&q, ROLLOFF))
            .filter_map(|(i, q)| ted.push(iq(i, q)))
            .map(|symbol| demap(Constellation::Qpsk, symbol).bits)
            .collect()
    }

    /// HDLC's 32 flags, then `data`.
    fn burst(data: &[bool]) -> Vec<u8> {
        let mut bits = framing::preamble(Framing::Hdlc, 3200.0, None);
        bits.extend_from_slice(data);
        symbols(&bits)
    }

    #[test]
    fn the_loop_locks_within_the_preamble_from_the_half_symbol_point() {
        let data: Vec<bool> = (0..600).map(|i| (i * 7 + 3) % 11 < 5).collect();
        let sent = burst(&data);
        assert_eq!(locked(&recover(&sent, 0.5, 0.0), &sent, LOCK), Ok(()));
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_loop_locks_within_the_preamble_from_any_phase(
            phase in 0.0f64..1.0,
            rate_error in -RATE_ERROR..=RATE_ERROR,
            data in prop::collection::vec(any::<bool>(), 600),
        ) {
            let sent = burst(&data);
            prop_assert_eq!(locked(&recover(&sent, phase, rate_error), &sent, LOCK), Ok(()));
        }
    }
}
