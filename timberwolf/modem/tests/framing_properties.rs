// SPDX-License-Identifier: ISC

//! Properties of the modem's framings.  A payload that every framing can
//! carry is recovered by the link layer's decoder from the bits or bytes
//! that the framing sends, and no payload makes a framing panic.

use proptest::prelude::*;
use twl2::fx25::Fx25Decoder;
use twl2::hdlc::HdlcDecoder;
use twl2::ieee802154::Ieee802154Decoder;
use twl2::il2p::{Il2pDecoder, TrailingCrc};
use twmodem::framing::{Framing, encode, frame};

/// The payload lengths that every framing can carry.  The minimum is the
/// shortest frame that the HDLC decoder returns, without its FCS, and the
/// maximum is what fits in an 802.15.4 PHY frame.
const CARRIED: std::ops::RangeInclusive<usize> = 13..=125;

fn framing() -> impl Strategy<Value = Framing> {
    prop::sample::select(vec![
        Framing::Hdlc,
        Framing::Fx25,
        Framing::Il2p(TrailingCrc::Absent),
        Framing::Il2p(TrailingCrc::Present),
        Framing::Ieee802154,
    ])
}

/// Returns the payloads that the link layer decodes from what `framing`
/// sends.
fn received(payload: &[u8], framing: Framing) -> Vec<Vec<u8>> {
    let mut buf = [0; 4096];
    match framing {
        Framing::Hdlc => {
            let mut decoder = HdlcDecoder::new();
            frame(payload, framing)
                .unwrap()
                .into_iter()
                .filter_map(|bit| decoder.push_bit(bit, &mut buf).ok().flatten())
                .map(|frame| frame.to_vec())
                .collect()
        }
        Framing::Fx25 => {
            let mut decoder = Fx25Decoder::new();
            frame(payload, framing)
                .unwrap()
                .into_iter()
                .filter_map(|bit| decoder.push_bit(bit).ok().flatten())
                .map(|frame| frame.data.to_vec())
                .collect()
        }
        Framing::Il2p(crc) => {
            let mut decoder = Il2pDecoder::new(crc);
            frame(payload, framing)
                .unwrap()
                .into_iter()
                .filter_map(|bit| decoder.push_bit(bit).ok().flatten())
                .map(|frame| frame.data.to_vec())
                .collect()
        }
        Framing::Ieee802154 => {
            let mut decoder = Ieee802154Decoder::new();
            encode(payload, framing)
                .unwrap()
                .into_iter()
                .filter_map(|byte| decoder.push_byte(byte, &mut buf).ok().flatten())
                .map(|frame| frame.to_vec())
                .collect()
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_payload_every_framing_carries_decodes_to_itself(
        payload in prop::collection::vec(any::<u8>(), CARRIED),
        framing in framing(),
    ) {
        prop_assert_eq!(received(&payload, framing), vec![payload]);
    }

    #[test]
    fn any_payload_is_framed_or_refused_with_a_reason(
        payload in prop::collection::vec(any::<u8>(), 0..=2048),
        framing in framing(),
    ) {
        match (encode(&payload, framing), frame(&payload, framing)) {
            (Ok(bytes), Ok(bits)) => prop_assert!(!bytes.is_empty() && !bits.is_empty()),
            (Err(encoding), Err(framing)) => prop_assert!(!encoding.is_empty() && !framing.is_empty()),
            (encoded, framed) => prop_assert!(false, "encode {encoded:?} but frame {framed:?}"),
        }
    }
}
