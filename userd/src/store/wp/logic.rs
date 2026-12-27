// SPDX-License-Identifier: ISC

//! What the White Pages keep about a station.
//!
//! Design: [white-pages](/docs/userd/design/white-pages.md)

use bstr::BString;
use jiff::{SignedDuration, Timestamp};

use urf_mail::octets::one_line;
use userd_client::wp;

pub const PROMOTE_THRESHOLD: SignedDuration = SignedDuration::from_hours(30 * 24);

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
    let said = |text: &Option<BString>| text.clone().unwrap_or_default();

    let mut changed = false;
    let name = one_line(said(&info.name));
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
        &one_line(said(&info.qth)),
        from_the_station,
        |qth| qth.is_empty(),
    );
    changed |= Copies { stated: &mut record.first_zip, heard: &mut record.second_zip }.take(
        &said(&info.zip),
        from_the_station,
        |zip| zip.is_empty(),
    );

    if changed {
        record.changed = true;
        record.last_modified = Some(at);
        record.wp_type = record.wp_type.max(wp_type);
    }
    true
}

pub(crate) fn changed_since(record: &wp::Record, read: &wp::Record) -> bool {
    let seen_since =
        wp::Record { seen_count: record.seen_count, last_seen: record.last_seen, ..read.clone() };
    *record != seen_since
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
        .promote(|qth| qth.is_empty());
    let zip = Copies { stated: &mut record.first_zip, heard: &mut record.second_zip }
        .promote(|zip| zip.is_empty());
    let promoted = homebbs || qth || zip;
    if promoted {
        record.changed = true;
        record.last_modified = Some(now);
    }
    promoted
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf_mail::message;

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
    fn a_promotion_is_a_change_dated_now() {
        let mut rec = make_record("N7LEM");
        rec.first_homebbs = message::At::new("OLD");
        rec.second_homebbs = message::At::new("W1AW");
        rec.name = "Hiram".into();
        rec.last_modified = Some(ts(1_700_000_000));

        let now = ts(1_705_276_800);
        assert!(promote_if_stable(&mut rec, now));
        assert!(rec.changed);
        assert_eq!(rec.last_modified, Some(now));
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
}
