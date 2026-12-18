// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use proptest::prelude::*;

use super::{Error, parse};
use crate::types::ip::Membership;

#[test]
fn a_version_2_report_joins_its_group() {
    let report = [0x16, 0x00, 0x09, 0x04, 0xE0, 0x00, 0x00, 0xFB];
    assert_eq!(parse(&report), Ok(vec![Membership::Join(Ipv4Addr::new(224, 0, 0, 251))]));
}

#[test]
fn a_version_2_leave_leaves_its_group() {
    let leave = [0x17, 0x00, 0x08, 0x04, 0xE0, 0x00, 0x00, 0xFB];
    assert_eq!(parse(&leave), Ok(vec![Membership::Leave(Ipv4Addr::new(224, 0, 0, 251))]));
}

#[test]
fn a_version_3_report_joins_by_excluding_nothing_and_leaves_by_including_nothing() {
    let report = [
        0x22, 0x00, 0x04, 0xFD, 0x00, 0x00, 0x00, 0x02, 0x04, 0x00, 0x00, 0x00, 0xEF, 0x01, 0x02,
        0x03, 0x03, 0x00, 0x00, 0x00, 0xE0, 0x00, 0x00, 0xFB,
    ];
    assert_eq!(
        parse(&report),
        Ok(vec![
            Membership::Join(Ipv4Addr::new(239, 1, 2, 3)),
            Membership::Leave(Ipv4Addr::new(224, 0, 0, 251)),
        ])
    );
}

#[test]
fn a_version_3_record_that_includes_a_source_joins() {
    let report = [
        0x22, 0x00, 0xC7, 0xF1, 0x00, 0x00, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0xE8, 0x01, 0x01,
        0x01, 0x2C, 0x00, 0x00, 0x09,
    ];
    assert_eq!(parse(&report), Ok(vec![Membership::Join(Ipv4Addr::new(232, 1, 1, 1))]));
}

#[test]
fn a_query_says_no_membership() {
    let query = [0x11, 0x64, 0xEE, 0x9B, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(parse(&query), Ok(vec![]));
}

#[test]
fn what_is_not_a_whole_report_is_refused() {
    assert_eq!(parse(&[0x16, 0x00, 0x09, 0x04, 0xE0, 0x00, 0x00, 0xFC]), Err(Error::Checksum));
    assert_eq!(parse(&[0x16, 0x00, 0x09]), Err(Error::TooShort(3)));
    let short_of_records = [0x22, 0x00, 0xDD, 0xFE, 0x00, 0x00, 0x00, 0x01];
    assert_eq!(parse(&short_of_records), Err(Error::TooShort(8)));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_octets_parse_or_are_refused(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        let _ = parse(&bytes);
    }
}
