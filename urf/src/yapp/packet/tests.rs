// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;

fn header(name: &[u8], size: u64, modified: Option<Modified>) -> Packet {
    Packet::Header(Header { name: Name::new(name).unwrap(), size, modified })
}

fn data(octets: &'static [u8]) -> Packet {
    Packet::Data(Block::new(Bytes::from_static(octets)).unwrap())
}

#[track_caller]
fn is_written_as(packet: &Packet, blocks: Blocks, octets: &[u8]) {
    assert_eq!(packet.encode(blocks), octets);
    let parsed = Parsed { packet: Ok(packet.clone()), length: octets.len() };
    assert_eq!(Packet::parse(octets, blocks), Some(parsed));
}

#[test]
fn the_packets_that_carry_nothing_are_two_octets() {
    for (packet, octets) in [
        (Packet::SendInit, [0x05, 0x01]),
        (Packet::ReceiveReady, [0x06, 0x01]),
        (Packet::ReceiveFile, [0x06, 0x02]),
        (Packet::ReceiveChecked, [0x06, 0x06]),
        (Packet::EndOfFile, [0x03, 0x01]),
        (Packet::AckEndOfFile, [0x06, 0x03]),
        (Packet::EndOfTransfer, [0x04, 0x01]),
        (Packet::AckEndOfTransfer, [0x06, 0x04]),
        (Packet::AckCancel, [0x06, 0x05]),
    ] {
        is_written_as(&packet, Blocks::Plain, &octets);
    }
}

#[test]
fn a_header_is_the_name_and_the_size_each_ended_by_a_nul() {
    let packet = header(b"A.ZIP", 1234, None);
    is_written_as(&packet, Blocks::Plain, b"\x01\x0bA.ZIP\x001234\x00");
}

#[test]
fn the_date_and_time_in_a_header_are_eight_hexadecimal_digits() {
    let modified = Modified { date: 0x1AC2, time: 0x6B2F };
    let packet = header(b"A.ZIP", 1234, Some(modified));
    is_written_as(&packet, Blocks::Plain, b"\x01\x14A.ZIP\x001234\x001AC26B2F\x00");
}

#[test]
fn a_header_with_something_else_after_the_size_has_no_date() {
    let parsed = Packet::parse(b"\x01\x0eA.ZIP\x001234\x00hi\x00", Blocks::Plain).unwrap();
    assert_eq!(parsed, Parsed { packet: Ok(header(b"A.ZIP", 1234, None)), length: 16 });
}

#[test]
fn a_header_without_a_size_is_unreadable() {
    let unreadable = |length| Some(Parsed { packet: Err(Unreadable::Header), length });
    assert_eq!(Packet::parse(b"\x01\x05A.ZIP", Blocks::Plain), unreadable(7));
    assert_eq!(Packet::parse(b"\x01\x08A.ZIP\x00?\x00", Blocks::Plain), unreadable(10));
    assert_eq!(Packet::parse(b"\x01\x00", Blocks::Plain), unreadable(2));
}

#[test]
fn a_block_is_its_length_and_its_octets() {
    is_written_as(&data(b"abc"), Blocks::Plain, b"\x02\x03abc");
}

#[test]
fn a_checked_block_ends_with_the_sum_of_its_octets() {
    is_written_as(&data(b"abc"), Blocks::Checked, b"\x02\x03abc\x26");
    is_written_as(&data(b"\xff\x02"), Blocks::Checked, b"\x02\x02\xff\x02\x01");
}

#[test]
fn a_block_of_256_octets_has_the_length_zero() {
    let octets = [0x41; 256];
    let packet = Packet::Data(Block::new(Bytes::copy_from_slice(&octets)).unwrap());
    is_written_as(&packet, Blocks::Plain, &[&[0x02, 0x00], &octets[..]].concat());
    is_written_as(&packet, Blocks::Checked, &[&[0x02, 0x00], &octets[..], &[0x00]].concat());
}

