// SPDX-License-Identifier: ISC

use super::*;
use crate::station::testing::id;

fn x121(s: &str) -> Address {
    Address::parse_str(s).unwrap()
}

fn plain() -> Facilities {
    Facilities {
        called: Party { address: x121("2080931214"), call: Some(id("VK2DOT")), digis: vec![] },
        calling: Party { address: x121("2080123456"), call: Some(id("N7LEM-5")), digis: vec![] },
        rand: None,
        failed: None,
    }
}

/// What rose_create_facilities writes for a call from N7LEM-5 at
/// 2080123456 to VK2DOT at 2080931214, with no digipeaters.
fn linux_plain() -> Vec<u8> {
    [
        &[0x29][..],
        &[0x00, 0x0F],
        &[0xC9, 0x12, 0x22, 0x47, 0x00, 0x11, 0x0A, 0x20, 0x80, 0x93, 0x12, 0x14],
        b"VK2DOT-0",
        &[0xCB, 0x11, 0x20, 0x47, 0x00, 0x11, 0x0A, 0x20, 0x80, 0x12, 0x34, 0x56],
        b"N7LEM-5",
    ]
    .concat()
}

#[test]
fn a_call_request_s_facilities_are_linux_s_byte_for_byte_and_parse_back() {
    assert_eq!(plain().encode(), linux_plain());
    let mut bytes = linux_plain();
    bytes.extend(b"user data");
    assert_eq!(Facilities::parse(&bytes), Ok((plain(), &b"user data"[..])));
}

fn to(call: Option<&str>) -> Facilities {
    Facilities {
        called: Party { address: x121("2080931214"), call: call.map(id), digis: vec![] },
        ..plain()
    }
}

fn called_facility(l: u8, semi_octets: u8, text: &[u8]) -> Vec<u8> {
    let nsap = [0x47, 0x00, 0x11, 0x0A, 0x20, 0x80, 0x93, 0x12, 0x14];
    [&[0xC9, l, semi_octets][..], &nsap, text].concat()
}

fn calling_facility(l: u8, semi_octets: u8, text: &[u8]) -> Vec<u8> {
    let nsap = [0x47, 0x00, 0x11, 0x0A, 0x20, 0x80, 0x12, 0x34, 0x56];
    [&[0xCB, l, semi_octets][..], &nsap, text].concat()
}

fn block_of(facilities: &[Vec<u8>]) -> Vec<u8> {
    let items = facilities.concat();
    [vec![items.len() as u8 + 2, 0x00, 0x0F], items].concat()
}

#[test]
fn the_specifications_example_is_written_as_it_was_sent_and_parses_back() {
    let party = |digits, call| Party { address: x121(digits), call: Some(id(call)), digis: vec![] };
    let facilities = Facilities {
        called: party("2080178520", "F6KKR-8"),
        calling: party("2080175520", "F6BVP-3"),
        rand: Some(0xC002),
        failed: None,
    };
    let sent = [
        &[0x2D, 0x00, 0x00, 0x7F, 0xC0, 0x02, 0x00, 0x0F][..],
        &[0xC9, 0x11, 0x20, 0x47, 0x00, 0x11, 0x0A, 0x20, 0x80, 0x17, 0x85, 0x20],
        b"F6KKR-8",
        &[0xCB, 0x11, 0x20, 0x47, 0x00, 0x11, 0x0A, 0x20, 0x80, 0x17, 0x55, 0x20],
        b"F6BVP-3",
    ]
    .concat();
    assert_eq!(facilities.encode(), sent);
    assert_eq!(Facilities::parse(&sent), Ok((facilities, &[][..])));
}

#[test]
fn a_callsign_is_written_with_its_ssid_whatever_it_is() {
    let from = calling_facility(0x11, 0x20, b"N7LEM-5");
    let cases = [
        ("KZ2X", called_facility(0x10, 0x1E, b"KZ2X-0")),
        ("KZ2X-7", called_facility(0x10, 0x1E, b"KZ2X-7")),
        ("KZ2X-12", called_facility(0x11, 0x20, b"KZ2X-12")),
        ("VK2DOT-15", called_facility(0x13, 0x24, b"VK2DOT-15")),
    ];
    for (call, called) in cases {
        let block = block_of(&[called, from.clone()]);
        assert_eq!(to(Some(call)).encode(), block, "{call}");
        assert_eq!(Facilities::parse(&block), Ok((to(Some(call)), &[][..])), "{call}");
    }
}

#[test]
fn a_callsign_without_its_ssid_is_read_as_ssid_0() {
    let from = calling_facility(0x11, 0x20, b"N7LEM-5");
    let block = block_of(&[called_facility(0x10, 0x1E, b"VK2DOT"), from]);
    assert_eq!(Facilities::parse(&block), Ok((plain(), &[][..])));
}

