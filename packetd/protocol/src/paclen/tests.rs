// SPDX-License-Identifier: ISC

use std::num::NonZeroU16;

use proptest::prelude::*;

use super::{Counts, Range, Tally, effective};

const DIRECT: usize = 20;
const TWO_DIGIPEATERS: usize = 34;

const NONE_LOST: f64 = 0.0;
const ONE_IN_20_LOST: f64 = 0.000_185_83;
const LOST_8_PERCENT: f64 = 0.000_302_06;
const LOST_24_PERCENT: f64 = 0.000_993_84;
const LOST_50_PERCENT: f64 = 0.002_508_25;
const LOST_75_PERCENT: f64 = 0.005_010_22;

fn size(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap()
}

fn range(floor: u16, ceiling: u16) -> Range {
    Range::new(size(floor), size(ceiling)).unwrap()
}

#[test]
fn a_range_with_its_floor_above_its_ceiling_does_not_exist() {
    assert_eq!(Range::new(size(65), size(64)), None);
}

#[test]
fn one_size_is_a_range_whose_ends_are_the_same() {
    assert_eq!(Range::from(size(160)), range(160, 160));
}

#[test]
fn a_range_held_to_a_size_between_its_ends_keeps_its_floor() {
    assert_eq!(range(64, 236).held_to(size(178)), range(64, 178));
}

#[test]
fn a_range_held_to_a_size_under_its_floor_is_that_size() {
    assert_eq!(range(64, 236).held_to(size(40)), range(40, 40));
}

#[test]
fn a_range_held_to_a_size_over_its_ceiling_is_unchanged() {
    assert_eq!(range(64, 236).held_to(size(256)), range(64, 236));
}

#[test]
fn a_link_that_loses_nothing_is_at_the_ceiling() {
    assert_eq!(effective(NONE_LOST, DIRECT, range(64, 236)), size(236));
    assert_eq!(effective(NONE_LOST, DIRECT, range(64, 65_535)), size(65_535));
}

#[test]
fn a_link_that_loses_one_frame_in_twenty_stays_at_the_ceiling() {
    assert_eq!(effective(ONE_IN_20_LOST, DIRECT, range(64, 256)), size(256));
    assert_eq!(effective(ONE_IN_20_LOST, DIRECT, range(64, 236)), size(236));
}

#[test]
fn a_link_that_loses_8_percent_of_its_256_octet_frames_cuts_at_224() {
    assert_eq!(effective(LOST_8_PERCENT, DIRECT, range(32, 256)), size(224));
}

#[test]
fn a_link_that_loses_24_percent_of_its_256_octet_frames_cuts_at_128() {
    assert_eq!(effective(LOST_24_PERCENT, DIRECT, range(32, 256)), size(128));
}

#[test]
fn a_link_that_loses_half_its_256_octet_frames_cuts_at_64() {
    assert_eq!(effective(LOST_50_PERCENT, DIRECT, range(32, 256)), size(64));
}

#[test]
fn a_link_that_loses_75_percent_of_its_256_octet_frames_cuts_at_the_floor() {
    assert_eq!(effective(LOST_75_PERCENT, DIRECT, range(64, 256)), size(64));
    assert_eq!(effective(LOST_75_PERCENT, DIRECT, range(50, 256)), size(50));
}

#[test]
fn a_link_that_loses_every_octet_cuts_at_the_floor() {
    assert_eq!(effective(1.0, DIRECT, range(1, 256)), size(1));
}

#[test]
fn digipeaters_make_the_best_size_longer() {
    assert_eq!(effective(LOST_50_PERCENT, TWO_DIGIPEATERS, range(32, 256)), size(96));
}

#[test]
fn a_range_of_one_size_never_moves() {
    assert_eq!(effective(LOST_75_PERCENT, DIRECT, size(160).into()), size(160));
}

#[test]
fn counts_with_no_history_have_no_estimate_of_the_loss() {
    assert_eq!(Counts::default().loss(), None);
}