#[test]
fn a_block_holds_1_to_256_octets() {
    assert_eq!(Block::new(Bytes::new()), None);
    assert_eq!(Block::new(Bytes::from_static(&[0; 257])), None);
    assert_eq!(BlockLength::new(0), None);
    assert_eq!(BlockLength::new(1).unwrap().octets(), 1);
    assert_eq!(BlockLength::new(256), Some(BlockLength::MOST));
    assert_eq!(BlockLength::MOST.octets(), 256);
    assert_eq!(BlockLength::new(257), None);
}

#[test]
fn a_block_with_another_checksum_is_unreadable_and_its_end_is_known() {
    let parsed = Packet::parse(b"\x02\x03abc\x27\x03\x01", Blocks::Checked);
    assert_eq!(parsed, Some(Parsed { packet: Err(Unreadable::Checksum), length: 6 }));
}

#[test]
fn a_reason_follows_its_length_and_may_be_empty() {
    is_written_as(&Packet::NotReady(Text::new("no room")), Blocks::Plain, b"\x15\x07no room");
    is_written_as(&Packet::NotReady(Text::new("")), Blocks::Plain, b"\x15\x00");
    is_written_as(&Packet::Cancel(Text::new("enough")), Blocks::Plain, b"\x18\x06enough");
    is_written_as(&Packet::Cancel(Text::new("")), Blocks::Plain, b"\x18\x00");
}

#[test]
fn text_and_the_files_asked_for_follow_their_length() {
    is_written_as(&Packet::Text(Text::new("hello")), Blocks::Plain, b"\x10\x05hello");
    is_written_as(&Packet::ReceiveInit(Text::new("*.TXT")), Blocks::Plain, b"\x05\x02\x05*.TXT");
}

#[test]
fn a_resume_says_where_to_begin_and_whether_to_send_checksums() {
    let plain = Packet::Resume(Resume { from: 768, blocks: Blocks::Plain });
    is_written_as(&plain, Blocks::Plain, b"\x15\x06R\x00768\x00");
    let checked = Packet::Resume(Resume { from: 768, blocks: Blocks::Checked });
    is_written_as(&checked, Blocks::Plain, b"\x15\x08R\x00768\x00C\x00");
}

#[test]
fn a_reason_that_begins_with_r_is_not_a_resume() {
    let parsed = Packet::parse(b"\x15\x0aRead error", Blocks::Plain).unwrap();
    assert_eq!(parsed.packet, Ok(Packet::NotReady(Text::new("Read error"))));
}

#[test]
fn a_packet_is_read_when_its_last_octet_has_come() {
    let whole = b"\x01\x0bA.ZIP\x001234\x00";
    for length in 0..whole.len() {
        assert_eq!(Packet::parse(&whole[..length], Blocks::Plain), None, "{length}");
    }
    assert_eq!(Packet::parse(b"\x02\x03abc", Blocks::Checked), None);
}

#[test]
fn octets_that_are_in_no_packet_are_named() {
    let unknown = |octet, length| Some(Parsed { packet: Err(Unreadable::Unknown(octet)), length });
    assert_eq!(Packet::parse(b"N7LEM>", Blocks::Plain), unknown(0x4E, 1));
    assert_eq!(Packet::parse(b"\x05\x03", Blocks::Plain), unknown(0x03, 2));
    assert_eq!(Packet::parse(b"\x06\x07", Blocks::Plain), unknown(0x07, 2));
    assert_eq!(Packet::parse(b"\x03\x02", Blocks::Plain), unknown(0x02, 2));
    assert_eq!(Packet::parse(b"\x04\x00", Blocks::Plain), unknown(0x00, 2));
}

#[test]
fn a_time_is_kept_to_two_seconds_as_dos_keeps_it() {
    let at = civil::datetime(1993, 6, 2, 13, 25, 31, 0);
    assert_eq!(Modified::from(at), Modified { date: 0x1AC2, time: 0x6B2F });
}

