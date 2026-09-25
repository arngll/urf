// SPDX-License-Identifier: MIT

use super::*;
use proptest::prelude::*;

fn header() -> impl Strategy<Value = FrameHeader> {
    let kind = prop_oneof![
        Just(Kind::Init),
        Just(Kind::Retransmit),
        Just(Kind::Ack),
        Just(Kind::Nak),
        (any::<bool>(), any::<bool>()).prop_map(|(eot, compressed)| Kind::Data { eot, compressed }),
    ];
    (
        kind,
        prop::sample::select(vec![Direction::Push, Direction::Pull, Direction::Bidirectional]),
        prop::sample::select(vec![
            TransferType::File,
            TransferType::Text,
            TransferType::Stream,
            TransferType::Mail,
        ]),
        any::<u16>(),
        any::<u16>(),
    )
        .prop_map(|(kind, direction, transfer_type, seq, retx_index)| FrameHeader {
            kind,
            direction,
            transfer_type,
            seq,
            retx_index,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore]
    fn frame_round_trip(
        header in header(), payload in prop::collection::vec(any::<u8>(), 0..=MAX_PAYLOAD_LEN),
        bytes in any::<[u8; 32]>(),
    ) {
        let key = Key::from(bytes);
        let frame = Frame { header, payload };
        prop_assert_eq!(Frame::decode(&frame.encode(&key), &key), Ok(frame));
    }

    #[test]
    #[ignore]
    fn frame_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096), bytes in any::<[u8; 32]>()) {
        let _ = Frame::decode(&input, &Key::from(bytes));
    }

    #[test]
    #[ignore]
    fn authenticated_arbitrary_input(mut input in prop::collection::vec(any::<u8>(), 0..4096), bytes in any::<[u8; 32]>()) {
        let key = Key::from(bytes);
        let tag = compute_hmac(&key, &input);
        input.extend_from_slice(&tag);
        let _ = Frame::decode(&input, &key);
    }

    #[test]
    #[ignore]
    fn changed_frame_is_rejected(
        header in header(), payload in prop::collection::vec(any::<u8>(), 0..4096),
        bytes in any::<[u8; 32]>(), position in any::<usize>(), bit in 0u8..8,
    ) {
        let key = Key::from(bytes);
        let mut encoded = Frame { header, payload }.encode(&key);
        let index = position % encoded.len();
        encoded[index] ^= 1 << bit;
        prop_assert_eq!(Frame::decode(&encoded, &key), Err(FrameError::HmacMismatch));
    }

    #[test]
    #[ignore]
    fn retransmit_round_trip(sequences in prop::collection::vec(any::<u16>(), 0..1024)) {
        prop_assert_eq!(decode_retransmit_request(&encode_retransmit_request(&sequences)), Ok(sequences));
    }

    #[test]
    #[ignore]
    fn retransmit_arbitrary_input(input in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = decode_retransmit_request(&input);
    }
}
