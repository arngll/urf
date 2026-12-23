// SPDX-License-Identifier: ISC

use flate2::{Decompress, FlushDecompress};
use proptest::prelude::*;

use super::super::{Character, Ends, Input};
use super::{Compression, Failure};

const ZLIB_FOO_AND_ITS_END: [u8; 11] =
    [0x78, 0x9c, 0x4b, 0xcb, 0xcf, 0x07, 0x00, 0x02, 0x82, 0x01, 0x45];

const ZLIB_HELLO_WORLD_FLUSHED: [u8; 16] = [
    0x78, 0xda, 0xca, 0x48, 0xcd, 0xc9, 0xc9, 0xe7, 0x2d, 0xcf, 0x2f, 0xca, 0x49, 0xe1, 0x05, 0x08,
];
const ZLIB_AGAIN_FLUSHED: [u8; 9] = [0xa0, 0xc4, 0xf4, 0xc4, 0xcc, 0x3c, 0x5e, 0x80, 0x00];
const ZLIB_AGAIN_FLUSHED_ALONE: [u8; 10] = [0x78, 0xda, 0x4a, 0x4c, 0x4f, 0xcc, 0xcc, 0xe3, 0x05, 0x08];

const STORED_A_THEN_NO_SUCH_BLOCK: [u8; 9] =
    [0x78, 0x9c, 0x00, 0x01, 0x00, 0xfe, 0xff, b'a', 0x07];

fn heard(compression: &mut Compression, mut octets: &[u8]) -> (Vec<u8>, Result<(), Failure>) {
    let mut text = Vec::new();
    loop {
        match compression.next(&mut octets) {
            Ok(Some(octet)) => text.push(octet),
            Ok(None) => {
                assert!(octets.is_empty());
                return (text, Ok(()));
            }
            Err(failure) => return (text, Err(failure)),
        }
    }
}

fn written(compression: &mut Compression, text: &[u8]) -> Vec<u8> {
    compression.write(text).unwrap();
    compression.flush().unwrap();
    compression.output.drain(..).collect()
}

fn inflated(inflate: &mut Decompress, octets: &[u8]) -> Vec<u8> {
    let mut text = Vec::with_capacity(1 << 20);
    let before = inflate.total_in();
    inflate.decompress_vec(octets, &mut text, FlushDecompress::None).unwrap();
    assert_eq!(inflate.total_in() - before, octets.len() as u64);
    text
}

#[test]
fn the_text_written_before_each_flush_can_be_inflated_after_it() {
    let mut compression = Compression::new();
    let mut inflate = Decompress::new(true);
    let first = written(&mut compression, b"hello\rworld\r");
    assert_eq!(inflated(&mut inflate, &first), b"hello\rworld\r");
    let second = written(&mut compression, b"hello again\r");
    assert_eq!(inflated(&mut inflate, &second), b"hello again\r");
}

#[test]
fn text_that_compresses_to_more_than_one_buffer_is_whole_after_a_flush() {
    let mut state: u32 = 1;
    let mut text = Vec::new();
    for _ in 0..20_000 {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        text.push((state >> 16) as u8);
    }
    let octets = written(&mut Compression::new(), &text);
    assert!(octets.len() > 3 * 4096);
    assert_eq!(inflated(&mut Decompress::new(true), &octets), text);
    assert_eq!(heard(&mut Compression::new(), &octets), (text, Ok(())));
}

#[test]
fn a_flush_with_nothing_new_to_write_gives_no_octets() {
    let mut compression = Compression::new();
    assert_eq!(written(&mut compression, b""), b"");
    assert!(!written(&mut compression, b"hello\r").is_empty());
    assert_eq!(written(&mut compression, b""), b"");
}

#[test]
fn a_stream_that_zlib_flushed_twice_is_read_as_far_as_each_flush() {
    let mut compression = Compression::new();
    let first = heard(&mut compression, &ZLIB_HELLO_WORLD_FLUSHED);
    assert_eq!(first, (b"hello\rworld\r".to_vec(), Ok(())));
    let second = heard(&mut compression, &ZLIB_AGAIN_FLUSHED);
    assert_eq!(second, (b"again\r".to_vec(), Ok(())));
}

#[test]
fn ends_of_lines_are_found_in_the_inflated_text() {
    let ends = Ends { eol: b"\r", translated: true, telnet: false };
    let mut input = Input::default();
    for octet in heard(&mut Compression::new(), &ZLIB_AGAIN_FLUSHED_ALONE).0 {
        assert_eq!(input.hear(octet, &ends), None);
    }
    let characters: Vec<Character> = std::iter::from_fn(|| input.next()).collect();
    let mut expected: Vec<Character> = b"again".iter().copied().map(Character::Octet).collect();
    expected.push(Character::EndOfLine);
    assert_eq!(characters, expected);
}

#[test]
fn the_end_of_the_zlib_stream_is_a_failure_after_its_text() {
    let mut compression = Compression::new();
    let read = heard(&mut compression, &ZLIB_FOO_AND_ITS_END);
    assert_eq!(read, (b"foo".to_vec(), Err(Failure::Ended)));
    assert_eq!(heard(&mut compression, b""), (Vec::new(), Err(Failure::Ended)));
    assert_eq!(Failure::Ended.errno(), 1024);
}

#[test]
fn corrupt_input_fails_that_read_and_every_later_read_write_and_flush() {
    let mut compression = Compression::new();
    compression.write(b"hello\r").unwrap();
    let read = heard(&mut compression, b"plain text\r");
    assert_eq!(read, (Vec::new(), Err(Failure::Corrupt)));
    let next = heard(&mut compression, &ZLIB_FOO_AND_ITS_END);
    assert_eq!(next, (Vec::new(), Err(Failure::Corrupt)));
    assert_eq!(compression.write(b"more\r"), Err(Failure::Corrupt));
    assert_eq!(compression.flush(), Err(Failure::Corrupt));
    assert_eq!(Failure::Corrupt.errno(), 1026);
}

#[test]
fn text_before_the_corrupt_octets_is_read_first() {
    let read = heard(&mut Compression::new(), &STORED_A_THEN_NO_SUCH_BLOCK);
    assert_eq!(read, (b"a".to_vec(), Err(Failure::Corrupt)));
}

#[test]
fn the_other_failures_have_the_numbers_of_ax25io_h() {
    assert_eq!(Failure::Inconsistent.errno(), 1025);
    assert_eq!(Failure::Unknown.errno(), 1029);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn text_reads_back_as_written_after_every_flush(
        texts in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..256), 0..8),
    ) {
        let mut near = Compression::new();
        let mut far = Compression::new();
        for text in texts {
            let octets = written(&mut near, &text);
            prop_assert_eq!(heard(&mut far, &octets), (text, Ok(())));
        }
    }

    #[test]
    fn any_octets_are_read_or_refused(
        octets in proptest::collection::vec(any::<u8>(), 0..256),
        headed in any::<bool>(),
    ) {
        let header: &[u8] = if headed { &[0x78, 0xda] } else { &[] };
        let mut compression = Compression::new();
        let (_, read) = heard(&mut compression, &[header, &octets].concat());
        prop_assert_eq!(heard(&mut compression, b"").1, read);
    }
}
