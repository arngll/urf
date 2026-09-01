// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Per-command error types.
//!
//! Each fallible command declares a specific error type encoding exactly
//! the failure modes that command can produce.  Infallible commands use
//! no error type at all (their reply channel carries `T` directly).

use std::fmt;

/// White Pages subsystem is not configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WpDisabled;

impl fmt::Display for WpDisabled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "White Pages is not enabled")
    }
}

impl std::error::Error for WpDisabled {}

/// APRS subsystem is not configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AprsDisabled;

impl fmt::Display for AprsDisabled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "APRS is not enabled")
    }
}

impl std::error::Error for AprsDisabled {}

/// No sysop password is configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoSysopPassword;

impl fmt::Display for NoSysopPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sysop password is not enabled")
    }
}

impl std::error::Error for NoSysopPassword {}

/// Mail/BBS application is not enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailDisabled;

impl fmt::Display for MailDisabled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Mail/BBS is not enabled")
    }
}

impl std::error::Error for MailDisabled {}

#[cfg(test)]
mod tests {
    use super::*;
    // ── Display impls ────────────────────────────────────────

    #[test]
    fn wp_disabled_display() {
        assert_eq!(WpDisabled.to_string(), "White Pages is not enabled");
    }

    #[test]
    fn aprs_disabled_display() {
        assert_eq!(AprsDisabled.to_string(), "APRS is not enabled");
    }

    #[test]
    fn no_sysop_password_display() {
        assert_eq!(NoSysopPassword.to_string(), "sysop password is not enabled");
    }

    #[test]
    fn mail_disabled_display() {
        assert_eq!(MailDisabled.to_string(), "Mail/BBS is not enabled");
    }

    // ── From impls ───────────────────────────────────────────

    // ── Error trait ──────────────────────────────────────────
}
