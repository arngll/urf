// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use rand::SeedableRng;
use rand::rngs::StdRng;
use urf::station::testing::{id, who};

use super::*;

fn rfc_secret() -> Secret {
    Secret::from(*b"12345678901234567890")
}

fn at(unix: i64) -> Timestamp {
    Timestamp::from_second(unix).unwrap()
}

fn checked(unix: i64, code: &str, last: Option<Step>) -> Outcome {
    check(&rfc_secret(), at(unix), code.parse().unwrap(), Kept { last, ..Kept::default() })
}

const T: i64 = 1_111_111_110;
const RIGHT_AT_T: &str = "050471";
const WRONG: &str = "000000";

fn tried(kept: &mut Kept, unix: i64, code: &str) -> Outcome {
    let outcome = check(&rfc_secret(), at(unix), code.parse().unwrap(), *kept);
    *kept = kept.after(outcome, at(unix));
    outcome
}

#[test]
fn the_codes_of_rfc_6238_appendix_b_are_accepted_at_their_times() {
    assert_eq!(checked(59, "287082", None), Outcome::Accepted(Step(1)));
    assert_eq!(checked(1_111_111_109, "081804", None), Outcome::Accepted(Step(37_037_036)));
    assert_eq!(checked(1_111_111_111, "050471", None), Outcome::Accepted(Step(37_037_037)));
    assert_eq!(checked(1_234_567_890, "005924", None), Outcome::Accepted(Step(41_152_263)));
    assert_eq!(checked(2_000_000_000, "279037", None), Outcome::Accepted(Step(66_666_666)));
    assert_eq!(checked(20_000_000_000, "353130", None), Outcome::Accepted(Step(666_666_666)));
}

#[test]
fn the_code_of_the_step_before_or_after_is_accepted_and_two_steps_away_is_wrong() {
    let checked = |code| checked(1_111_111_111, code, None);
    assert_eq!(checked("731029"), Outcome::Wrong);
    assert_eq!(checked("081804"), Outcome::Accepted(Step(37_037_036)));
    assert_eq!(checked("050471"), Outcome::Accepted(Step(37_037_037)));
    assert_eq!(checked("266759"), Outcome::Accepted(Step(37_037_038)));
    assert_eq!(checked("306183"), Outcome::Wrong);
}

#[test]
fn a_code_is_good_until_the_end_of_the_step_after_its_own() {
    assert_eq!(checked(0, "287082", None), Outcome::Accepted(Step(1)));
    assert_eq!(checked(89, "287082", None), Outcome::Accepted(Step(1)));
    assert_eq!(checked(90, "287082", None), Outcome::Wrong);
}

#[test]
fn the_code_of_an_accepted_step_or_of_one_before_it_is_used_up() {
    let checked = |code| checked(1_111_111_111, code, Some(Step(37_037_037)));
    assert_eq!(checked("081804"), Outcome::UsedUp);
    assert_eq!(checked("050471"), Outcome::UsedUp);
    assert_eq!(checked("266759"), Outcome::Accepted(Step(37_037_038)));
}

#[test]
fn a_right_code_is_refused_for_30_seconds_after_a_wrong_one_and_is_then_accepted() {
    let mut kept = Kept::default();
    assert_eq!(tried(&mut kept, T, WRONG), Outcome::Wrong);
    assert_eq!(tried(&mut kept, T + 29, RIGHT_AT_T), Outcome::Refused(at(T + 30)));
    assert_eq!(tried(&mut kept, T + 30, RIGHT_AT_T), Outcome::Accepted(Step(37_037_037)));
}

#[test]
fn each_wrong_code_doubles_the_refusal_up_to_an_hour() {
    let mut kept = Kept::default();
    let mut now = T;
    let mut refused_for = Vec::new();
    for _ in 0..9 {
        assert_eq!(tried(&mut kept, now, WRONG), Outcome::Wrong);
        let until = kept.refused_until.unwrap().as_second();
        refused_for.push(until - now);
        now = until;
    }
    assert_eq!(refused_for, [30, 60, 120, 240, 480, 960, 1920, 3600, 3600]);
    assert_eq!(kept.wrong, 9);
}

