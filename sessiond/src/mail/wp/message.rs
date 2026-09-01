// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! WP update message codec — parse and generate WP update messages.
//!
//! Message format (one line per record):
//! ```text
//! On YYMMDD CALL/TYPE @ HOMEBBS zip ZIP NAME QTH
//! ```
//! Fields set to "?" mean unknown (mapped to empty string).

use crate::types::wp;

/// A single entry parsed from a WP update message.
#[derive(Debug, Clone, PartialEq)]
pub struct WpUpdateEntry {
    pub callsign: String,
    pub wp_type: wp::Type,
    pub homebbs: String,
    pub zip: String,
    pub name: String,
    pub qth: String,
    pub timestamp: u64,
}

/// Check if a message is addressed to WP.
pub fn is_wp_message(to: &str) -> bool {
    to.eq_ignore_ascii_case("WP")
}

/// Parse a YYMMDD date string to a unix timestamp (approximate).
///
/// Returns None if the format is invalid.
pub fn parse_date_yymmdd(s: &str) -> Option<u64> {
    if s.len() != 6 {
        return None;
    }
    let yy: u32 = s[0..2].parse().ok()?;
    let mm: u32 = s[2..4].parse().ok()?;
    let dd: u32 = s[4..6].parse().ok()?;

    if mm == 0 || mm > 12 || dd == 0 || dd > 31 {
        return None;
    }

    // Convert to approximate unix timestamp
    // YY: 00-99 → 2000-2099
    let year = 2000 + yy;
    // Approximate: days since epoch (1970-01-01)
    let days = (year - 1970) as u64 * 365
        + ((year - 1970) as u64 + 1) / 4 // leap year adjustment
        + days_before_month(mm, is_leap_year(year)) as u64
        + (dd - 1) as u64;

    Some(days * 86400)
}

/// Format a unix timestamp as YYMMDD.
pub fn format_date_yymmdd(ts: u64) -> String {
    // Convert unix timestamp to approximate date
    let days = ts / 86400;
    let mut year = 1970u32;
    let mut remaining = days;

    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if remaining < days_in_year {
            break;
        }
        remaining -= days_in_year;
        year += 1;
    }

    let leap = is_leap_year(year);
    let mut month = 1u32;
    for m in 1..=12u32 {
        let dim = days_in_month(m, leap) as u64;
        if remaining < dim {
            month = m;
            break;
        }
        remaining -= dim;
    }
    let day = remaining as u32 + 1;

    format!("{:02}{:02}{:02}", year % 100, month, day)
}

