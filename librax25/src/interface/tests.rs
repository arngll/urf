// SPDX-License-Identifier: ISC

use std::ffi::{CStr, CString};

use proptest::prelude::*;

use super::{errno_of_no_name, name_field, names};
use crate::errno::Errno;
use crate::field::octets;

const HEADING: &str = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs
";

fn listed(listing: &[u8]) -> Vec<CString> {
    names(listing).collect()
}

#[test]
fn the_name_of_an_interface_is_before_the_colon_of_its_line() {
    let lines = "    lo: 9184 92 0 0 0 0 0 0 9184 92 0\n  ax0:       0       0    0\nwlan0:1 2 3\n";
    let listing = format!("{HEADING}{lines}");
    assert_eq!(listed(listing.as_bytes()), [c"lo", c"ax0", c"wlan0"].map(CStr::to_owned));
}

#[test]
fn a_heading_without_interfaces_lists_none() {
    assert!(listed(HEADING.as_bytes()).is_empty());
    assert!(listed(b"").is_empty());
}

#[test]
fn a_name_with_a_null_in_it_is_left_out() {
    assert_eq!(listed(b"a\0x: 1 2\nax1: 1 2\n"), [c"ax1".to_owned()]);
}

#[test]
fn a_name_of_up_to_15_octets_has_a_null_after_it_in_the_field() {
    let field = name_field(b"ax0").unwrap();
    assert_eq!(field, [97, 120, 48, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    let longest = name_field(b"abcdefghijklmno").unwrap();
    assert_eq!(octets(&longest), b"abcdefghijklmno");
    assert_eq!(longest[15], 0);
}

#[test]
fn a_name_too_long_for_the_field_is_no_devices() {
    assert_eq!(name_field(b"abcdefghijklmnop"), Err(Errno(libc::ENODEV)));
}

#[test]
fn an_index_that_no_interface_has_is_enxio_and_any_other_error_is_the_calls() {
    assert_eq!(errno_of_no_name(Errno(libc::ENODEV)), Errno(libc::ENXIO));
    assert_eq!(errno_of_no_name(Errno(libc::EMFILE)), Errno(libc::EMFILE));
    assert_eq!(errno_of_no_name(Errno(libc::EFAULT)), Errno(libc::EFAULT));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn the_names_in_a_listing_read_back_as_written(
        written in proptest::collection::vec("[a-z][a-z0-9._-]{0,14}", 0..8),
        received in any::<u32>(),
    ) {
        let lines: String =
            written.iter().map(|name| format!("{name:>6}: {received:>7} 0 0 0\n")).collect();
        let expected: Vec<CString> =
            written.into_iter().map(|name| CString::new(name).unwrap()).collect();
        prop_assert_eq!(listed(format!("{HEADING}{lines}").as_bytes()), expected);
    }

    #[test]
    fn a_listing_of_any_octets_names_no_more_interfaces_than_it_has_colons(
        listing in proptest::collection::vec(prop_oneof![Just(b':'), Just(b'\n'), any::<u8>()], 0..64),
    ) {
        let colons = listing.iter().filter(|&&octet| octet == b':').count();
        prop_assert!(names(&listing).count() <= colons);
    }

    #[test]
    fn a_name_of_any_octets_is_in_the_field_as_written_or_too_long(
        name in proptest::collection::vec(1..=u8::MAX, 0..32),
    ) {
        match name_field(&name) {
            Ok(field) => prop_assert_eq!(octets(&field), name),
            Err(errno) => {
                prop_assert_eq!(errno, Errno(libc::ENODEV));
                prop_assert!(name.len() >= libc::IFNAMSIZ);
            }
        }
    }
}
