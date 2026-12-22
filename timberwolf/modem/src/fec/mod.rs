//! Forward error correction codecs.
//!
//! - `turbo`: CCSDS-style turbo code with K=4 RSC constituents and BCJR decoder.
//! - `ldpc`: CCSDS LDPC codes via the `labrador-ldpc` crate (bit-flip decoder).
//! - `ldpc_bp`: Min-sum belief propagation LDPC decoder with CSR parity check matrix.
//!
//! The K=7 convolutional code and its Viterbi decoder are in
//! `psk::viterbi`, because they are closely tied to the PSK demodulator.

pub mod ldpc;
pub mod ldpc_bp;
pub mod turbo;