fn is_leap_year(y: u32) -> bool {
    (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
}

fn days_before_month(m: u32, leap: bool) -> u32 {
    let days = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let d = days[(m - 1) as usize];
    if leap && m > 2 { d + 1 } else { d }
}

fn days_in_month(m: u32, leap: bool) -> u32 {
    match m {
        1 => 31,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        3 => 31,
        4 => 30,
        5 => 31,
        6 => 30,
        7 => 31,
        8 => 31,
        9 => 30,
        10 => 31,
        11 => 30,
        12 => 31,
        _ => 30,
    }
}

/// Clean a WP field value — "?" maps to empty string.
fn clean_field(s: &str) -> String {
    if s == "?" { String::new() } else { s.to_string() }
}

/// Format a field for WP message — empty maps to "?".
fn format_field(s: &str) -> &str {
    if s.is_empty() { "?" } else { s }
}

/// Parse all WP update entries from a message body.
///
/// Each line has the format: `On YYMMDD CALL/TYPE @ HOMEBBS zip ZIP NAME QTH`
pub fn parse_wp_message(body: &str) -> Vec<WpUpdateEntry> {
    let mut entries = Vec::new();

    for line in body.lines() {
        let line = line.trim();
        if !line.starts_with("On ") {
            continue;
        }

        let parts: Vec<&str> = line.splitn(9, ' ').collect();
        // Minimum: On YYMMDD CALL/TYPE @ HOMEBBS zip ZIP NAME
        // Index:    0  1      2         3 4       5   6   7    (8=QTH optional)
        if parts.len() < 8 {
            continue;
        }

        let date_str = parts[1];
        let timestamp = parse_date_yymmdd(date_str).unwrap_or(0);

        let call_type = parts[2];
        let (callsign, wp_type) = match call_type.split_once('/') {
            Some((call, tp)) => {
                let wt = match tp.chars().next() {
                    Some(c) => wp::Type::from_char(c).unwrap_or(wp::Type::Guessed),
                    None => wp::Type::Guessed,
                };
                (call.to_ascii_uppercase(), wt)
            }
            None => (call_type.to_ascii_uppercase(), wp::Type::Guessed),
        };

        // parts[3] should be "@"
        if parts[3] != "@" {
            continue;
        }

        let homebbs = clean_field(parts[4]);
        // parts[5] should be "zip"
        let zip = if parts[5].eq_ignore_ascii_case("zip") && parts.len() > 6 {
            clean_field(parts[6])
        } else {
            String::new()
        };

        let name = if parts.len() > 7 { clean_field(parts[7]) } else { String::new() };

        let qth = if parts.len() > 8 { clean_field(parts[8]) } else { String::new() };

        entries.push(WpUpdateEntry { callsign, wp_type, homebbs, zip, name, qth, timestamp });
    }

    entries
}

/// Generate a WP update message body from records.
pub fn generate_wp_message(records: &[&wp::Record]) -> String {
    let mut body = String::new();
    for rec in records {
        let date = format_date_yymmdd(rec.last_modified);
        body.push_str(&format!(
            "On {} {}/{} @ {} zip {} {} {}\n",
            date,
            rec.callsign,
            rec.wp_type.as_char(),
            format_field(&rec.first_homebbs),
            format_field(&rec.first_zip),
            format_field(&rec.name),
            format_field(&rec.first_qth),
        ));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_single_entry() {
        let body = "On 260101 N7LEM/U @ W1AW zip 06001 John Connecticut\n";
        let entries = parse_wp_message(body);
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.callsign, "N7LEM");
        assert_eq!(e.wp_type, wp::Type::User);
        assert_eq!(e.homebbs, "W1AW");
        assert_eq!(e.zip, "06001");
        assert_eq!(e.name, "John");
        assert_eq!(e.qth, "Connecticut");
        assert!(e.timestamp > 0);
    }

    #[test]
    fn parse_multi_entry() {
        let body = "\
On 260101 N7LEM/U @ W1AW zip 06001 John Connecticut
On 260215 VK2DOT/I @ VK2RZ zip 2000 Dave Sydney
";
        let entries = parse_wp_message(body);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].callsign, "N7LEM");
        assert_eq!(entries[1].callsign, "VK2DOT");
        assert_eq!(entries[1].wp_type, wp::Type::Inferred);
    }

    #[test]
    fn parse_with_unknown_fields() {
        let body = "On 260101 AB1CD/G @ ? zip ? ? ?\n";
        let entries = parse_wp_message(body);
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.homebbs, "");
        assert_eq!(e.zip, "");
        assert_eq!(e.name, "");
        assert_eq!(e.qth, "");
    }

    #[test]
    fn parse_ignores_non_on_lines() {
        let body = "Header text\nOn 260101 N7LEM/U @ W1AW zip 06001 John CT\nFooter\n";
        let entries = parse_wp_message(body);
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn parse_bad_format_skipped() {
        let body = "On 260101 N7LEM/U\n"; // too few fields
        let entries = parse_wp_message(body);
        assert!(entries.is_empty());
    }

    #[test]
    fn roundtrip() {
        let mut rec = wp::Record::new("N7LEM");
        rec.wp_type = wp::Type::User;
        rec.first_homebbs = "W1AW".into();
        rec.first_zip = "06001".into();
        rec.name = "John".into();
        rec.first_qth = "CT".into();
        rec.last_modified = parse_date_yymmdd("260101").unwrap();

        let body = generate_wp_message(&[&rec]);
        let entries = parse_wp_message(&body);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].callsign, "N7LEM");
        assert_eq!(entries[0].wp_type, wp::Type::User);
        assert_eq!(entries[0].homebbs, "W1AW");
    }

    #[test]
    fn date_parsing() {
        assert!(parse_date_yymmdd("260101").is_some());
        assert!(parse_date_yymmdd("000101").is_some());
        assert!(parse_date_yymmdd("99").is_none()); // too short
        assert!(parse_date_yymmdd("261301").is_none()); // month 13
        assert!(parse_date_yymmdd("260132").is_none()); // day 32
        assert!(parse_date_yymmdd("260001").is_none()); // month 0
    }

    #[test]
    fn date_roundtrip() {
        let ts = parse_date_yymmdd("260215").unwrap();
        let formatted = format_date_yymmdd(ts);
        assert_eq!(formatted, "260215");
    }

    #[test]
    fn is_wp_message_check() {
        assert!(is_wp_message("WP"));
        assert!(is_wp_message("wp"));
        assert!(is_wp_message("Wp"));
        assert!(!is_wp_message("WX"));
        assert!(!is_wp_message(""));
    }

    #[test]
    fn generate_with_empty_fields() {
        let mut rec = wp::Record::new("N7LEM");
        rec.wp_type = wp::Type::Guessed;
        rec.last_modified = parse_date_yymmdd("260101").unwrap();

        let body = generate_wp_message(&[&rec]);
        assert!(body.contains("@ ?"));
        assert!(body.contains("zip ?"));
    }
}
