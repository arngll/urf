// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS-IS client — async TCP connection to an APRS-IS tier 2 server.
//!
//! Provides login with passcode auth, LF-delimited lines, reconnect logic,
//! and mpsc channels for integration with the sync engine.

use crate::aprs::config::Passcode;

/// Events from the IS client to the engine.
#[derive(Debug)]
pub enum IsEvent {
    /// Received a TNC2-format line from the server.
    Line(String),
    /// Connection established.
    Connected,
    /// Connection lost.
    Disconnected,
}

/// Commands from the engine to the IS client.
#[derive(Debug)]
pub enum IsCommand {
    /// Send a TNC2-format line to the server.
    Send(String),
    /// Shut down the client.
    Shutdown,
}

/// Build the APRS-IS login string.
///
/// Format: `user CALL pass PASSCODE vers ubpq 0.1 filter FILTER`
/// `None` passcode sends "-1" for receive-only mode.
pub fn build_login_string(
    call: &str,
    passcode: Option<Passcode>,
    filter: &str,
    version: &str,
) -> String {
    let pass_str = match passcode {
        Some(pc) => pc.to_string(),
        None => "-1".to_string(),
    };
    let mut login = format!("user {call} pass {pass_str} vers ubpq {version}");
    if !filter.is_empty() {
        login.push_str(&format!(" filter {filter}"));
    }
    login
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aprs::config::{compute_passcode, validate_passcode};

    #[test]
    fn login_string_with_passcode() {
        let pc = compute_passcode("W1AW");
        let login = build_login_string("W1AW", Some(pc), "r/42/-72/100", "0.1");
        assert!(login.contains("user W1AW"));
        assert!(login.contains(&format!("pass {}", pc)));
        assert!(login.contains("vers ubpq"));
        assert!(login.contains("filter r/42/-72/100"));
    }

    #[test]
    fn login_string_no_passcode() {
        let login = build_login_string("W1AW", None, "", "0.1");
        assert!(login.contains("pass -1"));
        assert!(!login.contains("filter"));
    }

    #[test]
    fn validate_passcode_roundtrip() {
        let call = "W1AW";
        let pc = compute_passcode(call);
        assert!(validate_passcode(call, pc));
    }
}
