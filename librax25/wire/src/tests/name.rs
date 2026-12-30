// SPDX-License-Identifier: ISC

use proptest::collection::vec;
use proptest::prelude::*;

use super::strategy::{self, any_name};
use crate::{Family, Kind, Name, NameError};

fn assert_name(name: Name, text: &str) {
    assert_eq!(name.to_string(), text);
    assert_eq!(Name::read(text.as_bytes()), Ok(name));
}

fn assert_refused(paths: &[&[u8]], error: NameError) {
    for path in paths {
        assert_eq!(Name::read(path), Err(error), "{}", path.escape_ascii());
    }
}

#[test]
fn a_name_is_the_family_the_type_and_the_cookie_in_hexadecimal() {
    let name = Name { family: Family::Ax25, kind: Kind::Seqpacket, cookie: 0x1f };
    assert_name(name, "rax25/ax25/seqpacket/1f");
}

#[test]
fn each_family_has_its_word() {
    let cases = [
        (Family::Ax25, "rax25/ax25/seqpacket/2"),
        (Family::Netrom, "rax25/netrom/seqpacket/2"),
        (Family::Rose, "rax25/rose/seqpacket/2"),
        (Family::Packet, "rax25/packet/seqpacket/2"),
    ];
    for (family, text) in cases {
        let kind = Kind::Seqpacket;
        assert_name(Name { family, kind, cookie: 2 }, text);
    }
}

#[test]
fn each_type_has_its_word() {
    let cases = [
        (Kind::Seqpacket, "rax25/packet/seqpacket/3"),
        (Kind::Stream, "rax25/packet/stream/3"),
        (Kind::Dgram, "rax25/packet/dgram/3"),
        (Kind::Raw, "rax25/packet/raw/3"),
        (Kind::Packet, "rax25/packet/packet/3"),
    ];
    for (kind, text) in cases {
        let family = Family::Packet;
        assert_name(Name { family, kind, cookie: 3 }, text);
    }
}

#[test]
fn a_cookie_is_lowercase_hexadecimal_from_zero_to_the_largest_u64() {
    let cases = [
        (0, "rax25/rose/seqpacket/0"),
        (0xa, "rax25/rose/seqpacket/a"),
        (0xdead_beef, "rax25/rose/seqpacket/deadbeef"),
        (u64::MAX, "rax25/rose/seqpacket/ffffffffffffffff"),
    ];
    for (cookie, text) in cases {
        let family = Family::Rose;
        let kind = Kind::Seqpacket;
        assert_name(Name { family, kind, cookie }, text);
    }
}

#[test]
fn a_path_that_is_not_rax25_and_three_words_is_not_ours() {
    assert_refused(
        &[
            b"",
            b"/tmp/.X11-unix/X0",
            b"rax26/ax25/seqpacket/1f",
            b"RAX25/ax25/seqpacket/1f",
            b"rax25/ax25/seqpacket",
            b"rax25/ax25/seqpacket/1f/0",
            b"rax25/ax25/seqpacket/\xff",
        ],
        NameError::Form,
    );
}

#[test]
fn an_unknown_family_is_refused() {
    assert_refused(
        &[b"rax25/x25/seqpacket/1f", b"rax25/AX25/seqpacket/1f", b"rax25//seqpacket/1f"],
        NameError::Family,
    );
}

#[test]
fn an_unknown_type_is_refused() {
    assert_refused(
        &[b"rax25/ax25/rdm/1f", b"rax25/ax25/SEQPACKET/1f", b"rax25/ax25//1f"],
        NameError::Kind,
    );
}

#[test]
fn a_cookie_with_leading_zeros_is_refused() {
    assert_refused(&[b"rax25/ax25/seqpacket/01f", b"rax25/ax25/seqpacket/00"], NameError::Cookie);
}

#[test]
fn an_uppercase_cookie_is_refused() {
    assert_refused(
        &[b"rax25/ax25/seqpacket/1F", b"rax25/ax25/seqpacket/DEADBEEF"],
        NameError::Cookie,
    );
}

#[test]
fn a_cookie_that_is_not_bare_hexadecimal_digits_or_is_too_large_is_refused() {
    assert_refused(
        &[
            b"rax25/ax25/seqpacket/",
            b"rax25/ax25/seqpacket/+1f",
            b"rax25/ax25/seqpacket/-1",
            b"rax25/ax25/seqpacket/0x1f",
            b"rax25/ax25/seqpacket/1f\0",
            b"rax25/ax25/seqpacket/10000000000000000",
        ],
        NameError::Cookie,
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_name_reads_back_as_written(name in any_name()) {
        prop_assert_eq!(Name::read(name.to_string().as_bytes()), Ok(name));
    }

    #[test]
    fn any_path_is_refused_or_is_a_name_written_as_it(path in vec(any::<u8>(), 0..48)) {
        if let Ok(name) = Name::read(&path) {
            prop_assert_eq!(name.to_string().into_bytes(), path);
        }
    }

    #[test]
    fn a_path_like_a_name_is_refused_or_is_a_name_written_as_it(
        path in "rax25/(ax25|netrom|rose|packet|[a-z]{0,6})/(seqpacket|stream|dgram|raw|packet|[a-z]{0,6})/[0-9a-fA-F+x-]{0,18}"
    ) {
        if let Ok(name) = Name::read(path.as_bytes()) {
            prop_assert_eq!(name.to_string(), path);
        }
    }
}