#[test]
fn an_absent_callsign_is_a_star() {
    let from = calling_facility(0x11, 0x20, b"N7LEM-5");
    let block = block_of(&[called_facility(0x0B, 0x14, b"*"), from]);
    assert_eq!(to(None).encode(), block);
    assert_eq!(Facilities::parse(&block), Ok((to(None), &[][..])));

    let mut unnamed = plain();
    unnamed.calling.call = None;
    let called = called_facility(0x12, 0x22, b"VK2DOT-0");
    let block = block_of(&[called, calling_facility(0x0B, 0x14, b"*")]);
    assert_eq!(unnamed.encode(), block);
    assert_eq!(Facilities::parse(&block), Ok((unnamed, &[][..])));
}

#[test]
fn a_block_that_counts_six_digipeaters_and_holds_five_is_refused() {
    let digis: Vec<u8> = ["W1AA", "W1AB", "W1AC", "W1AD", "W1AE"]
        .iter()
        .flat_map(|digi| WireId::new(id(digi), true).encode(false))
        .collect();
    let first = WireId::new(id("W1AA"), false).encode(false);
    let mut block = [
        &[0x00, 0x00, 0x00, 0x7F, 0xC0, 0x02, 0xEF, 6 * 7][..],
        &digis,
        &[0xEB, 0x07],
        &first,
        &linux_plain()[1..],
    ]
    .concat();
    block[0] = (block.len() - 1) as u8;
    assert_eq!(Facilities::parse(&block), Err(Error::BadDigis));
}

#[test]
fn digipeaters_go_in_the_national_family_the_calling_side_marked_with_h() {
    let mut with = plain();
    with.calling.digis = vec![id("RELAY"), id("WIDE1-1")];
    with.called.digis = vec![id("GATE")];
    with.rand = Some(0xBEEF);
    let bytes = with.encode();
    let relay_h = WireId::new(id("RELAY"), true).encode(false);
    let wide_h = WireId::new(id("WIDE1-1"), true).encode(false);
    let gate = WireId::new(id("GATE"), false).encode(false);
    let relay = WireId::new(id("RELAY"), false).encode(false);
    let expected_national: Vec<u8> = [
        &[0x00, 0x00][..],
        &[0x7F, 0xBE, 0xEF],
        &[0xEF, 21],
        &relay_h,
        &wide_h,
        &gate,
        &[0xEB, 7],
        &relay,
        &[0xE9, 7],
        &gate,
    ]
    .concat();
    assert_eq!(&bytes[1..1 + expected_national.len()], &expected_national[..]);
    assert_eq!(bytes[0] as usize, bytes.len() - 1);
    assert_eq!(Facilities::parse(&bytes), Ok((with, &[][..])));
}

#[test]
fn the_older_one_per_side_items_count_only_without_a_list() {
    // The compatibility items alone.
    let relay = WireId::new(id("RELAY"), false).encode(false);
    let gate = WireId::new(id("GATE"), false).encode(false);
    let mut bytes = vec![0x00, 0x00, 0xEB, 7];
    bytes.extend(relay);
    bytes.extend([0xE9, 7]);
    bytes.extend(gate);
    bytes.extend(&linux_plain()[1..]);
    bytes.insert(0, (bytes.len()) as u8);
    let (parsed, _) = Facilities::parse(&bytes).unwrap();
    assert_eq!(parsed.calling.digis, vec![id("RELAY")]);
    assert_eq!(parsed.called.digis, vec![id("GATE")]);
}

#[test]
fn where_a_call_failed_is_said_and_read() {
    let mut with = plain();
    with.failed = Some(Failed { call: id("VK2XYZ"), address: x121("2080999999") });
    let bytes = with.encode();
    assert_eq!(Facilities::parse(&bytes), Ok((with, &[][..])));
}

#[test]
fn a_clears_own_block_says_where_the_call_failed_and_names_nobody_else() {
    // A clear names no parties, so the call parser refuses its block.
    // Failed::parse reads it instead.
    let failed = Failed { call: id("VK2XYZ"), address: x121("2080999999") };
    let bytes = failed.encode();
    assert_eq!(Failed::parse(&bytes), Ok(Some(failed)));
    assert_eq!(Facilities::parse(&bytes), Err(Error::NoParty));

    // Failed::parse also reads the failure from a call's block, and
    // returns None for a block that names no failure.
    let mut with = plain();
    with.failed = Some(Failed { call: id("VK2XYZ"), address: x121("2080999999") });
    assert_eq!(Failed::parse(&with.encode()), Ok(with.failed));
    assert_eq!(Failed::parse(&plain().encode()), Ok(None));
}

