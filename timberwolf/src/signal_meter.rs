//! Signal level measurement for telemetry.
//!
//! Estimates signal RMS, noise floor, and channel occupancy from raw
//! audio samples.  Runs in the processing loop alongside (not inside)
//! the demodulator.

/// Signal level meter.
///
/// Computes a running RMS envelope with separate signal and noise
/// tracking.  The noise floor is estimated as the slow minimum of the
/// envelope; anything significantly above it counts as "signal present"
/// for occupancy measurement.
pub struct SignalMeter {
    /// Smoothed RMS envelope (fast attack, slow release).
    envelope: f64,
    /// Noise floor estimate (very slow follower of envelope minimum).
    noise_floor: f64,
    /// Occupancy: running fraction of samples with signal present.
    /// Exponentially weighted.
    occupancy: f64,
    /// Attack coefficient for envelope.
    attack: f64,
    /// Release coefficient for envelope.
    release: f64,
    /// Noise floor tracking coefficient (very slow).
    noise_alpha: f64,
    /// Threshold above noise floor to declare "signal present" (linear ratio).
    squelch_ratio: f64,
}

/// Signal meter snapshot for telemetry.
#[derive(Debug, Clone, Copy)]
pub struct SignalSnapshot {
    pub signal_rms: f64,
    pub noise_rms: f64,
    pub occupancy: f64,
}

impl SignalMeter {
    /// Create a signal meter for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate as f64;
        Self {
            envelope: 0.0,
            noise_floor: 0.0, // start at zero, rises to ambient
            occupancy: 0.0,
            // Attack: ~1ms, release: ~50ms.
            attack: 1.0 / (0.001 * sr),
            release: 1.0 / (0.05 * sr),
            // Noise floor: ~500ms time constant.
            noise_alpha: 1.0 / (0.5 * sr),
            // Signal present when envelope > 6x noise floor.
            squelch_ratio: 6.0,
        }
    }

    /// Process a chunk of audio samples.
    pub fn process(&mut self, samples: &[f32]) {
        for &s in samples {
            let abs = (s as f64).abs();

            // Envelope follower.
            let coeff = if abs > self.envelope {
                self.attack
            } else {
                self.release
            };
            self.envelope += coeff * (abs - self.envelope);

            // Noise floor: track minimum of envelope (slow descent only).
            if self.envelope < self.noise_floor {
                self.noise_floor += self.noise_alpha * (self.envelope - self.noise_floor);
            } else {
                // Very slowly let noise floor rise if envelope stays above it
                // (prevents noise floor from getting stuck at zero).
                self.noise_floor += (self.noise_alpha * 0.01) * (self.envelope - self.noise_floor);
            }

            // Occupancy: is signal present?
            // Use a minimum noise floor to avoid division-by-zero-ish thresholds.
            let effective_noise = self.noise_floor.max(1e-6);
            let threshold = effective_noise * self.squelch_ratio;
            let signal_present = if self.envelope > threshold { 1.0 } else { 0.0 };
            // Exponential moving average with ~250ms time constant.
            let occ_alpha = self.noise_alpha * 2.0;
            self.occupancy += occ_alpha * (signal_present - self.occupancy);
        }
    }

    /// Take a snapshot of current signal conditions.
    pub fn snapshot(&self) -> SignalSnapshot {
        SignalSnapshot {
            signal_rms: self.envelope,
            noise_rms: self.noise_floor,
            occupancy: self.occupancy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn tone(freq: f32, amplitude: f32, sample_rate: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| amplitude * (2.0 * PI * freq * i as f32 / sample_rate).sin())
            .collect()
    }

    #[test]
    fn tracks_signal_level() {
        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);

        // Feed a 1kHz tone at amplitude 0.5 for 1 second.
        let samples = tone(1000.0, 0.5, sr, 48000);
        meter.process(&samples);

        let snap = meter.snapshot();
        // Envelope should be near 0.5 (peak) — not exact RMS, but envelope tracks peak-ish.
        assert!(
            snap.signal_rms > 0.2 && snap.signal_rms < 0.8,
            "signal_rms={}",
            snap.signal_rms
        );
    }

    #[test]
    fn noise_floor_settles_low_for_silence() {
        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);

        // Feed silence for 3 seconds.
        let silence = vec![0.0f32; 48000 * 3];
        meter.process(&silence);

        let snap = meter.snapshot();
        assert!(
            snap.noise_rms < 0.01,
            "noise should be near zero for silence, got {}",
            snap.noise_rms
        );
    }

    #[test]
    fn occupancy_high_for_continuous_signal() {
        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);

        // First settle the noise floor with silence.
        meter.process(&vec![0.001f32; 48000 * 2]);

        // Then feed continuous signal for 5 seconds.
        let signal = tone(1000.0, 0.5, sr, 48000 * 5);
        meter.process(&signal);

        let snap = meter.snapshot();
        assert!(
            snap.occupancy > 0.5,
            "occupancy should be high for continuous signal, got {}",
            snap.occupancy
        );
    }

    #[test]
    fn occupancy_low_for_silence() {
        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);

        // Feed silence for 5 seconds.
        let silence = vec![0.0f32; 48000 * 5];
        meter.process(&silence);

        let snap = meter.snapshot();
        assert!(
            snap.occupancy < 0.1,
            "occupancy should be low for silence, got {}",
            snap.occupancy
        );
    }

    #[test]
    fn snr_reasonable() {
        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);

        // Settle noise floor with low-level noise.
        let noise: Vec<f32> = (0..48000 * 2)
            .map(|i| 0.001 * ((i * 7) as f32).sin())
            .collect();
        meter.process(&noise);

        // Feed strong signal.
        let signal = tone(1000.0, 0.5, sr, 48000);
        meter.process(&signal);

        let snap = meter.snapshot();
        if snap.noise_rms > 0.0 {
            let snr = 20.0 * (snap.signal_rms / snap.noise_rms).log10();
            assert!(snr > 10.0, "SNR should be reasonable, got {} dB", snr);
        }
    }
}
