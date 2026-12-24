// SPDX-License-Identifier: ISC

use super::Scheme;

#[test]
fn a_connection_for_http_is_passed_with_1_and_one_for_https_with_2() {
    assert_eq!([Scheme::Http.number(), Scheme::Https.number()], [1, 2]);
    assert_eq!(Scheme::try_from(1), Ok(Scheme::Http));
    assert_eq!(Scheme::try_from(2), Ok(Scheme::Https));
}

#[test]
fn a_number_that_names_no_scheme_is_refused() {
    for number in [0, 3, u64::MAX] {
        let error = Scheme::try_from(number).unwrap_err();
        assert_eq!(error.to_string(), format!("{number} is neither HTTP (1) nor HTTPS (2)"));
    }
}

#[test]
fn a_scheme_is_shown_by_its_name() {
    assert_eq!(Scheme::Http.to_string(), "HTTP");
    assert_eq!(Scheme::Https.to_string(), "HTTPS");
}
