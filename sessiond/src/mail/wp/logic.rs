// SPDX-License-Identifier: MIT

//! What the White Pages keep about a station, and what a broadcast says.
//!
//! Design: [white-pages](/docs/design/white-pages.md)

use crate::types::wp;

const RESERVED: &[&str] = &[
    "AMPR", "CMS", "FILE", "GATEWAY", "MCAST", "RELAY", "RMS", "SERVER", "SMTP", "SWITCH", "SYNC",
    "SYSOP", "SYSTEM", "WINLINK",
];

pub const PROMOTE_THRESHOLD_SECS: u64 = 30 * 24 * 60 * 60;

const BROADCAST_LIMIT: usize = 100_000;

pub(crate) fn is_valid_wp_call(call: &str) -> bool {
    (3..=7).contains(&call.len())
        && call.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
        && call.chars().any(|ch| ch.is_ascii_alphabetic())
        && call.chars().any(|ch| ch.is_ascii_digit())
}

pub(crate) fn is_system_call(call: &str) -> bool {
    RESERVED.iter().any(|reserved| call.eq_ignore_ascii_case(reserved))
}

pub(crate) fn validate_wp_call(call: &str) -> bool {
    is_valid_wp_call(call) && !is_system_call(call)
}

struct Copies<'a> {
    stated: &'a mut String,
    heard: &'a mut String,
}

impl Copies<'_> {
    fn take(self, said: &str, from_the_station: bool) -> bool {
        if said.is_empty() {
            return false;
        }
        if from_the_station {
            if self.stated == said && self.heard == said {
                return false;
            }
            self.stated.clear();
            self.stated.push_str(said);
            self.heard.clear();
            self.heard.push_str(said);
            return true;
        }
        let mut changed = false;
        if self.heard != said {
            self.heard.clear();
            self.heard.push_str(said);
            changed = true;
        }
        if self.stated.is_empty() {
            self.stated.push_str(self.heard);
            changed = true;
        }
        changed
    }
}

pub fn apply_update(
    record: &mut wp::Record,
    wp_type: wp::Type,
    info: &wp::UpdateInfo,
    timestamp: u64,
) -> bool {
    record.seen_count = record.seen_count.saturating_add(1);
    record.last_seen = record.last_seen.max(timestamp);
    if timestamp > 0 && record.last_modified > 0 && timestamp < record.last_modified {
        return false;
    }
    let from_the_station = wp_type == wp::Type::User;
    let said = |text: &Option<String>| text.clone().unwrap_or_default();

    let mut changed = false;
    let name = said(&info.name);
    if !name.is_empty()
        && (record.name.is_empty() || wp_type >= record.wp_type)
        && record.name != name
    {
        record.name = name;
        changed = true;
    }
    changed |= Copies { stated: &mut record.first_homebbs, heard: &mut record.second_homebbs }
        .take(&said(&info.homebbs).to_ascii_uppercase(), from_the_station);
    changed |= Copies { stated: &mut record.first_qth, heard: &mut record.second_qth }
        .take(&said(&info.qth), from_the_station);
    changed |= Copies { stated: &mut record.first_zip, heard: &mut record.second_zip }
        .take(&said(&info.zip), from_the_station);

    if changed {
        record.changed = true;
        record.last_modified = timestamp;
        record.wp_type = record.wp_type.max(wp_type);
    }
    true
}

pub fn resolve_homebbs(record: &wp::Record) -> Option<&str> {
    [&record.first_homebbs, &record.second_homebbs]
        .into_iter()
        .map(String::as_str)
        .find(|homebbs| !homebbs.is_empty())
}

pub fn promote_if_stable(record: &mut wp::Record, now: u64) -> bool {
    let waited = now.saturating_sub(record.last_modified) >= PROMOTE_THRESHOLD_SECS;
    let differs =
        !record.second_homebbs.is_empty() && record.second_homebbs != record.first_homebbs;
    if !(waited && differs) {
        return false;
    }
    record.first_homebbs = record.second_homebbs.clone();
    record.first_qth = record.second_qth.clone();
    record.first_zip = record.second_zip.clone();
    record.changed = true;
    true
}

fn said_or_unknown(text: &str) -> &str {
    if text.is_empty() { "?" } else { text }
}

fn broadcast_line(record: &wp::Record) -> String {
    let date = jiff::civil::Date::new(1970, 1, 1)
        .expect("epoch")
        .checked_add(
            jiff::Span::new().days(i64::try_from(record.last_modified / 86400).unwrap_or(0)),
        )
        .unwrap_or_else(|_| jiff::civil::Date::new(1970, 1, 1).expect("epoch"));
    let kind = match record.wp_type {
        wp::Type::User => 'U',
        wp::Type::Inferred => 'I',
        wp::Type::Guessed => 'G',
    };
    format!(
        "On {:02}{:02}{:02} {}/{kind} @ {} zip {} {} {}\r\n",
        date.year() % 100,
        date.month(),
        date.day(),
        record.callsign,
        record.first_homebbs,
        said_or_unknown(&record.first_zip),
        said_or_unknown(&record.name),
        said_or_unknown(&record.first_qth),
    )
}

pub fn create_broadcast<'a>(
    records: impl Iterator<Item = &'a wp::Record>,
    max_age_secs: u64,
    now: u64,
) -> Option<String> {
    let oldest = now.saturating_sub(max_age_secs);
    let mut body = String::new();
    let worth_saying = |record: &&wp::Record| {
        record.changed && record.last_modified >= oldest && !record.first_homebbs.is_empty()
    };
    for record in records.filter(worth_saying) {
        body.push_str(&broadcast_line(record));
        if body.len() > BROADCAST_LIMIT {
            break;
        }
    }
    (!body.is_empty()).then_some(body)
}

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
        assert_eq!((rec.seen_count, rec.last_seen), (2, 2000), "refused, but seen");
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
    fn a_broadcast_line_dates_a_record_by_when_it_last_changed() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = "W1AW".into();
        rec.name = "Dan".into();
        rec.first_qth = "Seattle".into();
        rec.first_zip = "98101".into();
        rec.wp_type = wp::Type::User;
        rec.last_modified = 19737 * 86400;
        rec.changed = true;

        assert_eq!(
            create_broadcast(std::iter::once(&rec), u64::MAX, 19737 * 86400).unwrap(),
            "On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle\r\n"
        );
    }
}
