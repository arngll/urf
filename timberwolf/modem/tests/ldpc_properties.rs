// SPDX-License-Identifier: ISC

//! The LDPC codes as theorems: the bit-flipping and belief-propagation
//! decoders each return what the encoder took from a clean channel, the
//! marked stream carries any bits through, and no received bytes, bits
//! or soft values make a decoder panic.

use proptest::prelude::*;
use twmodem::fec::ldpc::stream::{Receiver, coded_len, encode_bits};
use twmodem::fec::ldpc::{LDPCCode, available_codes, decode, encode};
use twmodem::fec::ldpc_bp::BpDecoder;

/// The bits a stream codeword carries.
const STREAM_BLOCK: usize = 256;

fn code() -> impl Strategy<Value = LDPCCode> {
    prop::sample::select(
        available_codes()
            .into_iter()
            .map(|info| info.code)
            .collect::<Vec<_>>(),
    )
}

/// The telecommand codes, the short blocks packets use.
fn short_code() -> impl Strategy<Value = LDPCCode> {
    prop::sample::select(vec![LDPCCode::TC128, LDPCCode::TC256, LDPCCode::TC512])
}

/// A code and data bytes to fill one of its codewords.
fn message(code: impl Strategy<Value = LDPCCode>) -> impl Strategy<Value = (LDPCCode, Vec<u8>)> {
    code.prop_flat_map(|code| (Just(code), prop::collection::vec(any::<u8>(), code.k() / 8)))
}

fn bits_msb_first(bytes: &[u8]) -> Vec<bool> {
    bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |bit| byte & (1 << bit) != 0))
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_clean_codeword_decodes_to_its_data((code, data) in message(code())) {
        let codeword = encode(code, &data);
        prop_assert_eq!(codeword.len(), code.n() / 8);
        prop_assert_eq!(&codeword[..data.len()], &data[..]);
        prop_assert_eq!(decode(code, &codeword, 20), Some(data));
    }

    #[test]
    fn any_bytes_decode_to_a_data_block_or_to_nothing(
        (code, received) in code().prop_flat_map(|code| {
            let bytes = code.n() / 8;
            (Just(code), prop::collection::vec(any::<u8>(), bytes - 1..=bytes + 1))
        }),
    ) {
        if let Some(data) = decode(code, &received, 20) {
            prop_assert_eq!(received.len(), code.n() / 8);
            prop_assert_eq!(data.len(), code.k() / 8);
        }
    }

    #[test]
    fn belief_propagation_decodes_a_clean_codeword_to_itself(
        (code, data) in message(short_code()),
        confidence in 0.01f32..100.0,
    ) {
        let sent = bits_msb_first(&encode(code, &data));
        let llrs: Vec<f32> = sent.iter().map(|&bit| if bit { -confidence } else { confidence }).collect();
        prop_assert_eq!(BpDecoder::new(code).decode(&llrs, 20), Ok(sent));
    }

    #[test]
    fn belief_propagation_decides_a_bit_for_any_soft_value(
        (code, llrs) in short_code().prop_flat_map(|code| {
            // Proptest's f32 includes the infinities and NaN.
            (Just(code), prop::collection::vec(any::<f32>(), code.n()))
        }),
        iterations in 0..=20usize,
    ) {
        prop_assert_eq!(BpDecoder::new(code).decode(&llrs, iterations).map(|bits| bits.len()), Ok(code.n()));
    }

    #[test]
    fn the_marked_stream_carries_any_bits_padded_to_whole_codewords(
        bits in prop::collection::vec(any::<bool>(), 0..=1024),
    ) {
        let wire = encode_bits(&bits);
        prop_assert_eq!(wire.len(), coded_len(bits.len()));
        let mut receiver = Receiver::default();
        let received: Vec<bool> = wire
            .iter()
            .filter_map(|&bit| receiver.push(bit))
            .flat_map(|bytes| bits_msb_first(&bytes))
            .collect();
        let padded = bits.len().div_ceil(STREAM_BLOCK) * STREAM_BLOCK;
        let mut expected = bits;
        expected.resize(padded, false);
        prop_assert_eq!(received, expected);
    }

    #[test]
    fn any_bits_after_a_marker_decode_to_whole_data_blocks_or_to_nothing(
        before in prop::collection::vec(any::<bool>(), 0..=64),
        after in prop::collection::vec(any::<bool>(), 0..=1200),
    ) {
        let marker = encode_bits(&[false])[..64].to_vec();
        let mut receiver = Receiver::default();
        for bit in before.into_iter().chain(marker).chain(after) {
            if let Some(bytes) = receiver.push(bit) {
                prop_assert_eq!(bytes.len(), STREAM_BLOCK / 8);
            }
        }
    }
}
