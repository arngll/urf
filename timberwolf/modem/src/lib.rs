//! twmodem — pure DSP: audio samples to/from bit stream.
//!
//! This crate handles modulation and demodulation only. It does not
//! know about framing, protocols, or checksums. Those belong in the
//! l2 crate.

pub mod afsk;
pub(crate) mod dc_block;
pub mod g3ruh;
pub mod nrzi;
pub mod pipeline;
pub(crate) mod simd;
