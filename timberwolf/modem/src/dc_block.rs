//! DC-blocking filter and AGC.
//!
//! Shared between AFSK and G3RUH demodulators. The DC blocker removes
//! receiver DC offset. The AGC normalizes signal level so the slicer
//! threshold stays effective across varying signal strengths.

/// First-order DC-blocking highpass filter.
///
/// `y[n] = x[n] - x[n-1] + alpha * y[n-1]`
///
/// Alpha close to 1.0 gives a very low cutoff (slow DC removal).
/// 0.998 at 48kHz → ~3 Hz cutoff.
pub(crate) struct DcBlocker {
    alpha: f32,
    prev_input: f32,
    prev_output: f32,
}

impl DcBlocker {
    pub fn new(alpha: f32) -> Self {
        Self {
            alpha,
            prev_input: 0.0,
            prev_output: 0.0,
        }
    }

    pub fn process(&mut self, sample: f32) -> f32 {
        let output = sample - self.prev_input + self.alpha * self.prev_output;
        self.prev_input = sample;
        self.prev_output = output;
        output
    }
}

/// Simple AGC (automatic gain control).
///
/// Tracks the signal envelope with a slow attack/fast release IIR and
/// normalizes the signal to a target level. Prevents the slicer from
/// being fooled by varying signal amplitudes.
pub(crate) struct Agc {
    /// Target RMS level.
    target: f32,
    /// Envelope tracker (slow IIR of absolute value).
    envelope: f32,
    /// Attack coefficient (how fast envelope rises).
    attack: f32,
    /// Release coefficient (how fast envelope falls).
    release: f32,
}

impl Agc {
    /// Create an AGC with the given target level and time constants.
    ///
    /// `attack_samples` and `release_samples` are the approximate time
    /// constants in samples. Typical: attack=100, release=1000 for AFSK
    /// at 48kHz.
    pub fn new(target: f32, attack_samples: f32, release_samples: f32) -> Self {
        Self {
            target,
            envelope: target, // start at target to avoid initial spike
            attack: 1.0 / attack_samples,
            release: 1.0 / release_samples,
        }
    }

    pub fn process(&mut self, sample: f32) -> f32 {
        let abs_val = sample.abs();
        let coeff = if abs_val > self.envelope {
            self.attack
        } else {
            self.release
        };
        self.envelope += coeff * (abs_val - self.envelope);

        // Normalize.
        if self.envelope > 1e-6 {
            sample * (self.target / self.envelope)
        } else {
            sample
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn dc_blocker_removes_dc() {
        let mut dc = DcBlocker::new(0.998);

        // Feed DC + sine. After settling, the output should have no DC.
        let dc_offset = 0.5;
        let mut sum = 0.0_f32;
        let mut count = 0;
        for i in 0..10000 {
            let input = dc_offset + (2.0 * PI * 1000.0 * i as f32 / 48000.0).sin();
            let output = dc.process(input);
            if i > 5000 {
                sum += output;
                count += 1;
            }
        }
        let avg = sum / count as f32;
        assert!(
            avg.abs() < 0.05,
            "DC blocker should remove DC offset, avg={avg}"
        );
    }

    #[test]
    fn dc_blocker_passes_signal() {
        let mut dc = DcBlocker::new(0.998);
        let freq = 1200.0;
        let mut rms_in = 0.0_f32;
        let mut rms_out = 0.0_f32;

        for i in 0..10000 {
            let input = (2.0 * PI * freq * i as f32 / 48000.0).sin();
            let output = dc.process(input);
            if i > 2000 {
                rms_in += input * input;
                rms_out += output * output;
            }
        }

        let ratio = (rms_out / rms_in).sqrt();
        assert!(
            ratio > 0.95,
            "DC blocker should pass 1200 Hz with near-unity gain, ratio={ratio}"
        );
    }

    #[test]
    fn agc_normalizes_level() {
        let mut agc = Agc::new(0.5, 100.0, 1000.0);

        // Feed a quiet signal.
        for i in 0..5000 {
            let input = 0.1 * (2.0 * PI * 1000.0 * i as f32 / 48000.0).sin();
            agc.process(input);
        }

        // After settling, output should be near target level.
        let mut peak = 0.0_f32;
        for i in 5000..6000 {
            let input = 0.1 * (2.0 * PI * 1000.0 * i as f32 / 48000.0).sin();
            let output = agc.process(input);
            peak = peak.max(output.abs());
        }

        assert!(
            (peak - 0.5).abs() < 0.15,
            "AGC should normalize to target 0.5, got peak={peak}"
        );
    }
}
