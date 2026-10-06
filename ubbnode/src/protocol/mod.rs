// SPDX-License-Identifier: ISC

//! Session-side protocol logic for the usrv session server.
//!
//! This crate holds the protocols the *session server* speaks — not
//! the link/network layers, which belong to the protocol engine
//! (ukza) across the gRPC boundary:
//!
//! - [`transport`] — the [`transport::Circuit`] seam between session
//!   modes and whatever moves their bytes.  The gRPC client to ukza
//!   gives one; so do test doubles.
//! - [`didadit`] — DIDADIT file-transfer protocol (OpenBCM/LinKT
//!   interop), sans-IO.
//! - [`abtp`] — authenticated block transfer protocol for mail
//!   relay, sans-IO.

pub mod abtp;
pub mod didadit;
pub use urf::circuit as transport;
