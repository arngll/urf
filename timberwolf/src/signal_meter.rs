//! Signal level measurement for telemetry.
//!
//! Estimates signal RMS, noise floor, and channel occupancy from raw
//! audio samples.  Runs in the processing loop alongside (not inside)
//! the demodulator.

use twmodem::filter::Envelope;

/// How long the meter measures the ambient level after a cold start before
/// it judges whether a signal is present, in seconds.
const SETTLE_SECONDS: f64 = 0.1;

/// How long a signal may be present before the noise floor starts to rise
/// under it, in seconds.  This is longer than any packet burst, so that
/// only a lasting change in the receiver's noise is treated as the ambient
/// level.
const BUSY_LIMIT_SECONDS: f64 = 60.0;

/// Signal level meter.
///
/// Tracks the envelope of the signal's magnitude and a separate estimate of
/// the noise floor.  The noise floor is a slow minimum of the envelope, and
/// anything significantly above it counts as "signal present" when
/// measuring occupancy.
pub struct SignalMeter {
    /// Smoothed envelope of the signal's magnitude (fast attack, slow
    /// release).
    envelope: Envelope<f64>,
    /// Noise floor estimate, which follows the envelope's minimum very
    /// slowly.
    noise_floor: f64,
    /// Occupancy: an exponentially weighted average of the fraction of
    /// samples with a signal present.
    occupancy: f64,
    /// Noise floor tracking coefficient (very slow).
    noise_alpha: f64,
    /// Threshold above noise floor to declare "signal present" (linear ratio).
    squelch_ratio: f64,
    /// Precomputed: noise floor rise coefficient (`noise_alpha * 0.01`).
    noise_rise_alpha: f64,
    /// Precomputed: occupancy EWA coefficient (`noise_alpha * 2.0`).
    occ_alpha: f64,
    /// The number of samples left in the settling period after a cold
    /// start.  During that period the noise floor is set to the envelope,
    /// to measure the ambient level.
    settling: usize,
    /// The number of consecutive samples with a signal present.
    busy: usize,
    /// The number of consecutive busy samples after which the noise floor
    /// may rise again, even though a signal is present.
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
        let sr = f64::from(sample_rate);
        let noise_alpha = 1.0 / (0.5 * sr);
        Self {
            envelope: Envelope {
                attack: 1.0 / (0.001 * sr),
                release: 1.0 / (0.01 * sr),
                level: 0.0,
            },
            noise_floor: 0.0,
            occupancy: 0.0,
            noise_alpha,
            squelch_ratio: 6.0,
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
        self.process_with_dcd(samples, false, None);
    }

    /// Process audio and optionally drive a DCD tracker.
    ///
    /// Returns the DCD edges in this chunk, in order.
    pub fn process_with_dcd(
        &mut self,
        samples: &[f32],
        data_detected: bool,
        mut dcd: Option<&mut crate::dcd::DcdTracker>,
    ) -> Vec<bool> {
        let mut edges = Vec::new();
        let muted = dcd.as_ref().is_some_and(|tracker| tracker.is_muted());

        for &s in samples {
            let level = self.envelope.push(f64::from(s));

            let threshold = self.noise_floor.max(1e-6) * self.squelch_ratio;
            let settled = self.settling == 0;
            let signal_present = settled && level > threshold;
            self.busy = if signal_present { self.busy + 1 } else { 0 };
            if !muted && !data_detected {
                self.follow_noise();
            }

            let heard = signal_present || data_detected;
            self.occupancy += self.occ_alpha * (if heard { 1.0 } else { 0.0 } - self.occupancy);

            if let Some(ref mut tracker) = dcd
                && let Some(edge) = if settled { tracker.update(heard) } else { tracker.deafen() }
            {
                edges.push(edge);
            }
        }

        edges
    }

    /// Updates the noise floor after one sample.
    ///
    /// During the settling period after a cold start, the noise floor
    /// equals the envelope.  After that it falls toward the envelope
    /// quickly and rises toward it slowly.  It does not rise while a signal
    /// is present, until the signal has lasted for more than `busy_limit`
    /// samples.  A signal that lasts longer than that is taken to be a
    /// noisier receiver and not a busy channel.
    fn follow_noise(&mut self) {
        if self.settling > 0 {
            self.settling -= 1;
            self.noise_floor = self.envelope.level;
        } else if self.envelope.level < self.noise_floor {
            self.noise_floor += self.noise_alpha * (self.envelope.level - self.noise_floor);
        } else if self.busy == 0 || self.busy > self.busy_limit {
            self.noise_floor += self.noise_rise_alpha * (self.envelope.level - self.noise_floor);
        }
    }

