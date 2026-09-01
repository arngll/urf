// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Telnet server for user access to the ubpq node.
//!
//! Provides async TCP telnet access with username/password authentication,
//! telnet protocol negotiation (IAC), and bridges to the node's
//! command processor via the shared session layer.

pub mod codec;
pub mod io;
pub mod server;

pub use server::{Config, start_telnet_server};