#[test]
fn what_is_not_a_block_is_refused_with_why() {
    assert_eq!(Facilities::parse(&[]), Err(Error::BadLength(0)));
    assert_eq!(Facilities::parse(&[0x00]), Err(Error::BadLength(0)));
    assert_eq!(Facilities::parse(&[0x05, 0x00, 0x0F]), Err(Error::BadLength(5)));
    // A block with no party in it.
    assert_eq!(Facilities::parse(&[0x02, 0x00, 0x0F]), Err(Error::NoParty));
    // An NSAP item shorter than the wrapper allows.
    assert_eq!(Facilities::parse(&[0x04, 0x00, 0x0F, 0xC9, 0x05]), Err(Error::BadNsapLength(5)));
    // One that ends early.
    assert_eq!(Facilities::parse(&[0x05, 0x00, 0x0F, 0xC9, 0x10, 0x1E]), Err(Error::Truncated));
    // A callsign that is not one.
    let mut bad = linux_plain();
    let at = bad.len() - 7;
    bad[at..].copy_from_slice(b"N7L*M-5");
    assert_eq!(Facilities::parse(&bad), Err(Error::BadAx25Address("N7L*M-5".into())));
    // An unknown family and item are stepped over.
    let mut odd = vec![0x00, 0x07, 0x41, 0x01, 0x02];
    odd.extend(&linux_plain()[1..]);
    odd.insert(0, odd.len() as u8);
    assert_eq!(Facilities::parse(&odd).map(|(f, _)| f), Ok(plain()));
}

#[test]
fn a_digipeater_list_that_is_not_whole_addresses_or_has_too_many_is_refused() {
    let mut ragged = vec![0x00, 0x00, NATIONAL, NATIONAL_DIGIS, 8];
    ragged.extend_from_slice(&WireId::new(id("N7LEM"), true).encode(false));
    ragged.push(0);
    ragged[0] = (ragged.len() - 1) as u8;
    assert_eq!(Failed::parse(&ragged), Err(Error::BadDigis));
    let mut crowded = vec![0x00, 0x00, NATIONAL, NATIONAL_DIGIS, 7 * 7];
    for _ in 0..7 {
        crowded.extend_from_slice(&WireId::new(id("N7LEM"), true).encode(false));
    }
    crowded[0] = (crowded.len() - 1) as u8;
    assert_eq!(Failed::parse(&crowded), Err(Error::BadDigis));
}

/// An unknown national item of each class is stepped over by its
/// class's length: one, two or three bytes, or a length and that many.
#[test]
fn an_unknown_item_of_each_class_is_stepped_over_by_its_class_length() {
    let items: [&[u8]; 4] =
        [&[0x01, 0x30], &[0x41, 0x30, 0x30], &[0x81, 0x30, 0x30, 0x30], &[0xC1, 0x02, 0x30, 0x30]];
    for item in items {
        let mut bytes = vec![0x00, 0x00];
        bytes.extend(item);
        bytes.extend(&linux_plain()[1..]);
        bytes.insert(0, bytes.len() as u8);
        assert_eq!(Facilities::parse(&bytes), Ok((plain(), &[][..])), "{item:02X?}");
    }
}

/// Nothing is read from a block that does not open with a zero byte and
/// a family.
#[test]
fn a_block_not_opening_with_a_zero_byte_is_read_no_further() {
    let mut bytes = linux_plain();
    bytes[1] = 0x01;
    assert_eq!(Facilities::parse(&bytes), Err(Error::NoParty));
    assert_eq!(Failed::parse(&bytes), Ok(None));
}

#[test]
fn an_unknown_ccitt_item_is_stepped_over() {
    let mut bytes = vec![0x00, 0x00, CCITT, 0x01, 0x30];
    bytes.extend(&linux_plain()[3..]);
    bytes[0] = (bytes.len() - 1) as u8;
    assert_eq!(Facilities::parse(&bytes).map(|(f, _)| f), Ok(plain()));
}

#[test]
fn a_digipeater_that_is_no_address_or_an_address_that_is_not_bcd_is_refused() {
    let mut digis = vec![0x00, 0x00, NATIONAL, NATIONAL_DIGIS, 7];
    digis.extend_from_slice(&[0x01, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60]);
    digis[0] = (digis.len() - 1) as u8;
    assert_eq!(Failed::parse(&digis), Err(Error::BadDigis));

    let mut address = vec![0x00, 0x00, NATIONAL, NATIONAL_FAIL_ADD, 0x06, 0x00];
    address.extend_from_slice(&[0xFF; 5]);
    address[0] = (address.len() - 1) as u8;
    assert_eq!(Failed::parse(&address), Err(Error::BadAddress));
}

#[test]
fn a_parse_error_is_its_own_inner_error() {
    assert_eq!(<Error as ParserError<Input<'_>>>::into_inner(Error::NoParty), Ok(Error::NoParty));
}

#[test]
fn what_is_not_an_ax25_address_is_quoted_in_the_error() {
    assert_eq!(
        Error::BadAx25Address("N7L*M-5".into()).to_string(),
        "facility address \"N7L*M-5\" is not an AX.25 address"
    );
}

#[test]
fn an_ax25_address_that_is_not_text_is_refused_as_it_came() {
    let mut bad = linux_plain();
    let at = bad.len() - 7;
    bad[at..].copy_from_slice(b"N7L\xFFM-5");
    assert_eq!(Facilities::parse(&bad), Err(Error::BadAx25Address("N7L\u{FFFD}M-5".into())));
}
