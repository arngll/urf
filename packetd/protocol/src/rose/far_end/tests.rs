// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use urf::types::rose::testing::rose_address;

use super::*;
use crate::tests::strategy;

fn x121(digits: &str) -> Address {
    Address::parse_str(digits).unwrap()
}

fn table(entries: &[(&str, u32, Workarounds)]) -> Table {
    entries
        .iter()
        .map(|&(prefix, digits, workarounds)| (x121(prefix).prefix(digits), workarounds))
        .collect()
}

#[test]
fn an_address_has_the_workarounds_of_the_longest_prefix_that_matches_it_alone() {
    let table = table(&[
        ("2080000000", 4, Workarounds::NO_INTERRUPTS),
        ("2080930000", 6, Workarounds::LONG_DATA_PACKETS),
        ("2080940000", 6, Workarounds::empty()),
    ]);
    assert_eq!(table.workarounds_for(&x121("2080931214")), Workarounds::LONG_DATA_PACKETS);
    assert_eq!(table.workarounds_for(&x121("2080941214")), Workarounds::empty());
    assert_eq!(table.workarounds_for(&x121("2080123456")), Workarounds::NO_INTERRUPTS);
}

#[test]
fn an_address_no_prefix_matches_has_no_workarounds() {
    let table = table(&[("2080000000", 4, Workarounds::NO_INTERRUPTS)]);
    assert_eq!(table.workarounds_for(&x121("3020123456")), Workarounds::empty());
    assert_eq!(Table::default().workarounds_for(&x121("2080123456")), Workarounds::empty());
}

#[test]
fn a_prefix_given_again_replaces_its_workarounds() {
    let table = table(&[
        ("2080930000", 6, Workarounds::LONG_DATA_PACKETS),
        ("2080939999", 6, Workarounds::MESSAGE_PER_PACKET),
    ]);
    assert_eq!(table.workarounds_for(&x121("2080931214")), Workarounds::MESSAGE_PER_PACKET);
}

#[test]
fn a_prefix_of_no_digits_matches_every_address_that_no_longer_prefix_does() {
    let table = table(&[
        ("0000000000", 0, Workarounds::RESEND_AFTER_RESET),
        ("2080000000", 4, Workarounds::NO_INTERRUPTS),
    ]);
    assert_eq!(table.workarounds_for(&x121("3020123456")), Workarounds::RESEND_AFTER_RESET);
    assert_eq!(table.workarounds_for(&x121("2080123456")), Workarounds::NO_INTERRUPTS);
}

type Entry = (Address, u32, Workarounds);

fn entries_near(address: Address) -> impl Strategy<Value = Vec<Entry>> {
    let near = prop_oneof![3 => Just(address), 1 => rose_address()];
    let workarounds = (0u8..16).prop_map(Workarounds::from_bits_truncate);
    prop::collection::vec((near, 0u32..=10, workarounds), 0..12)
}

fn longest_by_scan(entries: &[Entry], address: &Address) -> Workarounds {
    let mut longest = (0, Workarounds::empty());
    for &(prefix, digits, workarounds) in entries {
        let counted = usize::try_from(digits).unwrap();
        let matches = prefix.digits()[..counted] == address.digits()[..counted];
        if matches && digits >= longest.0 {
            longest = (digits, workarounds);
        }
    }
    longest.1
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn the_longest_match_is_what_a_scan_of_every_entry_finds(
        (address, entries) in rose_address()
            .prop_flat_map(|address| (Just(address), entries_near(address))),
    ) {
        let table: Table = entries
            .iter()
            .map(|&(prefix, digits, workarounds)| (prefix.prefix(digits), workarounds))
            .collect();
        prop_assert_eq!(table.workarounds_for(&address), longest_by_scan(&entries, &address));
    }
}
