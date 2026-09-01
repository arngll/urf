// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! FBB-style UI beacon formatting.
//!
//! Produces two kinds of AX.25 UI frame payloads for periodic broadcast:
//!
//! - **Header beacons** (destination `FBB`): Summaries of recent messages,
//!   one per line, terminated by a sentinel line containing `!!`.
//! - **Mail-for beacons** (destination `MAIL`): Lists callsigns that have
//!   unread personal mail waiting.

use crate::types::message;

/// Format a header beacon payload from recent message headers.
///
/// Each message is formatted as:
/// ```text
/// <id> <type> <length> <to>    <at>     <from>   <ddmmyy> <subject>
/// ```
///
/// The beacon ends with a sentinel line:
/// ```text
/// <last_id> !!
/// ```
///
/// Returns the formatted payload bytes (suitable for a UI frame body).
pub fn format_header_beacon(headers: &[message::Header]) -> Vec<u8> {
    let mut out = String::new();

    for hdr in headers {
        let status_char = hdr.status().as_char();
        let ts = hdr.created.to_zoned(jiff::tz::TimeZone::UTC).strftime("%d%m%y");

        out.push_str(&format!(
            "{:<6} {} {:>6} {:<6}{:<7} {:<6} {} {}\r",
            hdr.id.0, status_char, hdr.body_length, hdr.to, hdr.at, hdr.from, ts, hdr.subject,
        ));
    }

    // Sentinel line
    let last_id = headers.last().map_or(0, |h| h.id.0);
    out.push_str(&format!("{:<6} !!\r", last_id));

    out.into_bytes()
}

/// Format a mail-for beacon payload from a list of callsigns with unread mail.
///
/// The output is a simple list:
/// ```text
/// Mail for: G8BPQ M0ABC VK2DOT
/// ```
///
/// Returns the formatted payload bytes (suitable for a UI frame body).
pub fn format_mail_for_beacon(callsigns: &[String]) -> Vec<u8> {
    if callsigns.is_empty() {
        return Vec::new();
    }

    let mut out = String::from("Mail for:");
    for call in callsigns {
        out.push(' ');
        out.push_str(call);
    }
    out.push('\r');
    out.into_bytes()
}

/// Per-port UI beacon timer state.
#[derive(Debug, Clone, Default)]
pub struct UiBeaconState {
    /// Tick counter for this port's beacon interval.
    pub counter: u32,
    /// Last message ID included in a header beacon (to send only new messages).
    pub last_header_id: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message::{Header, Id, Type};
    use jiff::Timestamp;

    fn make_header(id: u32, msg_type: Type, from: &str, to: &str, subject: &str) -> Header {
        Header {
            id: Id(id),
            msg_type,
            from: from.into(),
            to: to.into(),
            at: String::new(),
            bid: String::new(),
            subject: subject.into(),
            body_length: 100,
            created: Timestamp::from_second(1_709_568_000).expect("valid timestamp"), // 2024-03-04 16:00:00 UTC
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
    }

    #[test]
    fn header_beacon_single_message() {
        let headers = vec![make_header(42, Type::Personal, "G8BPQ", "M0ABC", "Test msg")];
        let payload = format_header_beacon(&headers);
        let text = String::from_utf8(payload).unwrap();

        assert!(text.contains("42"));
        assert!(text.contains("M0ABC"));
        assert!(text.contains("G8BPQ"));
        assert!(text.contains("Test msg"));
        // Must end with sentinel
        assert!(text.contains("!!\r"));
    }

    #[test]
    fn header_beacon_sentinel_uses_last_id() {
        let headers = vec![
            make_header(10, Type::Personal, "A", "B", "First"),
            make_header(20, Type::Bulletin, "C", "D", "Second"),
        ];
        let payload = format_header_beacon(&headers);
        let text = String::from_utf8(payload).unwrap();

        // Last line should reference id 20
        let lines: Vec<&str> = text.trim_end().split('\r').collect();
        let sentinel = lines.last().unwrap();
        assert!(sentinel.contains("20"));
        assert!(sentinel.contains("!!"));
    }

    #[test]
    fn header_beacon_empty_list() {
        let payload = format_header_beacon(&[]);
        let text = String::from_utf8(payload).unwrap();
        assert!(text.contains("0"));
        assert!(text.contains("!!\r"));
    }

    #[test]
    fn mail_for_beacon_basic() {
        let calls = vec!["G8BPQ".into(), "M0ABC".into(), "VK2DOT".into()];
        let payload = format_mail_for_beacon(&calls);
        let text = String::from_utf8(payload).unwrap();

        assert_eq!(text, "Mail for: G8BPQ M0ABC VK2DOT\r");
    }

    #[test]
    fn mail_for_beacon_empty() {
        let payload = format_mail_for_beacon(&[]);
        assert!(payload.is_empty());
    }

    #[test]
    fn mail_for_beacon_single() {
        let calls = vec!["W1AW".into()];
        let payload = format_mail_for_beacon(&calls);
        let text = String::from_utf8(payload).unwrap();
        assert_eq!(text, "Mail for: W1AW\r");
    }

    #[test]
    fn beacon_state_defaults() {
        let state = UiBeaconState::default();
        assert_eq!(state.counter, 0);
        assert_eq!(state.last_header_id, 0);
    }

    #[test]
    fn header_beacon_shows_status_char() {
        let mut hdr = make_header(5, Type::Personal, "A", "B", "Subject");
        hdr.killed = true;
        let payload = format_header_beacon(&[hdr]);
        let text = String::from_utf8(payload).unwrap();
        // Killed status should show 'K'
        assert!(text.contains(" K "));
    }
}
