// SPDX-License-Identifier: MIT

//! TNC2 emulator over a PTY.
//!
//! Provides a virtual serial port interface for external software (Xastir, etc.)
//! that expects a hardware TNC.  Supports TNC2 command mode.

pub mod pty;
pub mod server;
pub mod tnc2;
