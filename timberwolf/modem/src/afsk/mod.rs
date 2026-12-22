//! AFSK 1200 modulator and demodulator.
//!
//! The demodulator pipeline is:
//! audio samples → [optional DC block, AGC, pre-emphasis] → decimation
//! → mark/space discriminator → [optional lowpass]
//! → DPLL timing recovery → raw symbols.
//!
//! The demodulator outputs raw mark/space symbols (`true` = mark,
//! `false` = space).  Protocol-level encoding (NRZI for HDLC/FX.25,
//! nothing for IL2P) is the caller's responsibility.
//!
//! The modulator (TX) pipeline is:
//! data bits → NRZI encode → continuous-phase sine synthesis → audio samples.

pub(crate) mod bandpass;
pub mod correlator;
pub(crate) mod decimate;
pub(crate) mod discriminator;
pub(crate) mod emphasis;
pub mod tx;

pub use decimate::Decimation;

/// Mark tone frequency (Hz) — binary 1.
pub(crate) const MARK_FREQ: f32 = 1200.0;

/// Space tone frequency (Hz) — binary 0.
pub(crate) const SPACE_FREQ: f32 = 2200.0;

/// Baud rate (symbols per second).
pub(crate) const BAUD_RATE: f32 = 1200.0;

/// Default sample rate (Hz).
pub const DEFAULT_SAMPLE_RATE: f32 = 48000.0;

pub(crate) const LOWPASS_CUTOFF: f32 = 1400.0;

const LOWPASS_SPAN: f32 = 2.5;

pub(crate) fn lowpass_taps(sample_rate: f32) -> std::num::NonZeroUsize {
    std::num::NonZeroUsize::new((LOWPASS_SPAN * sample_rate / BAUD_RATE).round() as usize)
        .unwrap_or(std::num::NonZeroUsize::MIN)
}
