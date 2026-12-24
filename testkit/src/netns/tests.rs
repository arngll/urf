// SPDX-License-Identifier: ISC

use super::*;

const AGAIN: &str = "URF_TESTKIT_RUN_AGAIN";

#[test]
fn a_running_test_knows_its_own_name() {
    assert_eq!(running_test(), "netns::tests::a_running_test_knows_its_own_name");
}

#[test]
fn a_name_that_matches_no_test_is_an_error() {
    assert_eq!(
        run_again("netns::tests::renamed", Command::new("env")),
        Err("the test binary lists no test named netns::tests::renamed".to_owned())
    );
}

#[test]
fn a_test_is_run_again_under_the_command_given() {
    if let Some(ran) = std::env::var_os(AGAIN) {
        std::fs::write(ran, running_test()).unwrap();
        return;
    }
    let name = "netns::tests::a_test_is_run_again_under_the_command_given";
    let dir = tempfile::tempdir().unwrap();
    let ran = dir.path().join("ran");
    let mut env = Command::new("env");
    env.env(AGAIN, &ran);
    assert_eq!(run_again(name, env), Ok(()));
    assert_eq!(std::fs::read_to_string(&ran).unwrap(), name);
}

#[test]
fn a_test_that_fails_when_it_is_run_again_is_an_error() {
    assert!(std::env::var_os(AGAIN).is_none(), "this is the failure that the first run sees");
    let name = "netns::tests::a_test_that_fails_when_it_is_run_again_is_an_error";
    let mut env = Command::new("env");
    env.env(AGAIN, "1");
    assert_eq!(run_again(name, env), Err(format!("{name}: exit status: 101")));
}
