// SPDX-License-Identifier: MIT

//! Per-command error types.
//!
//! Each fallible command declares a specific error type encoding exactly
//! the failure modes that command can produce.  Infallible commands use
//! no error type at all (their reply channel returns `T` directly).

use std::fmt;

/// White Pages subsystem is not configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WpDisabled;

impl fmt::Display for WpDisabled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "White Pages is not enabled")
    }
}

impl std::error::Error for WpDisabled {}

/// Mail/BBS application is not enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MailDisabled;

impl fmt::Display for MailDisabled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Mail/BBS is not enabled")
    }
}

impl std::error::Error for MailDisabled {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wp_disabled_display() {
        assert_eq!(WpDisabled.to_string(), "White Pages is not enabled");
    }

    #[test]
    fn mail_disabled_display() {
        assert_eq!(MailDisabled.to_string(), "Mail/BBS is not enabled");
    }
}
