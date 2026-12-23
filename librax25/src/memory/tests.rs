// SPDX-License-Identifier: ISC

use std::ptr;

use libc::{c_void, iovec};
use proptest::prelude::*;

use super::{NONE, given, length_to_gather, octets, string, total_length, write};
use crate::errno::Errno;

fn buffer(iov_len: usize) -> iovec {
    iovec { iov_base: ptr::dangling_mut(), iov_len }
}

fn total(buffers: &[iovec]) -> usize {
    // SAFETY: `buffers` is a slice, so it holds as many `iovec` structures as
    // its length says.
    unsafe { total_length(buffers.as_ptr(), buffers.len()) }
}

fn parts(buffer: iovec) -> (*const c_void, usize) {
    (buffer.iov_base, buffer.iov_len)
}

#[test]
fn a_slice_is_a_buffer_of_its_address_and_length() {
    let data = *b"KZ2X";
    assert_eq!(parts(octets(&data)), (data.as_ptr().cast(), 4));
}

#[test]
fn a_pointer_and_a_length_from_the_caller_are_a_buffer() {
    let data = *b"KZ2X";
    let pointer = data.as_ptr().cast();
    assert_eq!(given(pointer, 3).map(parts), Ok((pointer, 3)));
}

#[test]
fn a_null_pointer_is_a_buffer_only_when_it_has_no_octets() {
    assert_eq!(given(ptr::null(), 0).map(parts), Ok((ptr::null(), 0)));
    assert_eq!(given(ptr::null(), 1).map(parts), Err(Errno(libc::EFAULT)));
}

#[test]
fn the_length_of_several_buffers_is_the_sum_of_theirs() {
    assert_eq!(total(&[]), 0);
    assert_eq!(total(&[buffer(3), NONE, buffer(256)]), 259);
}

#[test]
fn lengths_whose_sum_does_not_fit_have_the_greatest_total() {
    assert_eq!(total(&[buffer(usize::MAX), buffer(1)]), usize::MAX);
}

#[test]
fn an_empty_buffer_adds_nothing_even_when_it_is_null() {
    assert_eq!(length_to_gather(&NONE, 0), Ok(0));
    assert_eq!(length_to_gather(&buffer(0), 5), Ok(0));
}

#[test]
fn a_buffer_is_gathered_whole_when_there_is_room_for_it() {
    assert_eq!(length_to_gather(&buffer(5), 5), Ok(5));
    assert_eq!(length_to_gather(&buffer(6), 5), Err(Errno(libc::EMSGSIZE)));
}

#[test]
fn a_null_buffer_with_octets_is_a_fault_whether_or_not_there_is_room() {
    let null = iovec { iov_len: 6, ..NONE };
    assert_eq!(length_to_gather(&null, 6), Err(Errno(libc::EFAULT)));
    assert_eq!(length_to_gather(&null, 5), Err(Errno(libc::EFAULT)));
}

#[test]
fn a_string_ends_before_its_null_and_a_null_pointer_is_none() {
    // SAFETY: The pointer is to a string literal, which is null-terminated and
    // is never written or freed.
    assert_eq!(unsafe { string(c"ax0".as_ptr()) }, Some(&b"ax0"[..]));
    // SAFETY: `string` accepts a null pointer.
    assert_eq!(unsafe { string(ptr::null()) }, None);
}

#[test]
fn writing_changes_as_many_octets_as_there_are() {
    let mut room = *b"......";
    // SAFETY: `room` is a local of six octets, and the data is three.
    let written = unsafe { write(b"ax0", room.as_mut_ptr().cast()) };
    assert_eq!(written, Ok(()));
    assert_eq!(&room, b"ax0...");
}

#[test]
fn writing_to_a_null_pointer_is_a_fault_unless_there_is_nothing_to_write() {
    // SAFETY: `write` checks for a null pointer and does not write through it.
    assert_eq!(unsafe { write(b"ax0", ptr::null_mut()) }, Err(Errno(libc::EFAULT)));
    // SAFETY: There is nothing to write.
    assert_eq!(unsafe { write(b"", ptr::null_mut()) }, Ok(()));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_buffer_of_any_length_is_gathered_whole_or_refused(
        length in prop_oneof![0..64usize, any::<usize>()],
        left in prop_oneof![0..64usize, any::<usize>()],
    ) {
        let expected = if length <= left { Ok(length) } else { Err(Errno(libc::EMSGSIZE)) };
        prop_assert_eq!(length_to_gather(&buffer(length), left), expected);
    }
}
