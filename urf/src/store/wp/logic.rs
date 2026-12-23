// SPDX-License-Identifier: ISC

//! What the White Pages keep about a station, and what a broadcast contains.
//!
//! Design: [white-pages](/docs/ubbnode/design/white-pages.md)

use jiff::{SignedDuration, Timestamp};

use crate::types::wp;

use crate::config;

use crate::types::message;

use crate::types::station;

pub const PROMOTE_THRESHOLD: SignedDuration = SignedDuration::from_hours(30 * 24);

const BROADCAST_LIMIT: usize = 100_000;
/// The maximum age of a change that a broadcast includes.
pub const BROADCAST_AGE: SignedDuration = SignedDuration::from_hours(5 * 24);

struct Copies<'a, T> {
    stated: &'a mut T,
    heard: &'a mut T,
}

impl<T: Clone + PartialEq> Copies<'_, T> {
    fn take(self, said: &T, from_the_station: bool, absent: impl Fn(&T) -> bool) -> bool {
        if absent(said) {
            return false;
        }
        if from_the_station {
            if self.stated == said && self.heard == said {
                return false;
            }
            self.stated.clone_from(said);
            self.heard.clone_from(said);
            return true;
        }
        let mut changed = false;
        if self.heard != said {
            self.heard.clone_from(said);
            changed = true;
        }
        if absent(self.stated) {
            self.stated.clone_from(self.heard);
            changed = true;
        }
        changed
    }

    fn promote(self, absent: impl Fn(&T) -> bool) -> bool {
        if absent(self.heard) || self.stated == self.heard {
            return false;
        }
        self.stated.clone_from(self.heard);
        true
    }
}

pub(crate) fn apply_update(
    record: &mut wp::Record,
    wp_type: wp::Type,
    info: &wp::UpdateInfo,
    at: Timestamp,
) -> bool {
    record.seen_count = record.seen_count.saturating_add(1);
    record.last_seen = Some(record.last_seen.map_or(at, |seen| seen.max(at)));
    if record.last_modified.is_some_and(|modified| at < modified) {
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
        .take(&info.homebbs, from_the_station, Option::is_none);
    changed |= Copies { stated: &mut record.first_qth, heard: &mut record.second_qth }.take(
        &said(&info.qth),
        from_the_station,
        String::is_empty,
    );
    changed |= Copies { stated: &mut record.first_zip, heard: &mut record.second_zip }.take(
        &said(&info.zip),
        from_the_station,
        String::is_empty,
    );

    if changed {
        record.changed = true;
        record.last_modified = Some(at);
        record.wp_type = record.wp_type.max(wp_type);
    }
    true
}

pub(crate) fn resolve_homebbs(record: &wp::Record) -> Option<&message::At> {
    record.first_homebbs.as_ref().or(record.second_homebbs.as_ref())
}

pub(crate) fn promote_if_stable(record: &mut wp::Record, now: Timestamp) -> bool {
    let waited = record
        .last_modified
        .is_none_or(|modified| now.duration_since(modified) >= PROMOTE_THRESHOLD);
    if !waited {
        return false;
    }
    let homebbs = Copies { stated: &mut record.first_homebbs, heard: &mut record.second_homebbs }
        .promote(Option::is_none);
    let qth = Copies { stated: &mut record.first_qth, heard: &mut record.second_qth }
        .promote(String::is_empty);
    let zip = Copies { stated: &mut record.first_zip, heard: &mut record.second_zip }
        .promote(String::is_empty);
    let promoted = homebbs || qth || zip;
    if promoted {
        record.changed = true;
        record.last_modified = Some(now);
    }
    promoted
}

fn said_or_unknown(text: &str) -> &str {
    if text.is_empty() { "?" } else { text }
}

fn broadcast_line(record: &wp::Record) -> String {
    let date =
        crate::types::time::utc(record.last_modified.unwrap_or(Timestamp::UNIX_EPOCH), "%y%m%d");
    format!(
        "On {date} {}/{} @ {} zip {} {} {}\r\n",
        record.callsign,
        record.wp_type,
        record.first_homebbs.as_deref().unwrap_or_default(),
        said_or_unknown(&record.first_zip),
        said_or_unknown(&record.name),
        said_or_unknown(&record.first_qth),
    )
}

pub fn create_broadcast<'a>(
    records: impl Iterator<Item = &'a wp::Record>,
    max_age: SignedDuration,
    now: Timestamp,
) -> Option<String> {
    let oldest = now.checked_sub(max_age).unwrap_or(Timestamp::MIN);
    let mut body = String::new();
    let worth_saying = |record: &&wp::Record| {
        record.changed
            && record.last_modified.is_some_and(|modified| modified >= oldest)
            && record.first_homebbs.is_some()
    };
    for record in records.filter(worth_saying) {
        body.push_str(&broadcast_line(record));
        if body.len() > BROADCAST_LIMIT {
            break;
        }
    }
    (!body.is_empty()).then_some(body)
}

