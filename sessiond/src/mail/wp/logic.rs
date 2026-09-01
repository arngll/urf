// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! WP domain logic — validation, dual-copy update, housekeeping, broadcast.
//!
//! Free functions that operate on [`wp::Record`] values, independent of
//! the store implementation.

use crate::types::wp;

// ── Validation ────────────────────────────────────────────────────────

/// System callsigns that should not have WP records.
const SYSTEM_CALLS: &[&str] = &[
    "RMS", "SYSTEM", "SYSOP", "SMTP", "AMPR", "FILE", "MCAST", "SYNC", "SWITCH", "WINLINK", "CMS",
    "GATEWAY", "SERVER", "RELAY",
];

/// Check if a callsign is valid for WP purposes.
///
/// Must be 3–7 characters, contain at least one letter and one digit,
/// and not contain colons or spaces.
pub fn is_valid_wp_call(call: &str) -> bool {
    let len = call.len();
    if !(3..=7).contains(&len) {
        return false;
    }
    if call.contains(':') || call.contains(' ') {
        return false;
    }
    let has_letter = call.chars().any(|c| c.is_ascii_alphabetic());
    let has_digit = call.chars().any(|c| c.is_ascii_digit());
    has_letter && has_digit
}

/// Check if a callsign is a system/reserved call.
pub fn is_system_call(call: &str) -> bool {
    let upper = call.to_ascii_uppercase();
    SYSTEM_CALLS.iter().any(|&s| s == upper)
}

/// Full WP validation: valid format and not a system call.
pub fn validate_wp_call(call: &str) -> bool {
    is_valid_wp_call(call) && !is_system_call(call)
}

// ── Dual-copy update ──────────────────────────────────────────────────

/// 30 days in seconds — threshold for promoting secondary to primary.
pub const PROMOTE_THRESHOLD_SECS: u64 = 30 * 24 * 60 * 60;

/// Apply a WP update to a record with dual-copy semantics.
///
/// Implements the BPQ/FBB WP update algorithm:
/// - `Type::User` overwrites both primary and secondary copies.
/// - `Type::Inferred` / `Type::Guessed` only updates the secondary copy
///   (filling in empty primaries as needed).
/// - Stale timestamps (older than the record's `last_modified`) are rejected.
/// - Empty fields are filled from any update regardless of authority.
///
/// Returns `true` if the record was modified, `false` if rejected.
pub fn apply_update(
    record: &mut wp::Record,
    wp_type: wp::Type,
    info: &wp::UpdateInfo,
    timestamp: u64,
) -> bool {
    // Reject stale updates (older than what we have).
    if timestamp > 0 && record.last_modified > 0 && timestamp < record.last_modified {
        return false;
    }

    let mut modified = false;

    // Update name if provided.
    if let Some(name) = &info.name
        && !name.is_empty()
        && (record.name.is_empty() || wp_type >= record.wp_type)
    {
        record.name = name.clone();
        modified = true;
    }

    // Update homebbs with dual-copy semantics.
    if let Some(homebbs) = &info.homebbs
        && !homebbs.is_empty()
    {
        let hb = homebbs.to_ascii_uppercase();
        match wp_type {
            wp::Type::User => {
                if record.first_homebbs != hb || record.second_homebbs != hb {
                    record.first_homebbs = hb.clone();
                    record.second_homebbs = hb;
                    modified = true;
                }
            }
            wp::Type::Inferred | wp::Type::Guessed => {
                if record.second_homebbs != hb {
                    record.second_homebbs = hb;
                    modified = true;
                }
                if record.first_homebbs.is_empty() {
                    record.first_homebbs = record.second_homebbs.clone();
                    modified = true;
                }
            }
        }
    }

    // Update QTH with dual-copy semantics.
    if let Some(qth) = &info.qth
        && !qth.is_empty()
    {
        match wp_type {
            wp::Type::User => {
                if record.first_qth != *qth || record.second_qth != *qth {
                    record.first_qth = qth.clone();
                    record.second_qth = qth.clone();
                    modified = true;
                }
            }
            wp::Type::Inferred | wp::Type::Guessed => {
                if record.second_qth != *qth {
                    record.second_qth = qth.clone();
                    modified = true;
                }
                if record.first_qth.is_empty() {
                    record.first_qth = record.second_qth.clone();
                    modified = true;
                }
            }
        }
    }

    // Update ZIP with dual-copy semantics.
    if let Some(zip) = &info.zip
        && !zip.is_empty()
    {
        match wp_type {
            wp::Type::User => {
                if record.first_zip != *zip || record.second_zip != *zip {
                    record.first_zip = zip.clone();
                    record.second_zip = zip.clone();
                    modified = true;
                }
            }
            wp::Type::Inferred | wp::Type::Guessed => {
                if record.second_zip != *zip {
                    record.second_zip = zip.clone();
                    modified = true;
                }
                if record.first_zip.is_empty() {
                    record.first_zip = record.second_zip.clone();
                    modified = true;
                }
            }
        }
    }

    if modified {
        record.wp_type = record.wp_type.max(wp_type);
        record.last_modified = timestamp;
        record.changed = true;
    }

    // Always bump seen counters, even if no fields changed.
    record.seen_count = record.seen_count.saturating_add(1);
    record.last_seen = record.last_seen.max(timestamp);

    true
}

