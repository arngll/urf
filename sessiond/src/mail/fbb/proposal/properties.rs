// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

fn proposal() -> impl Strategy<Value = Proposal> {
    let message = (
        any::<bool>(),
        prop::sample::select(vec![
            message::Type::Personal,
            message::Type::Bulletin,
            message::Type::Traffic,
        ]),
        "[A-Z0-9]{1,6}",
        "[A-Z0-9.]{1,40}",
        "[A-Z0-9]{1,6}",
        "[A-Za-z0-9_]{1,12}",
        any::<usize>(),
    )
        .prop_map(|(binary, msg_type, from, at, to, bid, size)| {
            Proposal::Message(Message {
                format: if binary { Kind::Binary } else { Kind::Ascii },
                msg_type,
                from: from.as_str().into(),
                at_bbs: message::At::new(&at),
                to: to.as_str().into(),
                bid: Bid::new(&bid),
                size,
            })
        });
    let encapsulated = ("[A-Za-z0-9_]{1,12}", any::<usize>(), any::<usize>()).prop_map(
        |(bid, size, compressed_size)| Proposal::Encapsulated {
            bid: Bid::new(&bid),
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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn proposal_round_trip(value in proposal()) {
        prop_assert_eq!(parse_proposal_line(&encode_proposal_line(&value)), Ok(value));
    }

    #[test]
    #[ignore]
    fn proposal_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = parse_proposal_line(&String::from_utf8_lossy(&input));
    }

    #[test]
    #[ignore]
    fn dispositions_round_trip(values in prop::collection::vec(disposition(), 0..64)) {
        prop_assert_eq!(parse_fs_line(&encode_fs_line(&values)), Some(values));
    }

    #[test]
    #[ignore]
    fn dispositions_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = parse_fs_line(&String::from_utf8_lossy(&input));
    }

    #[test]
    #[ignore]
    fn checksum_round_trip(values in prop::collection::vec(proposal(), 0..6)) {
        let (lines, trailer) = encode_proposals(&values);
        let mut expected = 0u8;
        let mut checksum = Checksum::default();
        for (line, value) in lines.iter().zip(&values) {
            let decoded = parse_proposal_line(line);
            prop_assert_eq!(decoded.as_ref(), Ok(value));
            for byte in line.bytes().chain(*b"\r") {
                expected = expected.wrapping_sub(byte);
            }
            checksum.add_line(line);
        }
        prop_assert_eq!(trailer.as_str(), format!("F> {expected:02X}"));
        prop_assert_eq!(checksum.verify(&trailer), Ok(()));
    }

    #[test]
    #[ignore]
    fn checksum_arbitrary_input(
        sum in any::<u8>(),
        input in prop::collection::vec(any::<u8>(), 0..4096),
    ) {
        let _ = Checksum(sum).verify(&String::from_utf8_lossy(&input));
    }
}