#[test]
fn a_time_before_1980_is_the_first_that_dos_can_write() {
    let at = civil::datetime(1970, 1, 1, 0, 0, 0, 0);
    assert_eq!(Modified::from(at), Modified { date: 0x0021, time: 0x0000 });
}

#[test]
fn only_the_last_component_of_a_name_names_a_file() {
    let last = |name: &[u8]| Name::new(name).unwrap().last_component().to_vec();
    assert_eq!(last(b"A.ZIP"), b"A.ZIP");
    assert_eq!(last(b"/etc/passwd"), b"passwd");
    assert_eq!(last(b"C:\\BBS\\A.ZIP"), b"A.ZIP");
    assert_eq!(last(b"files/"), b"");
}

#[test]
fn a_name_fits_in_a_header_with_the_longest_size_and_a_date() {
    let longest = [b'A'; 224];
    let modified = Some(Modified { date: 0x1AC2, time: 0x6B2F });
    let octets = header(&longest, u64::MAX, modified).encode(Blocks::Plain);
    assert_eq!((octets.len(), octets[1]), (257, 255));
    assert_eq!(Name::new(&[b'A'; 225]), Err(NotAName));
    assert_eq!(Name::new(b"A\x00B"), Err(NotAName));
}

mod properties {
    use super::*;

    fn text() -> impl Strategy<Value = Text> {
        proptest::collection::vec(1u8.., 0..=255).prop_map(Text::new)
    }

    fn blocks() -> impl Strategy<Value = Blocks> {
        prop_oneof![Just(Blocks::Plain), Just(Blocks::Checked)]
    }

    fn header() -> impl Strategy<Value = Header> {
        let name = proptest::collection::vec(1u8.., 0..=LONGEST_NAME);
        let modified = any::<Option<(u16, u16)>>()
            .prop_map(|at| at.map(|(date, time)| Modified { date, time }));
        (name, any::<u64>(), modified).prop_map(|(name, size, modified)| Header {
            name: Name::new(&name).unwrap(),
            size,
            modified,
        })
    }

    fn block() -> impl Strategy<Value = Block> {
        proptest::collection::vec(any::<u8>(), 1..=256)
            .prop_map(|octets| Block::new(octets.into()).unwrap())
    }

    fn packet() -> impl Strategy<Value = Packet> {
        prop_oneof![
            Just(Packet::SendInit),
            text().prop_map(Packet::ReceiveInit),
            Just(Packet::ReceiveReady),
            Just(Packet::ReceiveFile),
            Just(Packet::ReceiveChecked),
            header().prop_map(Packet::Header),
            block().prop_map(Packet::Data),
            Just(Packet::EndOfFile),
            Just(Packet::AckEndOfFile),
            Just(Packet::EndOfTransfer),
            Just(Packet::AckEndOfTransfer),
            text().prop_map(Packet::NotReady),
            (any::<u64>(), blocks())
                .prop_map(|(from, blocks)| Packet::Resume(Resume { from, blocks })),
            text().prop_map(Packet::Cancel),
            Just(Packet::AckCancel),
            text().prop_map(Packet::Text),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_packet_reads_back_and_leaves_what_follows_it(
            packet in packet(),
            blocks in blocks(),
            after in proptest::collection::vec(any::<u8>(), 0..8),
        ) {
            let octets = packet.encode(blocks);
            let length = octets.len();
            let parsed = Packet::parse(&[&octets[..], &after].concat(), blocks);
            prop_assert_eq!(parsed, Some(Parsed { packet: Ok(packet), length }));
        }

        #[test]
        fn any_octets_are_a_packet_or_unreadable_or_too_few(
            octets in proptest::collection::vec(any::<u8>(), 0..600),
            blocks in blocks(),
        ) {
            if let Some(Parsed { length, .. }) = Packet::parse(&octets, blocks) {
                prop_assert!((1..=octets.len()).contains(&length));
            }
        }
    }
}
