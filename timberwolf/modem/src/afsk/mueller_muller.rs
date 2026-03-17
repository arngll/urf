//! Mueller & Müller timing recovery adapted for AFSK 1200.
//!
//! Operates on the correlator output (mark-space difference), not raw audio.
//! The pipeline is: audio → correlator → M&M timing recovery → NRZI decode → bits.
//!
//! Uses cubic (Catmull-Rom) interpolation for sub-sample timing estimation
//! and a PI loop filter with gentle gains suited to the 40 samples/bit ratio
//! at 48 kHz / 1200 baud.

/// PI loop filter proportional gain (gentle — 40 samples/bit).
pub(crate) const AFSK_MM_KP: f32 = 0.01;

/// PI loop filter integral gain.
pub(crate) const AFSK_MM_KI: f32 = 0.0001;

/// Number of history samples required for Catmull-Rom interpolation.
const HISTORY_LEN: usize = 4;

/// Mueller & Müller timing recovery for AFSK 1200.
///
/// Consumes correlator output samples (positive = mark, negative = space)
/// and produces bit decisions at recovered symbol timing instants.
pub(crate) struct AfskMuellerMuller {
    /// Nominal samples per symbol.
    sps: f32,
    /// Fractional sample counter. When >= threshold, a symbol is ready.
    counter: f32,
    /// Timing adjustment from the loop filter (added to sps each symbol).
    timing_adj: f32,
    /// PI loop filter integrator.
    integrator: f32,
    /// Ring buffer of the last 4 input samples for cubic interpolation.
    history: [f32; HISTORY_LEN],
    /// Write position in the history ring buffer.
    hist_pos: usize,
    /// Number of samples received (clamped to HISTORY_LEN for startup).
    samples_received: usize,
    /// Previous interpolated on-time value y[n-1].
    prev_y: f32,
    /// Previous hard decision a[n-1].
    prev_a: f32,
    /// Whether we have output at least one symbol (need prev values for TED).
    started: bool,
}

impl AfskMuellerMuller {
    /// Create a new M&M timing recovery for the given sample and baud rates.
    pub fn new(sample_rate: f32, baud_rate: f32) -> Self {
        Self {
            sps: sample_rate / baud_rate,
            counter: 0.0,
            timing_adj: 0.0,
            integrator: 0.0,
            history: [0.0; HISTORY_LEN],
            hist_pos: 0,
            samples_received: 0,
            prev_y: 0.0,
            prev_a: 0.0,
            started: false,
        }
    }

    /// Feed one correlator output sample. Returns `Some(bit)` when a symbol
    /// timing instant is reached.
    pub fn push_sample(&mut self, sample: f32) -> Option<bool> {
        // Store sample in ring buffer.
        self.history[self.hist_pos] = sample;
        self.hist_pos = (self.hist_pos + 1) % HISTORY_LEN;
        self.samples_received = self.samples_received.saturating_add(1);

        self.counter += 1.0;

        let threshold = self.sps + self.timing_adj;
        if self.counter < threshold {
            return None;
        }

        // Compute fractional position for interpolation.
        let overshoot = self.counter - threshold;
        let frac = 1.0 - overshoot; // 0..1, where 1 = at current sample

        // Interpolate at the estimated optimal timing instant.
        let y = self.interpolate(frac);

        self.counter = overshoot;

        // Hard decision.
        let a = if y >= 0.0 { 1.0_f32 } else { -1.0 };
        let bit = y >= 0.0;

        if self.started {
            // M&M timing error detector: e[n] = a[n-1]*y[n] - a[n]*y[n-1].
            let error = self.prev_a * y - a * self.prev_y;

            // PI loop filter.
            self.integrator += AFSK_MM_KI * error;
            self.timing_adj = (AFSK_MM_KP * error + self.integrator).clamp(-0.5, 0.5);
        }

        self.prev_y = y;
        self.prev_a = a;
        self.started = true;

        Some(bit)
    }