// ── Homebbs resolution ────────────────────────────────────────────────

/// Resolve the current home BBS for a WP record.
///
/// Prefers the primary (first) copy; falls back to the secondary.
pub fn resolve_homebbs(record: &wp::Record) -> Option<&str> {
    if !record.first_homebbs.is_empty() {
        Some(&record.first_homebbs)
    } else if !record.second_homebbs.is_empty() {
        Some(&record.second_homebbs)
    } else {
        None
    }
}

// ── Housekeeping ──────────────────────────────────────────────────────

/// Promote secondary to primary if the record has been stable for
/// [`PROMOTE_THRESHOLD_SECS`].
///
/// Returns `true` if the record was promoted (and `changed` was set).
pub fn promote_if_stable(record: &mut wp::Record, now: u64) -> bool {
    if record.second_homebbs.is_empty() {
        return false;
    }
    if record.second_homebbs == record.first_homebbs {
        return false;
    }
    if now.saturating_sub(record.last_modified) < PROMOTE_THRESHOLD_SECS {
        return false;
    }

    record.first_homebbs = record.second_homebbs.clone();
    record.first_qth = record.second_qth.clone();
    record.first_zip = record.second_zip.clone();
    record.changed = true;
    true
}

// ── Broadcast generation ──────────────────────────────────────────────

/// Generate WP broadcast message body from an iterator of records.
///
/// Formats changed, non-stale records in the standard WP update format:
/// `On YYMMDD CALL/TYPE @ HOMEBBS zip ZIP NAME QTH\r\n`
///
/// Returns `None` if no records qualify.  Does **not** clear the changed
/// flag — the caller is responsible for that.
pub fn create_broadcast<'a>(
    records: impl Iterator<Item = &'a wp::Record>,
    max_age_secs: u64,
    now: u64,
) -> Option<String> {
    let cutoff = now.saturating_sub(max_age_secs);
    let mut body = String::new();

    for record in records {
        if !record.changed {
            continue;
        }
        if record.last_modified < cutoff {
            continue;
        }
        if record.first_homebbs.is_empty() {
            continue;
        }

        let (y, m, d) = unix_days_to_ymd(record.last_modified / 86400);

        let wp_type_char = match record.wp_type {
            wp::Type::User => 'U',
            wp::Type::Inferred => 'I',
            wp::Type::Guessed => 'G',
        };
        let zip = if record.first_zip.is_empty() { "?" } else { &record.first_zip };
        let name = if record.name.is_empty() { "?" } else { &record.name };
        let qth = if record.first_qth.is_empty() { "?" } else { &record.first_qth };

        body.push_str(&format!(
            "On {:02}{:02}{:02} {}/{} @ {} zip {} {} {}\r\n",
            y % 100,
            m,
            d,
            record.callsign,
            wp_type_char,
            record.first_homebbs,
            zip,
            name,
            qth
        ));

        if body.len() > 100_000 {
            break;
        }
    }

    if body.is_empty() { None } else { Some(body) }
}

/// Convert Unix days (since epoch) to (year, month, day).
fn unix_days_to_ymd(days: u64) -> (u32, u32, u32) {
    let date = jiff::civil::Date::new(1970, 1, 1)
        .expect("epoch")
        .checked_add(jiff::Span::new().days(days as i64))
        .expect("valid date");
    (date.year() as u32, date.month() as u32, date.day() as u32)
}

// ── Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // -- Validation tests --

    #[test]
    fn valid_calls() {
        assert!(is_valid_wp_call("N7LEM"));
        assert!(is_valid_wp_call("VK2DOT"));
        assert!(is_valid_wp_call("W1AW"));
        assert!(is_valid_wp_call("AB1C"));
        assert!(is_valid_wp_call("A1B")); // 3 chars
        assert!(is_valid_wp_call("VK2DOTX")); // 7 chars
    }

    #[test]
    fn invalid_calls() {
        assert!(!is_valid_wp_call("AB")); // too short
        assert!(!is_valid_wp_call("VK2DOTXX")); // too long
        assert!(!is_valid_wp_call("ABCDE")); // no digit
        assert!(!is_valid_wp_call("12345")); // no letter
        assert!(!is_valid_wp_call("N7:EM")); // colon
        assert!(!is_valid_wp_call("N7 EM")); // space
    }

    #[test]
    fn system_calls_detected() {
        assert!(is_system_call("RMS"));
        assert!(is_system_call("rms"));
        assert!(is_system_call("SYSOP"));
        assert!(!is_system_call("N7LEM"));
    }

    #[test]
    fn validate_wp_call_combines() {
        assert!(validate_wp_call("N7LEM"));
        assert!(!validate_wp_call("RMS")); // no digit → fails is_valid
        assert!(!validate_wp_call("SMTP")); // no digit
    }

    // -- Dual-copy update tests --

    fn make_record(call: &str) -> wp::Record {
        wp::Record::new(call)
    }

    #[test]
    fn user_update_fills_both_copies() {
        let mut rec = make_record("N7LEM");
        let info = wp::UpdateInfo {
            homebbs: Some("W1AW".into()),
            name: Some("Test".into()),
            ..Default::default()
        };
        assert!(apply_update(&mut rec, wp::Type::User, &info, 1000));
        assert_eq!(rec.first_homebbs, "W1AW");
        assert_eq!(rec.second_homebbs, "W1AW");
        assert_eq!(rec.name, "Test");
        assert!(rec.changed);
    }

    #[test]
    fn inferred_only_updates_second() {
        let mut rec = make_record("N7LEM");
        let info1 = wp::UpdateInfo { homebbs: Some("ORIGINAL".into()), ..Default::default() };
        apply_update(&mut rec, wp::Type::User, &info1, 1000);

        let info2 = wp::UpdateInfo { homebbs: Some("MOVED".into()), ..Default::default() };
        apply_update(&mut rec, wp::Type::Inferred, &info2, 2000);

        assert_eq!(rec.first_homebbs, "ORIGINAL");
        assert_eq!(rec.second_homebbs, "MOVED");
    }

    #[test]
    fn stale_timestamp_rejected() {
        let mut rec = make_record("N7LEM");
        let info = wp::UpdateInfo { homebbs: Some("HOME1".into()), ..Default::default() };
        apply_update(&mut rec, wp::Type::User, &info, 2000);

        let info2 = wp::UpdateInfo { homebbs: Some("OLDER".into()), ..Default::default() };
        assert!(!apply_update(&mut rec, wp::Type::User, &info2, 1000));
        assert_eq!(rec.first_homebbs, "HOME1");
    }

    #[test]
    fn empty_fields_filled_regardless_of_type() {
        let mut rec = make_record("N7LEM");
        let info1 = wp::UpdateInfo { homebbs: Some("HOME".into()), ..Default::default() };
        apply_update(&mut rec, wp::Type::User, &info1, 1000);

        let info2 = wp::UpdateInfo { name: Some("New Name".into()), ..Default::default() };
        apply_update(&mut rec, wp::Type::Guessed, &info2, 2000);

        assert_eq!(rec.name, "New Name");
    }

    #[test]
    fn seen_count_increments() {
        let mut rec = make_record("N7LEM");
        let info = wp::UpdateInfo { homebbs: Some("HOME".into()), ..Default::default() };
        apply_update(&mut rec, wp::Type::User, &info, 1000);
        apply_update(&mut rec, wp::Type::User, &info, 2000);
        assert_eq!(rec.seen_count, 2);
    }

    #[test]
    fn qth_and_zip_dual_copy() {
        let mut rec = make_record("N7LEM");
        let info1 = wp::UpdateInfo {
            qth: Some("New York".into()),
            zip: Some("10001".into()),
            ..Default::default()
        };
        apply_update(&mut rec, wp::Type::User, &info1, 1000);

        let info2 = wp::UpdateInfo {
            qth: Some("Boston".into()),
            zip: Some("02101".into()),
            ..Default::default()
        };
        apply_update(&mut rec, wp::Type::Inferred, &info2, 2000);

        assert_eq!(rec.first_qth, "New York");
        assert_eq!(rec.second_qth, "Boston");
        assert_eq!(rec.first_zip, "10001");
        assert_eq!(rec.second_zip, "02101");
    }

    #[test]
    fn homebbs_uppercased() {
        let mut rec = make_record("N7LEM");
        let info = wp::UpdateInfo { homebbs: Some("w1aw".into()), ..Default::default() };
        apply_update(&mut rec, wp::Type::User, &info, 1000);
        assert_eq!(rec.first_homebbs, "W1AW");
    }

    // -- Homebbs resolution tests --

    #[test]
    fn resolve_homebbs_prefers_first() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = "HOME1".into();
        rec.second_homebbs = "HOME2".into();
        assert_eq!(resolve_homebbs(&rec), Some("HOME1"));
    }

    #[test]
    fn resolve_homebbs_falls_back_to_second() {
        let mut rec = make_record("N7LEM");
        rec.second_homebbs = "BACKUP".into();
        assert_eq!(resolve_homebbs(&rec), Some("BACKUP"));
    }

    #[test]
    fn resolve_homebbs_none_if_empty() {
        let rec = make_record("N7LEM");
        assert_eq!(resolve_homebbs(&rec), None);
    }

    // -- Promotion tests --

    #[test]
    fn promote_after_threshold() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = "OLD".into();
        rec.second_homebbs = "NEW".into();
        rec.second_qth = "Boston".into();
        rec.second_zip = "02101".into();
        rec.last_modified = 1000;

        assert!(!promote_if_stable(&mut rec, 1000 + PROMOTE_THRESHOLD_SECS - 1));
        assert_eq!(rec.first_homebbs, "OLD");

        assert!(promote_if_stable(&mut rec, 1000 + PROMOTE_THRESHOLD_SECS));
        assert_eq!(rec.first_homebbs, "NEW");
        assert_eq!(rec.first_qth, "Boston");
        assert_eq!(rec.first_zip, "02101");
        assert!(rec.changed);
    }

    #[test]
    fn no_promote_when_equal() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = "SAME".into();
        rec.second_homebbs = "SAME".into();
        rec.last_modified = 1000;

        assert!(!promote_if_stable(&mut rec, 1000 + PROMOTE_THRESHOLD_SECS + 1));
        assert!(!rec.changed);
    }

    #[test]
    fn no_promote_when_second_empty() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = "HOME".into();
        rec.last_modified = 1000;

        assert!(!promote_if_stable(&mut rec, 1000 + PROMOTE_THRESHOLD_SECS + 1));
    }

    // -- Broadcast generation tests --

    #[test]
    fn broadcast_generates_body() {
        let mut rec = wp::Record::new("N7LEM");
        rec.first_homebbs = "W1AW".into();
        rec.name = "Hiram".into();
        rec.first_qth = "Newington".into();
        rec.first_zip = "06111".into();
        rec.wp_type = wp::Type::User;
        rec.changed = true;
        rec.last_modified = 1_705_276_800; // ~2024-01-15

        let body = create_broadcast(std::iter::once(&rec), 5 * 86400, 1_705_276_800 + 100).unwrap();
        assert!(body.contains("N7LEM/U"));
        assert!(body.contains("@ W1AW"));
        assert!(body.contains("zip 06111"));
        assert!(body.contains("Hiram"));
        assert!(body.contains("Newington"));
        assert!(body.ends_with("\r\n"));
    }

    #[test]
    fn broadcast_none_when_no_changes() {
        let rec = wp::Record::new("N7LEM");
        assert!(create_broadcast(std::iter::once(&rec), 5 * 86400, 2000).is_none());
    }

    #[test]
    fn broadcast_skips_old_records() {
        let mut rec = wp::Record::new("N7LEM");
        rec.first_homebbs = "W1AW".into();
        rec.changed = true;
        rec.last_modified = 100;

        assert!(create_broadcast(std::iter::once(&rec), 5 * 86400, 1_000_000).is_none());
    }

    #[test]
    fn unix_days_to_ymd_basic() {
        let (y, m, d) = super::unix_days_to_ymd(19737);
        assert_eq!(y, 2024);
        assert_eq!(m, 1);
        assert_eq!(d, 15);
    }
}