    /// Take a snapshot of current signal conditions.
    pub fn snapshot(&self) -> SignalSnapshot {
        SignalSnapshot {
            signal_rms: self.envelope.level,
            noise_rms: self.noise_floor,
            occupancy: self.occupancy,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn tone(freq: f32, amplitude: f32, sample_rate: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| amplitude * (2.0 * PI * freq * i as f32 / sample_rate).sin()).collect()
    }

    #[test]
    fn tracks_signal_level() {
        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);

        // Feed a 1kHz tone at amplitude 0.5 for 1 second.
        let samples = tone(1000.0, 0.5, sr, 48000);
        meter.process(&samples);

        let snap = meter.snapshot();
        // The envelope is not an exact RMS.  It should be near the peak,
        // which is 0.5.
        assert!(snap.signal_rms > 0.2 && snap.signal_rms < 0.8, "signal_rms={}", snap.signal_rms);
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

        // Settle with silence.  The envelope stays near 0, below the 1e-6
        // minimum noise floor, so the squelch stays closed.
        let silence = vec![0.0f32; 48000 * 2];
        meter.process_with_dcd(&silence, false, Some(&mut dcd));

        assert!(!dcd.is_active(), "DCD should be idle after silence");

        // A 100 ms tone burst should assert DCD.
        let burst = tone(1000.0, 0.5, sr, (sr * 0.1) as usize);
        let edges = meter.process_with_dcd(&burst, false, Some(&mut dcd));

        assert_eq!(edges, [true], "DCD should assert on tone onset");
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
        meter.process_with_dcd(&silence, false, Some(&mut dcd));

        // 1s sustained tone.
        let signal = tone(1000.0, 0.5, sr, 48000);
        meter.process_with_dcd(&signal, false, Some(&mut dcd));
        assert!(dcd.is_active());

        // Feed 200 ms of silence, which is well past the end of the 50 ms
        // hold.
        let silence = vec![0.0f32; (sr * 0.2) as usize];
        let edges = meter.process_with_dcd(&silence, false, Some(&mut dcd));

        assert_eq!(edges, [false], "DCD should deassert after silence");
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
        meter.process_with_dcd(&silence, false, Some(&mut dcd));
        let signal = tone(1000.0, 0.5, sr, 48000);
        meter.process_with_dcd(&signal, false, Some(&mut dcd));
        assert!(dcd.is_active());

        // DCD should stay active through a 10 ms gap, which is shorter than
        // the 50 ms hold.
        let gap = vec![0.0f32; (sr * 0.01) as usize];
        let edges = meter.process_with_dcd(&gap, false, Some(&mut dcd));
        assert_eq!(edges, Vec::<bool>::new(), "DCD should hold through brief gap");
        assert!(dcd.is_active());

        // Signal returns.
        let signal2 = tone(1000.0, 0.5, sr, 48000);
        meter.process_with_dcd(&signal2, false, Some(&mut dcd));
        assert!(dcd.is_active());
    }

