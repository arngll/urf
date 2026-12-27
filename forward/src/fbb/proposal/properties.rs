// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

fn word(longest: usize) -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(prop_oneof![0x21u8..0x7f, 0x80u8..], 1..=longest)
}

fn proposal() -> impl Strategy<Value = Proposal> {
    let message = (
        any::<bool>(),
        prop::sample::select(vec![
            message::Type::Personal,
            message::Type::Bulletin,
            message::Type::Traffic,
        ]),
        word(6),
        word(40),
        word(6),
        word(Bid::MAX_LEN),
        any::<usize>(),
    )
        .prop_map(|(binary, msg_type, from, at, to, bid, size)| {
            Proposal::Message(Message {
                format: if binary { Kind::Binary } else { Kind::Ascii },
                header: crate::fbb::proposal::Header {
                    msg_type,
                    from: message::Originator::parse(&from).unwrap(),
                    at_bbs: message::At::new(&at),
                    to: message::Recipient::new(&to).unwrap(),
                    bid: Bid::new(&bid).unwrap(),
                },
                size,
            })
        });
    let encapsulated = (word(Bid::MAX_LEN), any::<usize>(), any::<usize>()).prop_map(
        |(bid, size, compressed_size)| Proposal::Encapsulated {
            bid: Bid::new(&bid).unwrap(),
            size,
            compressed_size,
        },
    );
    prop_oneof![message, encapsulated]
}

fn disposition() -> impl Strategy<Value = Disposition> {
    prop_oneof![
        Just(Disposition::Accept),
        Just(Disposition::Reject),
        Just(Disposition::Defer),
        any::<usize>().prop_map(Disposition::Restart),
    ]
}

fn line_sum(start: u8, line: &[u8]) -> u32 {
    let mut sum = Checksum(start);
    sum.add_line(line);
    u32::from(sum.0)
}

fn expected_line_sum(start: u8, line: &[u8]) -> u32 {
    (line.iter().copied().map(u32::from).sum::<u32>() + u32::from(start) + 13) % 256
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn proposal_round_trip(value in proposal()) {
        prop_assert_eq!(parse_proposal_line(&encode_proposal_line(&value)), Ok(value));
    }

    #[test]
    fn proposal_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = parse_proposal_line(&input);
    }

    #[test]
    fn dispositions_round_trip(values in prop::collection::vec(disposition(), 0..64)) {
        prop_assert_eq!(parse_fs_line(&encode_fs_line(&values)), Some(values));
    }

    #[test]
    fn dispositions_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = parse_fs_line(&input);
    }

    #[test]
    fn checksum_round_trip(values in prop::collection::vec(proposal(), 0..6)) {
        let (lines, trailer) = encode_proposals(&values);
        let mut expected = 0u8;
        let mut checksum = Checksum::default();
        for (line, value) in lines.iter().zip(&values) {
            let decoded = parse_proposal_line(line);
            prop_assert_eq!(decoded.as_ref(), Ok(value));
            for byte in line.iter().copied().chain(*b"\r") {
                expected = expected.wrapping_sub(byte);
            }
            checksum.add_line(line);
        }
        prop_assert_eq!(&trailer, &format!("F> {expected:02X}"));
        prop_assert_eq!(checksum.verify(&trailer), Ok(()));
    }

    #[test]
    fn an_ascii_line_adds_each_byte_and_its_cr_to_the_sum(
        start in any::<u8>(),
        line in prop::collection::vec(0u8..0x80, 0..64),
    ) {
        prop_assert_eq!(line_sum(start, &line), expected_line_sum(start, &line));
    }

    #[test]
    fn a_line_of_any_octets_adds_each_byte_and_its_cr_to_the_sum(
        start in any::<u8>(),
        line in prop::collection::vec(any::<u8>(), 0..64),
    ) {
        prop_assert_eq!(line_sum(start, &line), expected_line_sum(start, &line));
    }

    #[test]
    fn checksum_arbitrary_input(
        sum in any::<u8>(),
        input in prop::collection::vec(any::<u8>(), 0..4096),
    ) {
        let _ = Checksum(sum).verify(&input);
    }
}
