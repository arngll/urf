// SPDX-License-Identifier: ISC

use libc::{c_int, sigset_t};
use proptest::prelude::*;

use super::{common, every, every_but, members, of};

fn signals(set: &sigset_t) -> Vec<c_int> {
    members(set).collect()
}

fn programs_signals() -> Vec<c_int> {
    (1..=31).chain(libc::SIGRTMIN()..=libc::SIGRTMAX()).collect()
}

#[test]
fn a_set_has_the_signals_it_was_made_of_in_order() {
    assert_eq!(signals(&of([])), []);
    let set = of([libc::SIGTERM, libc::SIGHUP, libc::SIGRTMAX()]);
    assert_eq!(signals(&set), [libc::SIGHUP, libc::SIGTERM, libc::SIGRTMAX()]);
}

#[test]
fn every_signal_is_in_the_full_set_but_those_the_c_library_keeps() {
    assert_eq!(signals(&every()), programs_signals());
}

#[test]
fn every_signal_but_some_leaves_those_out() {
    let set = every_but(&of([libc::SIGINT, libc::SIGALRM]));
    let mut expected = programs_signals();
    expected.retain(|&signal| signal != libc::SIGINT && signal != libc::SIGALRM);
    assert_eq!(signals(&set), expected);
}

#[test]
fn two_sets_have_in_common_only_what_is_in_both() {
    let one = of([libc::SIGINT, libc::SIGALRM, libc::SIGTERM]);
    let other = of([libc::SIGHUP, libc::SIGALRM, libc::SIGTERM]);
    assert_eq!(signals(&common(&one, &other)), [libc::SIGALRM, libc::SIGTERM]);
    assert_eq!(signals(&common(&one, &of([libc::SIGHUP]))), []);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_signal_is_in_a_set_or_in_every_but_that_set(
        chosen in proptest::collection::btree_set(1..=31, 0..=31),
    ) {
        let set = of(chosen.iter().copied());
        let rest = every_but(&set);
        prop_assert_eq!(signals(&set), Vec::from_iter(chosen));
        prop_assert_eq!(signals(&common(&set, &rest)), []);
        prop_assert_eq!(members(&set).count() + members(&rest).count(), programs_signals().len());
    }
}
