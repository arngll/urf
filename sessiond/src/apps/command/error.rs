// SPDX-License-Identifier: MIT

//! Per-command error types.
//!
//! Each fallible command declares a specific error type encoding exactly
//! the failure modes that command can produce.  Infallible commands use
//! no error type at all (their reply channel returns `T` directly).

/// White Pages subsystem is not configured.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("White Pages is not enabled")]
pub(crate) struct WpDisabled;

/// Mail/BBS application is not enabled.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Mail/BBS is not enabled")]
pub(crate) struct MailDisabled;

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
