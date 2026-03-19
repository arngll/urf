//! twmodem — pure DSP: audio samples to/from raw symbols.
//!
//! Demodulators output raw symbols (mark/space decisions).
//! Protocol-level encoding (NRZI, scrambling) is the caller's
//! responsibility — different L2 protocols compose different
//! encoding layers on top of the same modulation.
//!
//! This crate does not know about framing, protocols, or checksums.
//! Those belong in the l2 crate.

pub mod afsk;
pub(crate) mod dc_block;
pub mod fec;
pub mod g3ruh;
pub mod iq;
pub mod nrzi;
pub mod pipeline;
pub mod psk;
pub(crate) mod simd;
