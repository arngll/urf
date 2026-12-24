// SPDX-License-Identifier: ISC

use super::reach;

#[kani::proof]
fn a_span_of_bytes_reaches_its_end_exactly_when_the_end_is_within_the_limit() {
    let offset: u32 = kani::any();
    let len: usize = kani::any();
    let limit: u32 = kani::any();
    let end = u128::from(offset) + len as u128;
    match reach(offset, len, limit) {
        Some(reached) => {
            assert!(end <= u128::from(limit));
            assert_eq!(u128::from(reached), end);
            assert_eq!(reached - offset, u32::try_from(len).unwrap());
        }
        None => {
            assert!(end > u128::from(limit));
        }
    }
}

#[kani::proof]
fn a_requested_span_reaches_its_end_exactly_when_the_end_is_within_the_limit() {
    let offset: u32 = kani::any();
    let len: u32 = kani::any();
    let limit: u32 = kani::any();
    let end = u64::from(offset) + u64::from(len);
    match reach(offset, len, limit) {
        Some(reached) => {
            assert!(end <= u64::from(limit));
            assert_eq!(u64::from(reached), end);
            assert_eq!(reached - offset, len);
        }
        None => {
            assert!(end > u64::from(limit));
        }
    }
}