#[test]
fn the_loss_is_the_frames_lost_for_each_octet_sent() {
    let mut counts = Counts::default();
    counts.sent(1000);
    counts.sent(1000);
    counts.lost(1);
    assert_eq!(counts, Counts { octets: 2000.0, lost: 1.0 });
    assert_eq!(counts.loss(), Some(0.0005));
}

#[test]
fn a_loss_of_zero_is_an_estimate() {
    let mut counts = Counts::default();
    counts.sent(1000);
    assert_eq!(counts.loss(), Some(0.0));
}

#[test]
fn both_counts_are_halved_when_the_octets_pass_the_horizon_and_not_when_they_reach_it() {
    let mut counts = Counts::default();
    counts.sent(8192);
    counts.lost(3);
    assert_eq!(counts, Counts { octets: 8192.0, lost: 3.0 });
    counts.sent(2);
    assert_eq!(counts, Counts { octets: 4097.0, lost: 1.5 });
}

#[test]
fn counts_that_pass_the_horizon_many_times_over_are_halved_until_they_are_within_it() {
    let mut counts = Counts { octets: 4000.0, lost: 4.0 };
    counts.sent(16_000);
    assert_eq!(counts, Counts { octets: 5000.0, lost: 1.0 });
}

#[test]
fn a_tally_counts_the_data_of_its_frames_the_overhead_of_each_and_its_losses() {
    let mut counts = Counts::default();
    counts.add(Tally { frames: 2, data: 300, lost: 1 }, 20);
    assert_eq!(counts, Counts { octets: 340.0, lost: 1.0 });
}

#[test]
fn a_loss_that_carries_the_counts_past_the_horizon_is_halved_with_what_was_sent() {
    let mut counts = Counts { octets: 8000.0, lost: 1.0 };
    counts.add(Tally { frames: 1, data: 980, lost: 1 }, 20);
    assert_eq!(counts, Counts { octets: 4500.0, lost: 1.0 });
}

#[test]
fn a_range_up_to_a_size_begins_at_64_or_at_the_size_when_that_is_less() {
    let ends = |most| {
        let range = Range::up_to(size(most));
        (range.floor().get(), range.ceiling().get())
    };
    assert_eq!(
        [ends(256), ends(65), ends(64), ends(50)],
        [(64, 256), (64, 65), (64, 64), (50, 50)]
    );
}

#[test]
fn a_range_is_shown_as_its_two_sizes_or_as_one_when_they_are_the_same() {
    assert_eq!(range(64, 236).to_string(), "64 to 236");
    assert_eq!(range(160, 160).to_string(), "160");
}

fn any_range() -> impl Strategy<Value = Range> {
    (1..=u16::MAX, 1..=u16::MAX).prop_map(|(a, b)| range(a.min(b), a.max(b)))
}

fn counted(octets: usize, lost: usize) -> Counts {
    let mut counts = Counts::default();
    counts.sent(octets);
    counts.lost(lost);
    counts
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn the_size_is_never_outside_its_bounds(
        octets in 1..=8192_usize,
        lost in 0..=8192_usize,
        overhead in 20..=77_usize,
        range in any_range(),
    ) {
        let size = effective(counted(octets, lost).loss().unwrap(), overhead, range);
        prop_assert!(range.floor() <= size && size <= range.ceiling());
    }

    #[test]
    fn the_size_never_rises_when_the_losses_rise(
        octets in 1000..=8192_usize,
        lost in 0..=100_usize,
        more in 1..=100_usize,
        overhead in 20..=77_usize,
        range in any_range(),
    ) {
        let before = effective(counted(octets, lost).loss().unwrap(), overhead, range);
        let after = effective(counted(octets, lost + more).loss().unwrap(), overhead, range);
        prop_assert!(after <= before);
    }

    #[test]
    fn the_size_is_the_ceiling_when_nothing_has_been_lost(
        octets in 1..=100_000_usize,
        overhead in 20..=77_usize,
        range in any_range(),
    ) {
        let loss = counted(octets, 0).loss().unwrap();
        prop_assert_eq!(effective(loss, overhead, range), range.ceiling());
    }
}
