//! Conversion between hardware audio (real f32 samples) and complex
//! baseband (`Iq`).
//!
//! There are two modes:
//!
//! - **Direct**: stereo audio, with I on the left channel and Q on the
//!   right.  This is for SDRs and radios that give direct access to the
//!   modulator and discriminator.
//! - **Carrier**: single-channel audio, with an NCO that shifts the signal
//!   between baseband and an audio-frequency carrier.  This is for standard
//!   sound cards.

use twmodem::iq::{Iq, iq};

use crate::backend::Channels;

/// Selects how I/Q samples are carried in the audio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IqMode {
    /// Stereo audio: left channel = I, right channel = Q.
    Direct,
    /// Single-channel audio mixed with an NCO at the given carrier frequency.
    Carrier { carrier_hz: f32 },
}

impl IqMode {
    pub fn channels(self) -> Channels {
        match self {
            Self::Direct => Channels::Stereo,
            Self::Carrier { .. } => Channels::Mono,
        }
    }
}

impl std::fmt::Display for IqMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IqMode::Direct => f.write_str("direct"),
            IqMode::Carrier { carrier_hz } => write!(f, "carrier {carrier_hz} Hz"),
        }
    }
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
        Self { mode, sample_rate, nco_phase: 0.0, nco_inc }
    }

    pub fn channels(&self) -> Channels {
        self.mode.channels()
    }

    /// RX: convert real audio to complex baseband.
    ///
    /// For Direct mode, `real` contains interleaved stereo [L, R, L, R, ...].
    /// For Carrier mode, `real` contains mono samples.
    ///
    /// Writes to `out` and returns the number of IQ samples produced.
    pub fn to_iq(&mut self, real: &[f32], out: &mut [Iq]) -> usize {
        match self.mode {
            IqMode::Direct => {
                let n = (real.len() / 2).min(out.len());
                for k in 0..n {
                    out[k] = iq(real[k * 2], real[k * 2 + 1]);
                }
                n
            }
            IqMode::Carrier { .. } => {
                // NCO down-conversion: multiply by e^{-j * 2π * fc * t}.
                let n = real.len().min(out.len());
                for k in 0..n {
                    let (sin, cos) = self.nco_phase.sin_cos();
                    out[k] = iq(real[k] * cos, -real[k] * sin);
                    self.nco_phase += self.nco_inc;
                }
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
    pub fn from_iq(&mut self, samples: &[Iq], real: &mut [f32]) -> usize {
        match self.mode {
            IqMode::Direct => {
                let n = samples.len().min(real.len() / 2);
                for k in 0..n {
                    real[k * 2] = samples[k].re;
                    real[k * 2 + 1] = samples[k].im;
                }
                n * 2
            }
            IqMode::Carrier { .. } => {
                // NCO up-conversion: real = I*cos(ωt) - Q*sin(ωt).
                let n = samples.len().min(real.len());
                for k in 0..n {
                    let (sin, cos) = self.nco_phase.sin_cos();
                    real[k] = samples[k].re * cos - samples[k].im * sin;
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
        let mut out = [Iq::default(); 3];
        let n = adapter.to_iq(&stereo, &mut out);
        assert_eq!(n, 3);
        assert_eq!(out[0], iq(1.0, 2.0));
        assert_eq!(out[1], iq(3.0, 4.0));
        assert_eq!(out[2], iq(5.0, 6.0));
    }

    #[test]
    fn direct_interleave() {
        let mut adapter = IqAdapter::new(IqMode::Direct, 48000.0);
        let samples = [iq(1.0, 2.0), iq(3.0, 4.0)];
        let mut real = [0.0f32; 4];
        let n = adapter.from_iq(&samples, &mut real);
        assert_eq!(n, 4);
        assert_eq!(real, [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn direct_round_trip() {
        let mut adapter = IqAdapter::new(IqMode::Direct, 48000.0);
        let original = [1.0, 2.0, 3.0, 4.0];
        let mut out = [Iq::default(); 2];
        adapter.to_iq(&original, &mut out);
        let mut recovered = [0.0f32; 4];
        adapter.from_iq(&out, &mut recovered);
        assert_eq!(recovered, original);
    }

    #[test]
    fn carrier_down_up_round_trip() {
        let carrier_hz = 1700.0;
        let sr = 48000.0;

        // Generate a carrier-modulated signal: cos(2πf_c t).
        let n = 4800; // 100ms
        let real_in: Vec<f32> =
            (0..n).map(|i| (2.0 * PI * carrier_hz * i as f32 / sr).cos()).collect();

        // Down-convert to baseband.
        let mut rx = IqAdapter::new(IqMode::Carrier { carrier_hz }, sr);
        let mut out = vec![Iq::default(); n];
        rx.to_iq(&real_in, &mut out);

        // Mixing a carrier down gives a component at DC and one at 2*fc,
        // each with half the amplitude.  The 2*fc component averages out
        // over the samples, which leaves re ≈ 0.5 and im ≈ 0.
        let tail = &out[n * 3 / 4..];
        let avg_re: f32 = tail.iter().map(|s| s.re).sum::<f32>() / tail.len() as f32;
        let avg_im: f32 = tail.iter().map(|s| s.im).sum::<f32>() / tail.len() as f32;
        assert!(avg_re.abs() > 0.3, "re should be nonzero for carrier at baseband, got {}", avg_re);
        assert!(avg_im.abs() < 0.1, "im should be near zero for pure carrier, got {}", avg_im);

        let mut tx = IqAdapter::new(IqMode::Carrier { carrier_hz }, sr);
        let mut real_out = vec![0.0f32; n];
        tx.from_iq(&out, &mut real_out);

        let energy: f32 = real_out.iter().map(|s| s * s).sum::<f32>() / n as f32;
        assert!(energy > 0.1, "output should have energy, got {}", energy);
    }

    #[test]
    fn a_carrier_signal_converted_in_parts_is_the_signal_converted_whole() {
        let carrier = IqMode::Carrier { carrier_hz: 1700.0 };
        let baseband: Vec<Iq> =
            (0..9600).map(|n| iq((n as f32 * 0.01).cos(), (n as f32 * 0.01).sin())).collect();
        let mut whole = vec![0.0; baseband.len()];
        IqAdapter::new(carrier, 48000.0).from_iq(&baseband, &mut whole);

        let mut adapter = IqAdapter::new(carrier, 48000.0);
        let mut parts = vec![0.0; baseband.len()];
        for (samples, real) in baseband.chunks(1000).zip(parts.chunks_mut(1000)) {
            adapter.from_iq(samples, real);
        }
        assert!(parts == whole);
    }

    #[test]
    fn a_carrier_stays_on_its_frequency_for_a_whole_burst() {
        const FOUR_SECONDS: usize = 4 * 48000;
        let mut audio = vec![0.0; FOUR_SECONDS];
        IqAdapter::new(IqMode::Carrier { carrier_hz: 1700.0 }, 48000.0)
            .from_iq(&vec![iq(1.0, 0.0); FOUR_SECONDS], &mut audio);
        for (n, &sample) in audio.iter().enumerate() {
            let expected = (std::f64::consts::TAU * 1700.0 * n as f64 / 48000.0).cos();
            assert!((f64::from(sample) - expected).abs() < 0.1, "sample {n}: {sample}");
        }
    }

    #[test]
    fn a_mode_is_shown_as_the_configuration_summary_spells_it() {
        assert_eq!(IqMode::Direct.to_string(), "direct");
        assert_eq!(IqMode::Carrier { carrier_hz: 1700.0 }.to_string(), "carrier 1700 Hz");
        assert_eq!(IqMode::Carrier { carrier_hz: 1512.5 }.to_string(), "carrier 1512.5 Hz");
    }
}
