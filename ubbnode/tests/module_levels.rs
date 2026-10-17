// SPDX-License-Identifier: ISC

use module_levels::Crate;

fn ubbnode() -> Crate {
    Crate::new(env!("CARGO_MANIFEST_DIR"), "test_helpers")
}

#[test]
fn lib_rs_declares_its_levels_from_the_bottom() {
    assert_eq!(
        ubbnode().levels(),
        vec![
            vec!["definitions".to_owned(), "sync".to_owned()],
            vec!["command".to_owned(), "commands".to_owned(), "session".to_owned()],
            vec!["bbs".to_owned(), "node".to_owned()],
            vec!["program".to_owned(), "wiring".to_owned()],
            vec!["test_helpers".to_owned()],
        ]
    );
}

#[test]
fn no_module_reaches_a_module_above_its_level() {
    assert_eq!(ubbnode().upward(), Vec::<(String, String)>::new());
}

#[test]
fn no_modules_reach_one_another_in_a_cycle() {
    assert_eq!(ubbnode().cycle(), Vec::<String>::new());
}
