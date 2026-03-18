//! twaudio — audio I/O and composition layer.
//!
//! Wires together audio hardware, modem demodulators, L2 decoders,
//! TX encoders, PTT control, and telemetry collection.
//!
//! The audio crate does not contain DSP or protocol logic — those
//! live in `twmodem` and `twl2`. It orchestrates them.

pub mod backend;
pub mod channel;
pub mod engine;
pub mod ptt;
pub mod telemetry;