#[test]
fn a_code_refused_for_now_changes_nothing_that_is_kept() {
    let mut kept = Kept::default();
    tried(&mut kept, T, WRONG);
    let after_one = Kept { last: None, wrong: 1, refused_until: Some(at(T + 30)) };
    assert_eq!(kept, after_one);
    assert_eq!(tried(&mut kept, T + 1, WRONG), Outcome::Refused(at(T + 30)));
    assert_eq!(kept, after_one);
    assert_eq!(tried(&mut kept, T + 2, RIGHT_AT_T), Outcome::Refused(at(T + 30)));
    assert_eq!(kept, after_one);
}

#[test]
fn an_accepted_code_sets_the_count_back_to_zero() {
    let mut kept = Kept::default();
    tried(&mut kept, T, WRONG);
    tried(&mut kept, T + 30, WRONG);
    assert_eq!(kept, Kept { last: None, wrong: 2, refused_until: Some(at(T + 90)) });
    assert_eq!(tried(&mut kept, T + 90, "466594"), Outcome::Accepted(Step(37_037_040)));
    assert_eq!(kept, Kept { last: Some(Step(37_037_040)), wrong: 0, refused_until: None });
    assert_eq!(tried(&mut kept, T + 91, WRONG), Outcome::Wrong);
    assert_eq!(kept.refused_until, Some(at(T + 121)));
}

#[test]
fn a_used_up_code_counts_as_a_wrong_one() {
    let mut kept = Kept::default();
    assert_eq!(tried(&mut kept, T, RIGHT_AT_T), Outcome::Accepted(Step(37_037_037)));
    assert_eq!(tried(&mut kept, T + 1, RIGHT_AT_T), Outcome::UsedUp);
    let counted = Kept { last: Some(Step(37_037_037)), wrong: 1, refused_until: Some(at(T + 31)) };
    assert_eq!(kept, counted);
}

#[test]
fn the_count_stops_at_the_greatest_number_it_can_hold() {
    let mut kept = Kept { wrong: u32::MAX, ..Kept::default() };
    assert_eq!(tried(&mut kept, T, WRONG), Outcome::Wrong);
    let full = Kept { last: None, wrong: u32::MAX, refused_until: Some(at(T + 3600)) };
    assert_eq!(kept, full);
}

#[test]
fn a_secret_is_160_random_bits_shown_in_base32_and_as_the_uri_an_authenticator_takes() {
    let secret = Secret::random(&mut StdRng::seed_from_u64(5));
    assert_eq!(secret.base32(), "PIM7WLIJTKKVP56BBQXPXOFRAHM6B3EF");
    assert_eq!(
        secret.uri(&id("N7LEM-1"), &who("KZ2X")),
        "otpauth://totp/N7LEM-1:KZ2X?secret=PIM7WLIJTKKVP56BBQXPXOFRAHM6B3EF&issuer=N7LEM-1"
    );
    assert_eq!(rfc_secret().base32(), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_code_accepted_once_is_used_up(
        secret in any::<[u8; 20]>(),
        unix in 0i64..250_000_000_000,
        away in -1i64..=1,
    ) {
        let secret = Secret::from(secret);
        let now = at(unix);
        let Step(current) = Step::at(now);
        let code = secret.code(Step(current + away));
        let Outcome::Accepted(step) = check(&secret, now, code, Kept::default()) else {
            return Err(TestCaseError::fail("the code of a step in reach is refused"));
        };
        let used = Kept::default().after(Outcome::Accepted(step), now);
        prop_assert_eq!(check(&secret, now, code, used), Outcome::UsedUp);
    }
}
