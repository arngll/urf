// SPDX-License-Identifier: ISC

use std::ptr;

use libc::socklen_t;
use proptest::prelude::*;

use super::{Outgoing, Payload};
use crate::errno::Errno;

fn message(address_length: socklen_t, count: usize) -> Outgoing {
    Outgoing { address: ptr::dangling(), address_length, buffers: ptr::dangling(), count }
}

#[test]
fn a_message_names_an_address_when_it_has_one_of_any_length() {
    assert!(message(16, 1).names_address());
    assert!(message(1, 1).names_address());
    assert!(message(socklen_t::MAX, 1).names_address());
}

#[test]
fn a_message_with_a_null_or_an_empty_address_names_none() {
    assert!(!message(0, 1).names_address());
    assert!(!Outgoing { address: ptr::null(), ..message(16, 1) }.names_address());
    assert!(!Outgoing { address: ptr::null(), ..message(0, 1) }.names_address());
}

#[test]
fn an_address_longer_than_any_is_cut_to_128_octets() {
    assert_eq!(message(16, 1).bounded_address_length(), Ok(16));
    assert_eq!(message(128, 1).bounded_address_length(), Ok(128));
    assert_eq!(message(129, 1).bounded_address_length(), Ok(128));
    assert_eq!(message(0x7fff_ffff, 1).bounded_address_length(), Ok(128));
}

#[test]
fn a_negative_address_length_is_invalid() {
    assert_eq!(message(0x8000_0000, 1).bounded_address_length(), Err(Errno(libc::EINVAL)));
    assert_eq!(message(socklen_t::MAX, 1).bounded_address_length(), Err(Errno(libc::EINVAL)));
}

#[test]
fn up_to_15_buffers_are_sent_as_they_are_and_more_are_gathered() {
    assert_eq!(message(16, 0).payload(), Ok(Payload::Buffers));
    assert_eq!(message(16, 15).payload(), Ok(Payload::Buffers));
    assert_eq!(message(16, 16).payload(), Ok(Payload::Gathered));
    assert_eq!(message(16, 1024).payload(), Ok(Payload::Gathered));
}

#[test]
fn more_than_1024_buffers_are_too_many_even_when_they_are_null() {
    assert_eq!(message(16, 1025).payload(), Err(Errno(libc::EMSGSIZE)));
    let null = Outgoing { buffers: ptr::null(), ..message(16, 1025) };
    assert_eq!(null.payload(), Err(Errno(libc::EMSGSIZE)));
}

#[test]
fn null_buffers_are_a_fault_unless_there_are_none() {
    let null = |count| Outgoing { buffers: ptr::null(), ..message(16, count) };
    assert_eq!(null(1).payload(), Err(Errno(libc::EFAULT)));
    assert_eq!(null(1024).payload(), Err(Errno(libc::EFAULT)));
    assert_eq!(null(0).payload(), Ok(Payload::Buffers));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn an_address_length_is_the_callers_or_128_or_is_invalid(
        given in prop_oneof![0..256u32, any::<socklen_t>()],
    ) {
        let expected = match given {
            0..=128 => Ok(given),
            129..=0x7fff_ffff => Ok(128),
            _ => Err(Errno(libc::EINVAL)),
        };
        prop_assert_eq!(message(given, 1).bounded_address_length(), expected);
    }
}
