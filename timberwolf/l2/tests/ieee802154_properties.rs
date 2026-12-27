// SPDX-License-Identifier: ISC

//! Properties of IEEE 802.15.4 framing.  Every payload accepted by the
//! encoder decodes to itself, and no byte stream makes the decoder panic.

use proptest::prelude::*;
use twl2::ieee802154::{Ieee802154Decoder, Ieee802154Encoder, Ieee802154Error};

/// The longest payload: a PHY length of 127 less the 2-byte FCS.
const LONGEST: usize = 125;

/// The bytes added to a payload: preamble, SFD, length and FCS.
const OVERHEAD: usize = 8;

/// The SFD that ends the preamble.
const SFD: u8 = 0xa7;

fn receive(wire: &[u8], room: usize) -> Vec<Result<Vec<u8>, String>> {
    let mut decoder = Ieee802154Decoder::new();
    let mut buf = vec![0; room];
    wire.iter()
        .filter_map(|&byte| {
            decoder
                .push_byte(byte, &mut buf)
                .map(|frame| frame.map(|frame| frame.to_vec()))
                .map_err(|error| error.to_string())
                .transpose()
        })
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_payload_decodes_to_itself(payload in prop::collection::vec(any::<u8>(), 1..=LONGEST)) {
        let mut wire = [0; LONGEST + OVERHEAD];
        let len = Ieee802154Encoder::encode(&payload, &mut wire).unwrap();
        prop_assert_eq!(len, payload.len() + OVERHEAD);
        prop_assert_eq!(receive(&wire[..len], 127), vec![Ok(payload)]);
    }

    #[test]
    fn encoding_any_bytes_into_any_buffer_frames_them_or_says_why_not(
        payload in prop::collection::vec(any::<u8>(), 0..=200),
        room in 0..=200usize,
    ) {
        let mut wire = vec![0; room];
        match Ieee802154Encoder::encode(&payload, &mut wire) {
            Ok(len) => prop_assert_eq!(len, payload.len() + OVERHEAD),
            Err(Ieee802154Error::InvalidLength { len }) => {
                prop_assert_eq!((payload.len(), len), (0, 2));
            }
            Err(Ieee802154Error::PayloadTooLarge(length)) => {
                prop_assert_eq!(length, payload.len());
                prop_assert!(length > LONGEST);
            }
            Err(Ieee802154Error::BufferTooSmall { needed, available }) => {
                prop_assert_eq!((needed, available), (payload.len() + OVERHEAD, room));
            }
            Err(error) => prop_assert!(false, "unexpected {error}"),
        }
    }

    #[test]
    fn any_bytes_after_a_preamble_decode_or_are_refused(
        bytes in prop::collection::vec(any::<u8>(), 0..=300),
        room in 0..=200usize,
    ) {
        let mut wire = vec![0, 0, 0, 0, SFD];
        wire.extend(bytes);
        for frame in receive(&wire, room).into_iter().flatten() {
            prop_assert!((1..=LONGEST).contains(&frame.len()));
            prop_assert!(frame.len() + 2 <= room);
        }
    }
}
