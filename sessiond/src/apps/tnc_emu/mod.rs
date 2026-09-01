// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! TNC2/WA8DED emulator over Linux PTY.
//!
//! Provides a virtual serial port interface for external software (Xastir, etc.)
//! that expects a hardware TNC. Supports TNC2 command mode and WA8DED host mode.

pub mod pty;
pub mod server;
pub mod tnc2;
