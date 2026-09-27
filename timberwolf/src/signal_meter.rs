//! Signal level measurement for telemetry.
//!
//! Estimates signal RMS, noise floor, and channel occupancy from raw
//! audio samples.  Runs in the processing loop alongside (not inside)
//! the demodulator.

/// How long the meter measures the ambient level from a cold start
/// before it judges any signal against it, in seconds.
const SETTLE_SECONDS: f64 = 0.1;

/// How long another station's signal may hold the channel busy before
/// the noise floor starts to rise under it, in seconds: longer than
/// any packet burst, so only a lasting change in the receiver's noise
/// is taken for the ambient level.
const BUSY_LIMIT_SECONDS: f64 = 60.0;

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
    /// Precomputed: noise floor rise coefficient (`noise_alpha * 0.01`).
    noise_rise_alpha: f64,
    /// Precomputed: occupancy EWA coefficient (`noise_alpha * 2.0`).
    occ_alpha: f64,
    /// Samples left in which the noise floor follows the envelope
    /// outright, from a cold start: the ambient level, measured first.
    settling: usize,
    /// Consecutive samples with signal present.
    busy: usize,
    /// Consecutive busy samples after which the noise floor may rise
    /// under the signal again.
    busy_limit: usize,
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
        let noise_alpha = 1.0 / (0.5 * sr);
        Self {
            envelope: 0.0,
            noise_floor: 0.0, // start at zero, rises to ambient
            occupancy: 0.0,
            attack: 1.0 / (0.001 * sr),
            release: 1.0 / (0.01 * sr),
            noise_alpha,
            squelch_ratio: 6.0,
            // Precomputed constants derived from noise_alpha.
            noise_rise_alpha: noise_alpha * 0.01,
            occ_alpha: noise_alpha * 2.0,
            settling: (SETTLE_SECONDS * sr) as usize,
            busy: 0,
            busy_limit: (BUSY_LIMIT_SECONDS * sr) as usize,
        }
    }

    /// Process a chunk of audio samples.
    #[cfg(test)]
    pub fn process(&mut self, samples: &[f32]) {
        self.process_with_dcd(samples, None);
    }

    /// Process audio and optionally drive a DCD tracker.
    ///
    /// Returns the first DCD edge in this chunk, if any.
    pub fn process_with_dcd(
        &mut self,
        samples: &[f32],
        mut dcd: Option<&mut crate::dcd::DcdTracker>,
    ) -> Option<bool> {
        let mut first_edge: Option<bool> = None;

        for &s in samples {
            let abs = (s as f64).abs();

            let coeff = if abs > self.envelope {
                self.attack
            } else {
                self.release
            };
            self.envelope += coeff * (abs - self.envelope);

            let threshold = self.noise_floor.max(1e-6) * self.squelch_ratio;
            let signal_present = self.settling == 0 && self.envelope > threshold;
            self.busy = if signal_present { self.busy + 1 } else { 0 };
            self.follow_noise();

            self.occupancy +=
                self.occ_alpha * (if signal_present { 1.0 } else { 0.0 } - self.occupancy);

            if let Some(ref mut tracker) = dcd
                && let Some(edge) = tracker.update(signal_present)
                && first_edge.is_none()
            {
                first_edge = Some(edge);
            }
        }

        first_edge
    }

    /// Move the noise floor after one sample: it follows the envelope
    /// outright while settling from a cold start, falls toward it
    /// quickly, and rises toward it slowly, but not under another
    /// station's signal until that has lasted `busy_limit` samples, the
    /// longest a channel is taken to be busy rather than a noisier
    /// receiver.
    fn follow_noise(&mut self) {
        if self.settling > 0 {
            self.settling -= 1;
            self.noise_floor = self.envelope;
        } else if self.envelope < self.noise_floor {
            self.noise_floor += self.noise_alpha * (self.envelope - self.noise_floor);
        } else if self.busy == 0 || self.busy > self.busy_limit {
            self.noise_floor += self.noise_rise_alpha * (self.envelope - self.noise_floor);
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
    fn dcd_asserts_on_tone_onset() {
        use crate::dcd::DcdTracker;

        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);
        let mut dcd = DcdTracker::new(50.0, sr); // 50ms hold

        // Settle with silence — envelope stays near 0, below the 1e-6
        // minimum noise floor, so squelch stays closed.
        let silence = vec![0.0f32; 48000 * 2];
        meter.process_with_dcd(&silence, Some(&mut dcd));

        assert!(!dcd.is_active(), "DCD should be idle after silence");

        // 100ms tone burst — should assert DCD.
        let burst = tone(1000.0, 0.5, sr, (sr * 0.1) as usize);
        let edge = meter.process_with_dcd(&burst, Some(&mut dcd));

        assert_eq!(edge, Some(true), "DCD should assert on tone onset");
        assert!(dcd.is_active());
    }

    #[test]
    fn dcd_deasserts_after_tone_offset() {
        use crate::dcd::DcdTracker;

        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);
        let mut dcd = DcdTracker::new(50.0, sr); // 2400 samples hold

        // Settle with silence.
        let silence = vec![0.0f32; 48000 * 2];
        meter.process_with_dcd(&silence, Some(&mut dcd));

        // 1s sustained tone.
        let signal = tone(1000.0, 0.5, sr, 48000);
        meter.process_with_dcd(&signal, Some(&mut dcd));
        assert!(dcd.is_active());

        // Silence — must feed enough to expire hold.
        // 50ms hold = 2400 samples. Feed 200ms to be safe.
        let silence = vec![0.0f32; (sr * 0.2) as usize];
        let edge = meter.process_with_dcd(&silence, Some(&mut dcd));

        assert_eq!(edge, Some(false), "DCD should deassert after silence");
        assert!(!dcd.is_active());
    }

    #[test]
    fn dcd_holds_through_brief_dropout() {
        use crate::dcd::DcdTracker;

        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);
        let mut dcd = DcdTracker::new(50.0, sr);

        // Settle with silence.
        let silence = vec![0.0f32; 48000 * 2];
        meter.process_with_dcd(&silence, Some(&mut dcd));
        let signal = tone(1000.0, 0.5, sr, 48000);
        meter.process_with_dcd(&signal, Some(&mut dcd));
        assert!(dcd.is_active());

        // 10ms silence gap (< 50ms hold) — DCD should stay active.
        let gap = vec![0.0f32; (sr * 0.01) as usize];
        let edge = meter.process_with_dcd(&gap, Some(&mut dcd));
        assert_eq!(edge, None, "DCD should hold through brief gap");
        assert!(dcd.is_active());

        // Signal returns.
        let signal2 = tone(1000.0, 0.5, sr, 48000);
        meter.process_with_dcd(&signal2, Some(&mut dcd));
        assert!(dcd.is_active());
    }

    /// Seeded white noise of peak amplitude `amplitude`: energy across
    /// the band that no demodulator decodes.
    fn noise(seed: u64, amplitude: f32, n: usize) -> Vec<f32> {
        let mut state = seed;
        (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                amplitude * ((state >> 40) as f32 / (1u64 << 23) as f32 - 1.0)
            })
            .collect()
    }

    /// The DCD state at the end of each 1024-sample chunk of `samples`.
    fn busy_by_chunk(
        meter: &mut SignalMeter,
        dcd: &mut crate::dcd::DcdTracker,
        samples: &[f32],
    ) -> Vec<bool> {
        samples
            .chunks(1024)
            .map(|chunk| {
                meter.process_with_dcd(chunk, Some(&mut *dcd));
                dcd.is_active()
            })
            .collect()
    }

    #[test]
    fn a_signal_that_does_not_decode_holds_the_channel_busy_until_it_stops() {
        use crate::dcd::DcdTracker;

        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);
        let mut dcd = DcdTracker::new(50.0, sr);
        let ambient = |seed, seconds: f32| noise(seed, 0.002, (sr * seconds) as usize);

        let settled = busy_by_chunk(&mut meter, &mut dcd, &ambient(1, 5.0));
        assert_eq!(
            settled.last(),
            Some(&false),
            "the ambient noise is not a busy channel"
        );

        let busy = busy_by_chunk(&mut meter, &mut dcd, &noise(2, 0.2, (sr * 30.0) as usize));
        let idle_at = busy.iter().position(|&active| !active);
        assert_eq!(
            idle_at, None,
            "30 s of another station's signal is busy throughout"
        );

        let after = busy_by_chunk(&mut meter, &mut dcd, &ambient(3, 1.0));
        let released_at = after
            .iter()
            .position(|&active| !active)
            .map(|chunk| chunk * 1024);
        assert!(
            released_at.is_some_and(|sample| sample <= (sr * 0.25) as usize),
            "the channel is released within 250 ms of the signal stopping: {released_at:?}"
        );
    }

    #[test]
    fn ambient_noise_is_not_busy_from_a_cold_start() {
        use crate::dcd::DcdTracker;

        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);
        let mut dcd = DcdTracker::new(50.0, sr);
        let busy = busy_by_chunk(&mut meter, &mut dcd, &noise(4, 0.002, (sr * 2.0) as usize));
        let idle_from = busy
            .iter()
            .rposition(|&active| active)
            .map_or(0, |chunk| (chunk + 1) * 1024);
        assert!(
            idle_from <= (sr * 0.25) as usize,
            "ambient noise holds the channel busy for the first {idle_from} samples"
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
