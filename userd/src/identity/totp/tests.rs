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
    check(&rfc_secret(), at(unix), code.parse().unwrap(), last)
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
        let Outcome::Accepted(step) = check(&secret, now, code, None) else {
            return Err(TestCaseError::fail("the code of a step in reach is refused"));
        };
        prop_assert_eq!(check(&secret, now, code, Some(step)), Outcome::UsedUp);
    }
}
