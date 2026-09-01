// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Session-side protocol logic for the usrv session server.
//!
//! This crate holds the protocols the *session server* speaks — not
//! the link/network layers, which belong to the protocol engine
//! (ukza) across the gRPC boundary:
//!
//! - [`transport`] — the [`transport::Adapter`] seam between session
//!   modes and whatever carries their bytes.  The eventual gRPC
//!   client to ukza implements this trait; so do test doubles.
//! - [`didadit`] — DIDADIT file-transfer protocol (OpenBCM/LinKT
//!   interop), sans-IO.
//! - [`abtp`] — authenticated block transfer protocol for mail
//!   relay, sans-IO.

pub mod abtp;
pub mod didadit;
pub mod transport;
