// SPDX-License-Identifier: MIT

//! TNC2/WA8DED emulator over Linux PTY.
//!
//! Provides a virtual serial port interface for external software (Xastir, etc.)
//! that expects a hardware TNC. Supports TNC2 command mode and WA8DED host mode.

pub mod pty;
pub mod server;
pub mod tnc2;
