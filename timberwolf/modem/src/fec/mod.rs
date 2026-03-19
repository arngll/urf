//! Forward error correction codecs.
//!
//! - `turbo`: CCSDS-style turbo code with K=4 RSC constituents and BCJR decoder.
//! - `ldpc`: CCSDS LDPC codes via the `labrador-ldpc` crate, with a GPU
//!   min-sum belief propagation decoder option.
//! - Viterbi K=7 lives in `psk::viterbi` (tightly coupled with the PSK demod).

pub mod ldpc;
pub mod ldpc_bp;
pub mod turbo;
