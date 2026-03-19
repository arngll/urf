//! I/Q audio adapter.
//!
//! Converts between hardware audio (real f32 samples) and complex
//! baseband (IqSample) at the system boundary.  Two modes:
//!
//! - **Direct**: stereo audio, I=left Q=right.  For SDRs and radios
//!   with direct modulator/discriminator access.
//! - **Carrier**: single-channel audio with an NCO that shifts between
//!   baseband and an audio-frequency carrier.  For standard sound cards.

use twmodem::iq::IqSample;

/// I/Q adapter configuration.
#[derive(Debug, Clone)]
pub enum IqMode {
    /// Stereo audio: left channel = I, right channel = Q.
    Direct,
    /// Single-channel audio mixed with an NCO at the given carrier frequency.
    Carrier { carrier_hz: f32 },
}

/// Converts between real audio samples and complex baseband.
pub struct IqAdapter {
    mode: IqMode,
    sample_rate: f32,
    /// NCO phase accumulator (carrier mode only).
    nco_phase: f32,
    /// NCO phase increment per sample.
    nco_inc: f32,
}

impl IqAdapter {
    pub fn new(mode: IqMode, sample_rate: f32) -> Self {
        let nco_inc = match &mode {
            IqMode::Direct => 0.0,
            IqMode::Carrier { carrier_hz } => 2.0 * std::f32::consts::PI * carrier_hz / sample_rate,
        };
        Self {
            mode,
            sample_rate,
            nco_phase: 0.0,
            nco_inc,
        }
    }

    /// RX: convert real audio to complex baseband.
    ///
    /// For Direct mode, `real` contains interleaved stereo [L, R, L, R, ...].
    /// For Carrier mode, `real` contains mono samples.
    ///
    /// Writes to `iq` and returns the number of IQ samples produced.
    pub fn to_iq(&mut self, real: &[f32], iq: &mut [IqSample]) -> usize {
        match self.mode {
            IqMode::Direct => {
                // Deinterleave stereo: pairs of (L, R) → IqSample(L, R).
                let n = (real.len() / 2).min(iq.len());
                for k in 0..n {
                    iq[k] = IqSample::new(real[k * 2], real[k * 2 + 1]);
                }
                n
            }
            IqMode::Carrier { .. } => {
                // NCO down-conversion: multiply by e^{-j * 2π * fc * t}.
                let n = real.len().min(iq.len());
                for k in 0..n {
                    let (sin, cos) = self.nco_phase.sin_cos();
                    iq[k] = IqSample::new(real[k] * cos, -real[k] * sin);
                    self.nco_phase += self.nco_inc;
                }
                // Keep phase in [0, 2π) to avoid precision loss.
                self.nco_phase %= 2.0 * std::f32::consts::PI;
                n
            }
        }
    }

    /// TX: convert complex baseband to real audio.
    ///
    /// For Direct mode, writes interleaved stereo [I, Q, I, Q, ...] to `real`.
    /// For Carrier mode, writes mono samples.
    ///
    /// Returns the number of real samples written.
    pub fn from_iq(&mut self, iq: &[IqSample], real: &mut [f32]) -> usize {
        match self.mode {
            IqMode::Direct => {
                // Interleave: IqSample(I, Q) → (L=I, R=Q).
                let n = iq.len().min(real.len() / 2);
                for k in 0..n {
                    real[k * 2] = iq[k].i;
                    real[k * 2 + 1] = iq[k].q;
                }
                n * 2
            }
            IqMode::Carrier { .. } => {
                // NCO up-conversion: real = I*cos(ωt) - Q*sin(ωt).
                let n = iq.len().min(real.len());
                for k in 0..n {
                    let (sin, cos) = self.nco_phase.sin_cos();
                    real[k] = iq[k].i * cos - iq[k].q * sin;
                    self.nco_phase += self.nco_inc;
                }
                self.nco_phase %= 2.0 * std::f32::consts::PI;
                n
            }
        }
    }

    /// The sample rate this adapter was configured for.
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn direct_deinterleave() {
        let mut adapter = IqAdapter::new(IqMode::Direct, 48000.0);
        let stereo = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        let mut iq = [IqSample::ZERO; 3];
        let n = adapter.to_iq(&stereo, &mut iq);
        assert_eq!(n, 3);
        assert_eq!(iq[0], IqSample::new(1.0, 2.0));
        assert_eq!(iq[1], IqSample::new(3.0, 4.0));
        assert_eq!(iq[2], IqSample::new(5.0, 6.0));
    }

    #[test]
    fn direct_interleave() {
        let mut adapter = IqAdapter::new(IqMode::Direct, 48000.0);
        let iq = [IqSample::new(1.0, 2.0), IqSample::new(3.0, 4.0)];
        let mut real = [0.0f32; 4];
        let n = adapter.from_iq(&iq, &mut real);
        assert_eq!(n, 4);
        assert_eq!(real, [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn direct_round_trip() {
        let mut adapter = IqAdapter::new(IqMode::Direct, 48000.0);
        let original = [1.0, 2.0, 3.0, 4.0];
        let mut iq = [IqSample::ZERO; 2];
        adapter.to_iq(&original, &mut iq);
        let mut recovered = [0.0f32; 4];
        adapter.from_iq(&iq, &mut recovered);
        assert_eq!(recovered, original);
    }

    #[test]
    fn carrier_down_up_round_trip() {
        let carrier_hz = 1700.0;
        let sr = 48000.0;

        // Generate a carrier-modulated signal: cos(2πf_c t).
        let n = 4800; // 100ms
        let real_in: Vec<f32> = (0..n)
            .map(|i| (2.0 * PI * carrier_hz * i as f32 / sr).cos())
            .collect();

        // Down-convert to baseband.
        let mut rx = IqAdapter::new(IqMode::Carrier { carrier_hz }, sr);
        let mut iq = vec![IqSample::ZERO; n];
        rx.to_iq(&real_in, &mut iq);

        // At baseband, a pure carrier becomes DC (I ≈ 1, Q ≈ 0 after settling).
        // Check the last quarter (after NCO settles).
        let tail = &iq[n * 3 / 4..];
        let avg_i: f32 = tail.iter().map(|s| s.i).sum::<f32>() / tail.len() as f32;
        let avg_q: f32 = tail.iter().map(|s| s.q).sum::<f32>() / tail.len() as f32;
        assert!(
            avg_i.abs() > 0.3,
            "I should be nonzero for carrier at baseband, got {}",
            avg_i
        );
        assert!(
            avg_q.abs() < 0.1,
            "Q should be near zero for pure carrier, got {}",
            avg_q
        );

        // Up-convert back to audio.
        let mut tx = IqAdapter::new(IqMode::Carrier { carrier_hz }, sr);
        let mut real_out = vec![0.0f32; n];
        tx.from_iq(&iq, &mut real_out);

        // The output should resemble the input (allowing for double-frequency artifact).
        // Check correlation — the signal should have energy at the carrier frequency.
        let energy: f32 = real_out.iter().map(|s| s * s).sum::<f32>() / n as f32;
        assert!(energy > 0.1, "output should have energy, got {}", energy);
    }
}
