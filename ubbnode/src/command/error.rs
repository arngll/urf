// SPDX-License-Identifier: ISC

//! Per-command error types.
//!
//! Each fallible command declares a specific error type encoding exactly
//! the failure modes that command can produce.  Infallible commands use
//! no error type at all (their reply channel returns `T` directly).

/// Mail/BBS application is not enabled.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Mail/BBS is not enabled")]
pub(crate) struct MailDisabled;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_disabled_display() {
        assert_eq!(MailDisabled.to_string(), "Mail/BBS is not enabled");
    }
}
