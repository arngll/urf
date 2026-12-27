// SPDX-License-Identifier: ISC

use super::Caller;

#[test]
fn a_caller_is_believed_over_the_air_and_from_the_internet_only_with_proof() {
    assert!(Caller::OverTheAir.is_believed());
    assert!(Caller::Proved.is_believed());
    assert!(!Caller::Unproved.is_believed());
}
