// SPDX-License-Identifier: ISC

use jiff::civil::date;

use super::*;

#[test]
fn a_disposition_is_named_in_lower_case_and_read_back() {
    for (kind, name) in [
        (Kind::Delivered, "delivered"),
        (Kind::Forwarded, "forwarded"),
        (Kind::Rejected, "rejected"),
        (Kind::Returned, "returned"),
    ] {
        assert_eq!(kind.to_string(), name);
        assert_eq!(name.parse(), Ok(kind));
    }
}

#[test]
fn a_line_is_what_the_handler_wrote_without_the_space_around_it() {
    assert_eq!("  by telephone ".parse::<Line>().unwrap().as_str(), "by telephone");
    assert_eq!("".parse::<Line>(), Err(NotALine));
    assert_eq!("  ".parse::<Line>(), Err(NotALine));
    assert_eq!("two\nlines".parse::<Line>(), Err(NotALine));
}

#[test]
fn a_period_has_every_moment_of_its_first_and_last_days_and_no_other() {
    let period = Period::new(date(2026, 11, 1), date(2026, 11, 30)).unwrap();
    let within = |text: &str| period.contains(text.parse().unwrap());
    assert!(!within("2026-10-31T23:59:59.999Z"));
    assert!(within("2026-11-01T00:00:00Z"));
    assert!(within("2026-11-30T23:59:59.999Z"));
    assert!(!within("2026-12-01T00:00:00Z"));
    assert_eq!(Period::new(date(2026, 11, 2), date(2026, 11, 1)), None);
}

#[test]
fn the_month_to_a_day_begins_on_its_first() {
    let period = Period::month_to(date(2026, 12, 26));
    assert_eq!((period.first(), period.last()), (date(2026, 12, 1), date(2026, 12, 26)));
}

#[test]
fn a_tally_counts_each_kind() {
    let tally: Tally = [Kind::Returned, Kind::Delivered, Kind::Returned].into_iter().collect();
    assert_eq!(tally, Tally { delivered: 1, forwarded: 0, rejected: 0, returned: 2 });
    assert_eq!(tally.total(), 3);
}

#[test]
fn each_refusal_says_what_the_radiogram_is() {
    let w1aw = urf::station::testing::who("W1AW");
    for (refused, text) in [
        (Refused::TaggedAlready, "is a radiogram already"),
        (Refused::NotARadiogram, "is not a radiogram"),
        (Refused::NotWaiting, "is not waiting here for a handler"),
        (Refused::ClaimedBy(w1aw), "is claimed by W1AW"),
        (Refused::NotClaimed, "is not claimed"),
        (Refused::NoDisposition, "has no disposition yet"),
        (Refused::Done, "is done"),
    ] {
        assert_eq!(refused.to_string(), text);
    }
}

#[test]
fn an_age_is_in_minutes_then_from_an_hour_in_hours_and_from_two_days_in_days() {
    let now = Timestamp::constant(1_700_000_000, 0);
    let age = |minutes| Age::of(now - SignedDuration::from_mins(minutes), now).to_string();
    assert_eq!(
        [-5, 0, 59, 60, 119, 47 * 60 + 59, 48 * 60, 73 * 60].map(age),
        ["0m", "0m", "59m", "1h", "1h", "47h", "2d", "3d"]
    );
    assert_eq!(format!("{:>4}|", Age::of(now, now)), "  0m|");
}
