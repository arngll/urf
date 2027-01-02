// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

fn framed() -> impl Strategy<Value = (Framing, Vec<u8>)> {
    prop_oneof![Just(Framing::Trailer), Just(Framing::Kiss), Just(Framing::Xaxtcp)].prop_flat_map(
        |framing| {
            let limit = LONGEST_BODY - if framing == Framing::Kiss { 1 } else { 2 };
            let frame = prop_oneof![
                8 => prop::collection::vec(any::<u8>(), 1..=330),
                1 => prop::collection::vec(any::<u8>(), 1..=limit),
                1 => any::<u8>().prop_map(move |byte| vec![byte; limit]),
            ];
            (Just(framing), frame)
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn frames_up_to_the_body_limit_come_back(
        (framing, frame) in framed(), split in any::<prop::sample::Index>(),
    ) {
        let wire = framing.on_stream(&framing.body(&frame)).unwrap();
        let at = split.index(wire.len() + 1);
        let mut decoder = delimited(framing);
        let mut input = BytesMut::from(&wire[..at]);
        let first = decoder.decode(&mut input).unwrap();
        input.extend_from_slice(&wire[at..]);
        let received = first.or_else(|| decoder.decode(&mut input).unwrap());
        prop_assert_eq!(received, Some(frame));
        prop_assert_eq!(decoder.decode(&mut input).unwrap(), None);
    }

    #[test]
    fn any_stream_yields_frames_or_stops(
        data in prop::collection::vec(any::<u8>(), 0..=1024),
    ) {
        for framing in [Framing::Trailer, Framing::Kiss, Framing::Xaxtcp] {
            let mut decoder = delimited(framing);
            let mut input = BytesMut::from(data.as_slice());
            while let Ok(Some(frame)) = decoder.decode(&mut input) {
                prop_assert!(!frame.is_empty());
            }
        }
    }
}
