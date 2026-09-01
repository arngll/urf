// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! SSH server for secure access to the ubpq node.
//!
//! Provides SSH access via russh with password authentication,
//! bridging to the node's command processor via the shared session layer.

pub mod io;
pub mod server;
pub mod sftp;

pub use server::{Config, start_ssh_server};