/// Build the bulletin that carries a broadcast to one address.
pub fn broadcast_message(
    from: &station::Id,
    to: &config::WpAddress,
    body: &str,
    now: Timestamp,
) -> (message::New, String) {
    let header = message::New {
        msg_type: message::Type::Bulletin,
        from: from.into(),
        dst: message::Destination::Station { to: to.to.clone(), at: to.at.clone() },
        subject: "WP Update".into(),
        created: now,
        ..Default::default()
    };
    (header, body.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    // -- Dual-copy update tests --

    fn make_record(call: &str) -> wp::Record {
        wp::Record::new(wp::callsign(call).unwrap())
    }

    #[test]
    fn user_update_fills_both_copies() {
        let mut rec = make_record("N7LEM");
        let info = wp::UpdateInfo {
            homebbs: message::At::new("W1AW"),
            name: Some("Test".into()),
            ..Default::default()
        };
        assert!(apply_update(&mut rec, wp::Type::User, &info, ts(1000)));
        assert_eq!(rec.first_homebbs, message::At::new("W1AW"));
        assert_eq!(rec.second_homebbs, message::At::new("W1AW"));
        assert_eq!(rec.name, "Test");
        assert!(rec.changed);
    }

    #[test]
    fn inferred_only_updates_second() {
        let mut rec = make_record("N7LEM");
        let info1 = wp::UpdateInfo { homebbs: message::At::new("ORIGINAL"), ..Default::default() };
        apply_update(&mut rec, wp::Type::User, &info1, ts(1000));

        let info2 = wp::UpdateInfo { homebbs: message::At::new("MOVED"), ..Default::default() };
        apply_update(&mut rec, wp::Type::Inferred, &info2, ts(2000));

        assert_eq!(rec.first_homebbs, message::At::new("ORIGINAL"));
        assert_eq!(rec.second_homebbs, message::At::new("MOVED"));
    }

    #[test]
    fn stale_timestamp_rejected() {
        let mut rec = make_record("N7LEM");
        let info = wp::UpdateInfo { homebbs: message::At::new("HOME1"), ..Default::default() };
        apply_update(&mut rec, wp::Type::User, &info, ts(2000));

        let info2 = wp::UpdateInfo { homebbs: message::At::new("OLDER"), ..Default::default() };
        assert!(!apply_update(&mut rec, wp::Type::User, &info2, ts(1000)));
        assert_eq!(rec.first_homebbs, message::At::new("HOME1"));
        assert_eq!((rec.seen_count, rec.last_seen), (2, Some(ts(2000))), "refused, but seen");
    }

    #[test]
    fn empty_fields_filled_regardless_of_type() {
        let mut rec = make_record("N7LEM");
        let info1 = wp::UpdateInfo { homebbs: message::At::new("HOME"), ..Default::default() };
        apply_update(&mut rec, wp::Type::User, &info1, ts(1000));

        let info2 = wp::UpdateInfo { name: Some("New Name".into()), ..Default::default() };
        apply_update(&mut rec, wp::Type::Guessed, &info2, ts(2000));

        assert_eq!(rec.name, "New Name");
    }

    #[test]
    fn seen_count_increments() {
        let mut rec = make_record("N7LEM");
        let info = wp::UpdateInfo { homebbs: message::At::new("HOME"), ..Default::default() };
        apply_update(&mut rec, wp::Type::User, &info, ts(1000));
        apply_update(&mut rec, wp::Type::User, &info, ts(2000));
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
        apply_update(&mut rec, wp::Type::User, &info1, ts(1000));

        let info2 = wp::UpdateInfo {
            qth: Some("Boston".into()),
            zip: Some("02101".into()),
            ..Default::default()
        };
        apply_update(&mut rec, wp::Type::Inferred, &info2, ts(2000));

        assert_eq!(rec.first_qth, "New York");
        assert_eq!(rec.second_qth, "Boston");
        assert_eq!(rec.first_zip, "10001");
        assert_eq!(rec.second_zip, "02101");
    }

    #[test]
    fn homebbs_uppercased() {
        let mut rec = make_record("N7LEM");
        let info = wp::UpdateInfo { homebbs: message::At::new("w1aw"), ..Default::default() };
        apply_update(&mut rec, wp::Type::User, &info, ts(1000));
        assert_eq!(rec.first_homebbs, message::At::new("W1AW"));
    }

    // -- Homebbs resolution tests --

    #[test]
    fn resolve_homebbs_prefers_first() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("HOME1");
        rec.second_homebbs = message::At::new("HOME2");
        assert_eq!(resolve_homebbs(&rec), message::At::new("HOME1").as_ref());
    }

    #[test]
    fn resolve_homebbs_falls_back_to_second() {
        let mut rec = make_record("N7LEM");
        rec.second_homebbs = message::At::new("BACKUP");
        assert_eq!(resolve_homebbs(&rec), message::At::new("BACKUP").as_ref());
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
        rec.first_homebbs = message::At::new("OLD");
        rec.second_homebbs = message::At::new("NEW");
        rec.second_qth = "Boston".into();
        rec.second_zip = "02101".into();
        rec.last_modified = Some(ts(1000));

        assert!(!promote_if_stable(
            &mut rec,
            ts(1000) + PROMOTE_THRESHOLD - SignedDuration::from_secs(1)
        ));
        assert_eq!(rec.first_homebbs, message::At::new("OLD"));

        assert!(promote_if_stable(&mut rec, ts(1000) + PROMOTE_THRESHOLD));
        assert_eq!(rec.first_homebbs, message::At::new("NEW"));
        assert_eq!(rec.first_qth, "Boston");
        assert_eq!(rec.first_zip, "02101");
        assert!(rec.changed);
    }

    #[test]
    fn a_qth_or_zip_that_differs_alone_is_promoted_and_nothing_known_is_lost() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("W1AW");
        rec.first_qth = "New York".into();
        rec.second_qth = "Boston".into();
        rec.first_zip = "10001".into();
        rec.last_modified = Some(ts(1000));

        assert!(promote_if_stable(&mut rec, ts(1000) + PROMOTE_THRESHOLD));
        assert_eq!(rec.first_homebbs, message::At::new("W1AW"));
        assert_eq!(rec.first_qth, "Boston");
        assert_eq!(rec.first_zip, "10001");
    }

    #[test]
    fn a_promotion_is_a_change_dated_now_so_a_broadcast_includes_it() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("OLD");
        rec.second_homebbs = message::At::new("W1AW");
        rec.name = "Hiram".into();
        rec.last_modified = Some(ts(1_700_000_000));

        let now = ts(1_705_276_800);
        assert!(promote_if_stable(&mut rec, now));
        assert_eq!(rec.last_modified, Some(now));
        assert_eq!(
            create_broadcast(std::iter::once(&rec), BROADCAST_AGE, now).as_deref(),
            Some("On 240115 N7LEM/G @ W1AW zip ? Hiram ?\r\n")
        );
    }

    #[test]
    fn no_promote_when_equal() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("SAME");
        rec.second_homebbs = message::At::new("SAME");
        rec.last_modified = Some(ts(1000));

        assert!(!promote_if_stable(
            &mut rec,
            ts(1000) + PROMOTE_THRESHOLD + SignedDuration::from_secs(1)
        ));
        assert!(!rec.changed);
    }

    #[test]
    fn no_promote_when_second_empty() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("HOME");
        rec.last_modified = Some(ts(1000));

        assert!(!promote_if_stable(
            &mut rec,
            ts(1000) + PROMOTE_THRESHOLD + SignedDuration::from_secs(1)
        ));
    }

    // -- Broadcast generation tests --

    #[test]
    fn broadcast_generates_body() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("W1AW");
        rec.name = "Hiram".into();
        rec.first_qth = "Newington".into();
        rec.first_zip = "06111".into();
        rec.wp_type = wp::Type::User;
        rec.changed = true;
        rec.last_modified = Some(ts(1_705_276_800));

        let body = create_broadcast(
            std::iter::once(&rec),
            SignedDuration::from_hours(5 * 24),
            ts(1_705_276_800 + 100),
        )
        .unwrap();
        assert_eq!(body, "On 240115 N7LEM/U @ W1AW zip 06111 Hiram Newington\r\n");
    }

    #[test]
    fn broadcast_none_when_no_changes() {
        let rec = make_record("N7LEM");
        assert!(
            create_broadcast(std::iter::once(&rec), SignedDuration::from_hours(5 * 24), ts(2000))
                .is_none()
        );
    }

    #[test]
    fn broadcast_skips_old_records() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("W1AW");
        rec.changed = true;
        rec.last_modified = Some(ts(100));

        assert!(
            create_broadcast(
                std::iter::once(&rec),
                SignedDuration::from_hours(5 * 24),
                ts(1_000_000)
            )
            .is_none()
        );
    }

    #[test]
    fn a_broadcast_line_dates_a_record_by_when_it_last_changed() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("W1AW");
        rec.name = "Dan".into();
        rec.first_qth = "Seattle".into();
        rec.first_zip = "98101".into();
        rec.wp_type = wp::Type::User;
        rec.last_modified = Some(ts(19737 * 86400));
        rec.changed = true;

        assert_eq!(
            create_broadcast(std::iter::once(&rec), SignedDuration::MAX, ts(19737 * 86400))
                .unwrap(),
            "On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle\r\n"
        );
    }
    #[test]
    fn a_broadcast_is_a_bulletin_titled_wp_update() {
        let to: crate::config::WpAddress = "WP@W1AW".parse().unwrap();
        let from = station::Id::parse("N7LEM").unwrap();
        let body = "On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle\r\n".to_owned();

        let (header, text) = broadcast_message(&from, &to, &body, ts(1000));

        assert_eq!(
            header,
            message::New {
                msg_type: message::Type::Bulletin,
                from: "N7LEM".into(),
                dst: crate::test_util::station("WP", "W1AW"),
                subject: "WP Update".into(),
                created: ts(1000),
                ..Default::default()
            }
        );
        assert_eq!(text, body);
    }
}
