// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use module_levels::Crate;

const FIXTURES: &str = "test_util";

fn urf() -> Crate {
    Crate::new(env!("CARGO_MANIFEST_DIR"), FIXTURES)
}

#[test]
fn serve_reaches_tls_alone() {
    assert_eq!(urf().reached("serve"), BTreeSet::from(["tls".to_owned()]));
}

#[test]
fn lib_rs_declares_types_alone_at_the_bottom_and_the_fixtures_at_a_level_of_their_own() {
    let levels = urf().levels();
    assert_eq!(levels.first(), Some(&vec!["types".to_owned()]));
    assert!(levels.contains(&vec![FIXTURES.to_owned()]));
}

#[test]
fn no_module_reaches_a_module_above_its_level() {
    assert_eq!(urf().upward(), Vec::<(String, String)>::new());
}

#[test]
fn no_modules_reach_one_another_in_a_cycle() {
    assert_eq!(urf().cycle(), Vec::<String>::new());
}
