//! twaudio — audio device I/O.
//!
//! Thin hardware abstraction over audio devices. Opens devices,
//! manages lockfree ring buffers between real-time callbacks and
//! processing threads, and provides a loopback backend for testing.
//!
//! Does NOT contain DSP, protocol logic, pipeline composition,
//! telemetry, or PTT control. Those belong in the daemon or their
//! own modules.

pub mod backend;
pub mod cpal_backend;
pub mod iq_adapter;
