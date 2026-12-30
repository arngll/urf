// SPDX-License-Identifier: ISC

use super::*;

const SECOND: Duration = Duration::from_secs(1);
const HOUR: Duration = Duration::from_secs(60 * 60);

fn table() -> Table<&'static str, u8> {
    Table::holding(3)
}

#[test]
fn what_was_heard_is_forgotten_after_an_hour_of_silence() {
    let start = Instant::now();
    let mut table = table();
    assert_eq!(table.heard("N7LEM", 1, start), None);
    assert_eq!(table.heard("VK2DOT", 2, start + SECOND), None);
    assert_eq!(table.forget_silent(start + HOUR - SECOND), [""; 0]);
    assert_eq!(table.get(&"N7LEM"), Some(&1));
    assert_eq!(table.forget_silent(start + HOUR), ["N7LEM"]);
    assert_eq!(table.get(&"N7LEM"), None);
    assert_eq!(table.get(&"VK2DOT"), Some(&2));
}

#[test]
fn what_is_heard_again_has_its_new_value_and_another_hour() {
    let start = Instant::now();
    let mut table = table();
    table.heard("N7LEM", 1, start);
    assert_eq!(table.heard("N7LEM", 2, start + HOUR / 2), None);
    assert_eq!(table.get(&"N7LEM"), Some(&2));
    assert_eq!(table.forget_silent(start + HOUR + HOUR / 2 - SECOND), [""; 0]);
    assert_eq!(table.forget_silent(start + HOUR + HOUR / 2), ["N7LEM"]);
}

#[test]
fn a_table_may_forget_sooner() {
    let start = Instant::now();
    let mut table = table().forgetting_after(18 * SECOND);
    table.heard("N7LEM", 1, start);
    assert_eq!(table.forget_silent(start + 17 * SECOND), [""; 0]);
    assert_eq!(table.forget_silent(start + 18 * SECOND), ["N7LEM"]);
}

#[test]
fn one_more_than_the_table_holds_takes_the_place_of_the_one_heard_longest_ago() {
    let start = Instant::now();
    let mut table = table();
    table.heard("N7LEM", 1, start);
    table.heard("VK2DOT", 2, start + SECOND);
    table.heard("W1AW", 3, start + 2 * SECOND);
    assert_eq!(table.heard("N7LEM", 1, start + 3 * SECOND), None);
    assert_eq!(table.heard("KW1U", 4, start + 4 * SECOND), Some("VK2DOT"));
    assert_eq!(table.get(&"VK2DOT"), None);
    assert_eq!(table.get(&"N7LEM"), Some(&1));
    assert_eq!(table.get(&"W1AW"), Some(&3));
    assert_eq!(table.get(&"KW1U"), Some(&4));
}

#[test]
fn what_is_taken_is_gone() {
    let mut table = table();
    table.heard("N7LEM", 1, Instant::now());
    assert_eq!(table.take(&"N7LEM"), Some(1));
    assert_eq!(table.take(&"N7LEM"), None);
}

#[test]
fn a_value_that_is_replaced_keeps_the_time_of_the_one_before_it() {
    let start = Instant::now();
    let mut table = table();
    table.heard("N7LEM", 1, start);
    table.replace(&"N7LEM", 2);
    assert_eq!(table.get(&"N7LEM"), Some(&2));
    assert_eq!(table.forget_silent(start + HOUR), ["N7LEM"]);
}

#[test]
fn nothing_is_replaced_where_nothing_was_heard() {
    let mut table = table();
    table.replace(&"N7LEM", 2);
    assert_eq!(table.get(&"N7LEM"), None);
}

#[test]
fn every_entry_with_a_value_is_forgotten_and_no_other() {
    let start = Instant::now();
    let mut table = table();
    table.heard("N7LEM", 1, start);
    table.heard("VK2DOT", 2, start);
    table.heard("W1AW", 1, start);
    table.forget_value(&1);
    assert_eq!(table.get(&"N7LEM"), None);
    assert_eq!(table.get(&"VK2DOT"), Some(&2));
    assert_eq!(table.get(&"W1AW"), None);
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_table_of_sixty_four_keeps_the_sixty_four_heard_last(
            heard in prop::collection::vec(any::<u8>(), 0..300),
        ) {
            let start = Instant::now();
            let mut table = Table::holding(64);
            for (n, &key) in (0u32..).zip(&heard) {
                table.heard(key, n, start + n * SECOND);
            }
            let mut latest: Vec<u8> = Vec::new();
            for &key in heard.iter().rev() {
                if !latest.contains(&key) {
                    latest.push(key);
                }
            }
            for (n, key) in latest.iter().enumerate() {
                prop_assert_eq!(table.get(key).is_some(), n < 64);
            }
        }
    }
}
