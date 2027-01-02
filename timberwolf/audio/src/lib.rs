//! Audio device I/O.
//!
//! This crate opens audio devices, moves samples between their real-time
//! callbacks and the processing threads through lock-free ring buffers, and
//! provides an in-memory loopback for tests.
//!
//! DSP, protocol logic, pipeline composition, telemetry and PTT control do
//! not belong here.

pub mod backend;
pub mod cpal_backend;
pub mod iq_adapter;
#[cfg(target_os = "openbsd")]
mod sndio;