    /// Returns seeded white noise with a peak amplitude of `amplitude`.  It
    /// has energy across the band, but no demodulator decodes it.
    pub(crate) fn noise(seed: u64, amplitude: f32, n: usize) -> Vec<f32> {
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

    /// Returns the DCD state at the end of each 1024-sample chunk of
    /// `samples`.
    fn busy_by_chunk(
        meter: &mut SignalMeter,
        dcd: &mut crate::dcd::DcdTracker,
        samples: &[f32],
    ) -> Vec<bool> {
        samples
            .chunks(1024)
            .map(|chunk| {
                meter.process_with_dcd(chunk, false, Some(&mut *dcd));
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
        assert_eq!(settled.last(), Some(&false), "the ambient noise is not a busy channel");

        let busy = busy_by_chunk(&mut meter, &mut dcd, &noise(2, 0.2, (sr * 30.0) as usize));
        let idle_at = busy.iter().position(|&active| !active);
        assert_eq!(idle_at, None, "30 s of another station's signal is busy throughout");

        let after = busy_by_chunk(&mut meter, &mut dcd, &ambient(3, 1.0));
        let released_at = after.iter().position(|&active| !active).map(|chunk| chunk * 1024);
        assert!(
            released_at.is_some_and(|sample| sample <= (sr * 0.25) as usize),
            "the channel is released within 250 ms of the signal stopping: {released_at:?}"
        );
    }

    #[test]
    fn data_below_the_squelch_is_busy_until_the_hold_time_after_it() {
        let mut meter = SignalMeter::new(48000.0);
        let mut dcd = crate::dcd::DcdTracker::new(50.0, 48000.0);
        assert_eq!(meter.process_with_dcd(&[0.0; 96_000], false, Some(&mut dcd)), [false]);
        assert_eq!(meter.process_with_dcd(&[0.0; 1024], true, Some(&mut dcd)), [true]);
        let occupancy = meter.snapshot().occupancy;
        assert!((occupancy - 0.081_797).abs() < 1e-6, "{occupancy}");
        assert_eq!(meter.process_with_dcd(&[0.0; 2399], false, Some(&mut dcd)), [false; 0]);
        assert_eq!(meter.process_with_dcd(&[0.0; 1], false, Some(&mut dcd)), [false]);
    }

    #[test]
    fn the_noise_floor_stays_where_it_is_while_a_receiver_detects_data() {
        let mut meter = SignalMeter::new(48000.0);
        meter.process(&noise(1, 0.5, 96_000));
        let floor = meter.snapshot().noise_rms;
        meter.process_with_dcd(&noise(2, 0.02, 48_000), true, None);
        assert_eq!(meter.snapshot().noise_rms, floor);
        meter.process_with_dcd(&noise(3, 0.02, 48_000), false, None);
        assert!(meter.snapshot().noise_rms < floor / 2.0);
    }

    fn first_clear_sample(samples: &[f32], sample_rate: f32) -> Option<usize> {
        let mut meter = SignalMeter::new(sample_rate);
        let mut dcd = crate::dcd::DcdTracker::new(10.0, sample_rate);
        samples
            .iter()
            .position(|&sample| meter.process_with_dcd(&[sample], false, Some(&mut dcd)) == [false])
    }

    #[test]
    fn a_cold_start_is_busy_until_the_ambient_level_is_measured_and_the_hold_expires() {
        assert_eq!(first_clear_sample(&[0.0; 9_600], 48_000.0), Some(4_800 + 480 - 1));
        assert_eq!(first_clear_sample(&[0.0; 9_600], 44_100.0), Some(4_410 + 441 - 1));
        assert_eq!(first_clear_sample(&noise(4, 0.002, 9_600), 48_000.0), Some(4_800 + 480 - 1));
    }

    #[test]
    fn ambient_noise_is_not_busy_from_a_cold_start() {
        use crate::dcd::DcdTracker;

        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);
        let mut dcd = DcdTracker::new(50.0, sr);
        let busy = busy_by_chunk(&mut meter, &mut dcd, &noise(4, 0.002, (sr * 2.0) as usize));
        let idle_from =
            busy.iter().rposition(|&active| active).map_or(0, |chunk| (chunk + 1) * 1024);
        assert!(
            idle_from <= (sr * 0.25) as usize,
            "ambient noise holds the channel busy for the first {idle_from} samples"
        );
    }

    #[test]
    fn the_idle_receiver_is_not_busy_after_a_transmission_that_silenced_it() {
        use crate::dcd::DcdTracker;

        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);
        let mut dcd = DcdTracker::new(50.0, sr);
        let idle = |seed, seconds: f32| noise(seed, 0.2, (sr * seconds) as usize);
        let silenced = noise(6, 0.0002, (sr * 4.0) as usize);

        busy_by_chunk(&mut meter, &mut dcd, &idle(5, 5.0));
        assert!(!dcd.is_active());

        dcd.mute(true);
        busy_by_chunk(&mut meter, &mut dcd, &silenced);
        dcd.mute(false);

        let after = busy_by_chunk(&mut meter, &mut dcd, &idle(7, 1.0));
        assert_eq!(after.iter().position(|&active| active), None);
    }

    #[test]
    fn snr_reasonable() {
        let sr = 48000.0;
        let mut meter = SignalMeter::new(sr);

        // Settle noise floor with low-level noise.
        let noise: Vec<f32> = (0..48000 * 2).map(|i| 0.001 * ((i * 7) as f32).sin()).collect();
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
