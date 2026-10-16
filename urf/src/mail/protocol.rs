// SPDX-License-Identifier: ISC

//! The protocols ubbnode speaks over a circuit — not the link and
//! network layers, which belong to the packet engine across the gRPC
//! boundary.  The circuit itself is [`crate::circuit::Circuit`].
//!
//! - [`didadit`] — DIDADIT file-transfer protocol (OpenBCM/LinKT
//!   interop), sans-IO.
//! - [`abtp`] — authenticated block transfer protocol for mail
//!   relay, sans-IO.

pub mod abtp;
pub mod didadit;
