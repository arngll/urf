//! Test utilities for timberwolf.
//!
//! Contains reference implementations of AX.25/HDLC encoding used to
//! generate test vectors. These are NOT production code — they exist
//! solely so that test vector generation is in Rust and reproducible.

pub mod ax25;
pub mod coder;
pub mod gate;
pub mod wav;