    /// Catmull-Rom (cubic) interpolation using the last 4 samples.
    ///
    /// `frac` is 0.0..1.0, the fractional position between the second and
    /// third sample in the 4-point window.  Falls back to linear interpolation
    /// until 4 samples are available.
    fn interpolate(&self, frac: f32) -> f32 {
        if self.samples_received < HISTORY_LEN {
            // Not enough history — fall back to linear interpolation between
            // the two most recent samples.
            let idx1 = (self.hist_pos + HISTORY_LEN - 2) % HISTORY_LEN;
            let idx0 = (self.hist_pos + HISTORY_LEN - 1) % HISTORY_LEN;
            let s0 = self.history[idx1];
            let s1 = self.history[idx0];
            return s0 + frac * (s1 - s0);
        }

        // Four samples: p0, p1, p2, p3 in chronological order.
        // hist_pos points to the next write slot, so the most recent sample
        // is at hist_pos - 1, and the oldest of our 4 is at hist_pos.
        let p0 = self.history[self.hist_pos % HISTORY_LEN];
        let p1 = self.history[(self.hist_pos + 1) % HISTORY_LEN];
        let p2 = self.history[(self.hist_pos + 2) % HISTORY_LEN];
        let p3 = self.history[(self.hist_pos + 3) % HISTORY_LEN];

        // Catmull-Rom spline: interpolate between p1 and p2 at position `frac`.
        let t = frac;
        let t2 = t * t;
        let t3 = t2 * t;

        0.5 * ((2.0 * p1)
            + (-p0 + p2) * t
            + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
            + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovers_clean_square_wave() {
        let sample_rate = 48000.0;
        let baud_rate = 1200.0;
        let samples_per_bit = (sample_rate / baud_rate) as usize;
        let mut mm = AfskMuellerMuller::new(sample_rate, baud_rate);

        let num_bits = 50;
        let mut samples = Vec::new();
        for bit_idx in 0..num_bits {
            let val = if bit_idx % 2 == 0 { 1.0_f32 } else { -1.0 };
            for _ in 0..samples_per_bit {
                samples.push(val);
            }
        }

        let mut bits = Vec::new();
        for &s in &samples {
            if let Some(bit) = mm.push_sample(s) {
                bits.push(bit);
            }
        }

        let diff = (bits.len() as i32 - num_bits as i32).unsigned_abs();
        assert!(diff <= 3, "Expected ~{num_bits} bits, got {}", bits.len());

        // After lock, should be mostly alternating.
        if bits.len() > 10 {
            let stable = &bits[5..];
            let transitions: usize = stable.windows(2).filter(|w| w[0] != w[1]).count();
            let ratio = transitions as f32 / (stable.len() - 1) as f32;
            assert!(
                ratio > 0.75,
                "Expected alternating after lock, got ratio {ratio}"
            );
        }
    }

    #[test]
    fn recovers_with_phase_offset() {
        let sample_rate = 48000.0;
        let baud_rate = 1200.0;
        let samples_per_bit = (sample_rate / baud_rate) as usize;
        let mut mm = AfskMuellerMuller::new(sample_rate, baud_rate);

        let num_bits = 60;
        let offset = 15; // start 15 samples into the first bit (larger for 40 sps)
        let mut samples = vec![1.0f32; offset];
        for bit_idx in 0..num_bits {
            let val = if bit_idx % 2 == 0 { 1.0_f32 } else { -1.0 };
            for _ in 0..samples_per_bit {
                samples.push(val);
            }
        }

        let mut bits = Vec::new();
        for &s in &samples {
            if let Some(bit) = mm.push_sample(s) {
                bits.push(bit);
            }
        }

        let diff = (bits.len() as i32 - num_bits as i32).unsigned_abs();
        assert!(diff <= 5, "Expected ~{num_bits} bits, got {}", bits.len());
    }
}
