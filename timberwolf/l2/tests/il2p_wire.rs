// SPDX-License-Identifier: ISC

use twl2::il2p::{FecLevelBit, Il2pDecoder, Il2pFrame, TrailingCrc};
use twl2::il2p_encode::il2p_encode;

fn bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn receive(wire: &[u8]) -> (Vec<Il2pFrame>, usize) {
    receive_with(wire, TrailingCrc::Absent)
}

fn receive_with(wire: &[u8], crc: TrailingCrc) -> (Vec<Il2pFrame>, usize) {
    let mut decoder = Il2pDecoder::new(crc);
    let mut frames = Vec::new();
    let mut errors = 0;
    for byte in wire {
        for bit in (0..8).rev() {
            match decoder.push_bit(byte & (1 << bit) != 0) {
                Ok(Some(frame)) => frames.push(frame),
                Ok(None) => {}
                Err(_) => errors += 1,
            }
        }
    }
    (frames, errors)
}

const S_FRAME: &str = "f15e4826574d57f1d2a8f06af27bad23bdc0";
const UI_FRAME: &str = "f15e486aea9cc20111fc141fda6ef25391bd";
const I_FRAME: &str =
    "f15e4826136d028cfefbe8aa942d6a3443353c699f0c755a38a17fa5dad8f6ea57373db12ab0de44a820d0";

#[test]
fn published_v06_s_ui_and_i_frames_reconstruct_complete_ax25_packets() {
    for (wire, expected) in [
        (S_FRAME, "968264888aaee4969668908a946f81"),
        (UI_FRAME, "86a24040404060969668908a94ff03f0"),
        (I_FRAME, "968264888aaee4969668908a9465b8cf303132333435363738"),
    ] {
        let (frames, errors) = receive(&bytes(wire));
        assert_eq!(errors, 0, "{wire}");
        assert_eq!(frames.len(), 1, "{wire}");
        assert_eq!(frames[0].data.as_ref(), bytes(expected));
        assert_eq!(frames[0].rs_corrections, 0);
    }
}

#[test]
fn each_header_symbol_is_corrected_before_descrambling() {
    for index in 3..18 {
        let mut wire = bytes(UI_FRAME);
        wire[index] ^= 0x5a;
        let (frames, errors) = receive(&wire);
        assert_eq!(errors, 0, "symbol {index}");
        assert_eq!(frames.len(), 1, "symbol {index}");
        assert_eq!(frames[0].data.as_ref(), bytes("86a24040404060969668908a94ff03f0"));
        assert_eq!(frames[0].rs_corrections, 1);
    }
}

#[test]
fn transparent_transmit_header_matches_independent_polynomial_division() {
    let packet = bytes("86a24040404060969668908a94ff0320");
    let encoded = il2p_encode(&packet, TrailingCrc::Absent, FecLevelBit::Clear).unwrap();
    assert_eq!(&encoded[..18], bytes("f15e480f70b36f43984826747de0ff8771f6"));
    let (frames, errors) = receive(&encoded);
    assert_eq!(errors, 0);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].data.as_ref(), packet);
    assert_eq!(frames[0].rs_corrections, 0);
}

#[test]
fn invalid_transparent_headers_reject_and_resume_sync_hunting() {
    for invalid in ["f15e480f70b36f439848aebc97381dd3ca89", "f15e480e6122baf25ce0ff87b859b7a16b5d"]
    {
        let mut wire = bytes(invalid);
        wire.extend(bytes(UI_FRAME));
        let (frames, errors) = receive(&wire);
        assert_eq!(errors, 1, "{invalid}");
        assert_eq!(frames.len(), 1, "{invalid}");
        assert_eq!(frames[0].data.as_ref(), bytes("86a24040404060969668908a94ff03f0"));
    }
}

const S_PACKET: &str = "968264888aaee4969668908a946f81";
const UI_PACKET: &str = "86a24040404060969668908a94ff03f0";
const I_PACKET: &str = "968264888aaee4969668908a9465b8cf303132333435363738";
const S_FRAME_CRC: &str = "f15e4826574d57f1d2a8f06af27bad23bdc07f001d2b";
const UI_FRAME_CRC: &str = "f15e486aea9cc20111fc141fda6ef25391bd476c5454";
const I_FRAME_CRC: &str = "f15e4826136d028cfefbe8aa942d6a3443353c699f0c755a38a17fa5dad8f6ea57373db12ab0de44a820d01d5a2b38";

#[test]
fn published_v06_examples_decode_with_their_trailing_crc() {
    for (wire, expected) in
        [(S_FRAME_CRC, S_PACKET), (UI_FRAME_CRC, UI_PACKET), (I_FRAME_CRC, I_PACKET)]
    {
        let (frames, errors) = receive_with(&bytes(wire), TrailingCrc::Present);
        assert_eq!(errors, 0, "{wire}");
        assert_eq!(frames.len(), 1, "{wire}");
        assert_eq!(frames[0].data.as_ref(), bytes(expected));
        assert_eq!(frames[0].rs_corrections, 0);
    }
}

#[test]
fn published_v06_examples_encode_byte_for_byte() {
    for (packet, wire) in
        [(S_PACKET, S_FRAME_CRC), (UI_PACKET, UI_FRAME_CRC), (I_PACKET, I_FRAME_CRC)]
    {
        assert_eq!(
            il2p_encode(&bytes(packet), TrailingCrc::Present, FecLevelBit::Clear).unwrap(),
            bytes(wire),
            "{packet}"
        );
    }
}

const S_FRAME_FEC_BIT_SET: &str = "f15e48ae9fa78f1386c409882edfbe19a8377f001d2b";
const UI_FRAME_FEC_BIT_SET: &str = "f15e48e222761ae34590edfd06cae169844a476c5454";
const I_FRAME_FEC_BIT_SET: &str = "f15e48aedb87da6eaa9711484889790e56c23c699f0c755a38a17fa5dad8f6ea57373db12ab0de44a820d01d5a2b38";

#[test]
fn with_the_fec_level_bit_set_only_the_header_of_each_published_example_changes() {
    for (packet, wire) in [
        (S_PACKET, S_FRAME_FEC_BIT_SET),
        (UI_PACKET, UI_FRAME_FEC_BIT_SET),
        (I_PACKET, I_FRAME_FEC_BIT_SET),
    ] {
        assert_eq!(
            il2p_encode(&bytes(packet), TrailingCrc::Present, FecLevelBit::Set).unwrap(),
            bytes(wire),
            "{packet}"
        );
    }
}

#[test]
fn frames_with_the_fec_level_bit_set_decode_without_corrections() {
    for (wire, packet) in [
        (S_FRAME_FEC_BIT_SET, S_PACKET),
        (UI_FRAME_FEC_BIT_SET, UI_PACKET),
        (I_FRAME_FEC_BIT_SET, I_PACKET),
    ] {
        let (frames, errors) = receive_with(&bytes(wire), TrailingCrc::Present);
        let received: Vec<_> =
            frames.iter().map(|frame| (frame.data.to_vec(), frame.rs_corrections)).collect();
        assert_eq!((received, errors), (vec![(bytes(packet), 0)], 0), "{wire}");
    }
}

#[test]
fn a_type_0_packet_with_the_fec_level_bit_set_decodes_with_and_without_the_trailing_crc() {
    let packet = bytes("86a24040404060969668908a94ff0320");
    for crc in [TrailingCrc::Absent, TrailingCrc::Present] {
        let clear = il2p_encode(&packet, crc, FecLevelBit::Clear).unwrap();
        let set = il2p_encode(&packet, crc, FecLevelBit::Set).unwrap();
        assert_eq!(&set[..18], bytes("f15e4887b859b7a1cc24df96a144ecbd6401"));
        assert_eq!(&set[18..], &clear[18..]);
        let (frames, errors) = receive_with(&set, crc);
        let received: Vec<_> =
            frames.iter().map(|frame| (frame.data.to_vec(), frame.rs_corrections)).collect();
        assert_eq!((received, errors), (vec![(packet.clone(), 0)], 0), "{crc:?}");
    }
}

fn corrupt(wire: &str, edits: &[(usize, u8)]) -> Vec<u8> {
    let mut wire = bytes(wire);
    for &(index, value) in edits {
        wire[index] = value;
    }
    wire
}

#[test]
fn trailing_crc_decides_only_packets_that_needed_correction() {
    let payload_error = (21, 0x00);
    let crc_bit_error = (43, 0x5d);
    let crc_pair_error = (43, 0x1e);
    let crc_second_pair_error = (44, 0x59);
    let crc_word_error = (43, 0x0e);
    for (edits, accepted) in [
        (vec![crc_word_error], true),
        (vec![payload_error, crc_bit_error], true),
        (vec![payload_error, crc_pair_error], true),
        (vec![payload_error, crc_pair_error, crc_second_pair_error], false),
        (vec![payload_error, crc_word_error], false),
    ] {
        let (frames, errors) = receive_with(&corrupt(I_FRAME_CRC, &edits), TrailingCrc::Present);
        let received: Vec<_> = frames.iter().map(|frame| frame.data.to_vec()).collect();
        if accepted {
            assert_eq!((received, errors), (vec![bytes(I_PACKET)], 0), "{edits:?}");
        } else {
            assert_eq!((received, errors), (vec![], 1), "{edits:?}");
        }
    }
}

// Reference encodings below come from tools/il2p-reference.c linked
// against il2p-test commit 87145b8.
const SIXBIT_PACKET: &str = "825a84408640e0969668908a946f03f06869";
const SIXBIT_TYPE_1: &str =
    "f15e4868f67e964ce8960051555a2541f88661c5a0fa9f619341a1e417ccb5403ac83c7700257f6c";
const SIXBIT_TYPE_0: &str = "f15e480f70b36f43984826747d68376dbb9685c42413b4d7f42e67299d9d828622cdd3bb73bc8265077cbd27984cbe5c881e98f300257f6c";
const L3_PACKET: &str = "968264888aaee4969668908a9465b8103132";
const L3_TYPE_1: &str =
    "f15e4826574d1395e3a0f468d1d0ceaf63663d7b84054079e47a0b794edb59434c543db81d1d625a";
const L3_TYPE_0: &str = "f15e480f70b36f43984826747d68376dbb96904ea948a4b7c34307927e50b74ab629be0d6851f9b3d28c0cab02f87f54e2012d531d1d625a";
const DAMA_PACKET: &str = "86a24040404060969668908a94ff03c341";
const DAMA_TYPE_1: &str =
    "f15e486aaef8b76d60d622632b00289287074ad515a89a42071f6a853d955356f580d5132b3613";
const DAMA_TYPE_0: &str = "f15e480f70b36f43984826747de0774fab6c8175a09995d7f42e67299d9d821ff30a62df68bf7daffea4d82083bf43ff4d8e26132b3613";
const LAYER_3_20_PACKET: &str = "968264888aaee4969668908a9465b8203132";
const LAYER_3_20_TYPE_0: &str = "f15e480f70b36f43984826747d68376dbb96904ea948a4b7c34307927e50b74ab61a952adb98dcd32e70340f7272b03b75a822a4252b3854";

#[test]
fn reference_type_1_headers_decode_to_their_packets() {
    for (wire, packet) in
        [(SIXBIT_TYPE_1, SIXBIT_PACKET), (L3_TYPE_1, L3_PACKET), (DAMA_TYPE_1, DAMA_PACKET)]
    {
        let (frames, errors) = receive_with(&bytes(wire), TrailingCrc::Present);
        let received: Vec<_> = frames.iter().map(|frame| frame.data.to_vec()).collect();
        assert_eq!((received, errors), (vec![bytes(packet)], 0), "{wire}");
    }
}

#[test]
fn headers_decoders_read_differently_go_untranslated() {
    for (packet, wire) in [
        (SIXBIT_PACKET, SIXBIT_TYPE_0),
        (L3_PACKET, L3_TYPE_0),
        (DAMA_PACKET, DAMA_TYPE_0),
        (LAYER_3_20_PACKET, LAYER_3_20_TYPE_0),
    ] {
        assert_eq!(
            il2p_encode(&bytes(packet), TrailingCrc::Present, FecLevelBit::Clear).unwrap(),
            bytes(wire),
            "{packet}"
        );
    }
}

// A channel with a 1% bit error rate damaged this packet's Type 0 header
// beyond what its RS code can correct.  The miscorrected header differs
// from the one sent, but not in the byte count.  il2p-test decodes the
// packet and relies on the trailing CRC to confirm it.
const MISCORRECTED_PACKET: &str = "8a92b4404040e6869c6ea240407950201fd66ffe7488062c963943c1971b91ee1cb1fbfe2dd6fdda1b267194d692d0015da103201f86f66e4f96b034c04b7fa2c120";
const MISCORRECTED_HEADER: &str = "f15e484f70b36f431080446475e4bbc088308d8eb984cecb301f658422761ad9a69afd7f234bef87be12b42147132c49270d4ef9161461f9989fae147e4f0102765f8ac8e9487c7f3a5604d94811ddfe66fe5bb680bbe037dc33098ca5f091e5278772f12513711d";

#[test]
fn trailing_crc_confirms_headers_corrected_outside_the_byte_count() {
    let wire = bytes(MISCORRECTED_HEADER);
    let (frames, _) = receive_with(&wire, TrailingCrc::Present);
    let received: Vec<_> = frames.iter().map(|frame| frame.data.to_vec()).collect();
    assert_eq!(received, vec![bytes(MISCORRECTED_PACKET)]);
    assert_eq!(receive_with(&wire, TrailingCrc::Absent).0.len(), 0);
}

#[test]
fn a_sync_word_inside_a_failed_header_starts_its_own_packet() {
    let mut wire = bytes("f15e48a5c3961e7b");
    wire.extend(bytes(UI_FRAME_CRC));
    let (frames, errors) = receive_with(&wire, TrailingCrc::Present);
    let received: Vec<_> = frames.iter().map(|frame| frame.data.to_vec()).collect();
    assert_eq!((received, errors), (vec![bytes(UI_PACKET)], 1));
}

#[test]
fn a_packet_cut_short_does_not_swallow_the_packet_after_it() {
    let long = il2p_encode(&[0x5a; 500], TrailingCrc::Present, FecLevelBit::Clear).unwrap();
    let mut wire = long[..60].to_vec();
    wire.extend(bytes(UI_FRAME_CRC));
    wire.extend([0x55; 8]);
    let mut decoder = Il2pDecoder::new(TrailingCrc::Present);
    let received: Vec<Vec<u8>> = twl2::bits::msb_first(&wire)
        .filter_map(|bit| decoder.push_bit(bit).ok().flatten())
        .map(|frame| frame.data.to_vec())
        .collect();
    assert_eq!(received, vec![bytes(UI_PACKET)]);
}

fn packets(wire: &[u8], crc: TrailingCrc) -> Vec<Vec<u8>> {
    receive_with(wire, crc).0.iter().map(|frame| frame.data.to_vec()).collect()
}

#[test]
fn with_the_trailing_crc_a_burst_across_a_header_byte_boundary_is_corrected() {
    let mut wire = bytes(I_FRAME_CRC);
    wire[7] ^= 0x01;
    wire[8] ^= 0x80;
    assert_eq!(packets(&wire, TrailingCrc::Present), vec![bytes(I_PACKET)]);
}

#[test]
fn with_the_trailing_crc_a_burst_across_a_header_only_packets_boundary_is_corrected() {
    let mut wire = bytes(UI_FRAME_CRC);
    wire[10] ^= 0x03;
    wire[11] ^= 0xc0;
    assert_eq!(packets(&wire, TrailingCrc::Present), vec![bytes(UI_PACKET)]);
}

#[test]
fn a_header_burst_and_one_more_damaged_symbol_are_refused_with_the_trailing_crc() {
    let mut wire = bytes(I_FRAME_CRC);
    wire[7] ^= 0x01;
    wire[8] ^= 0x80;
    wire[15] ^= 0x5a;
    assert_eq!(packets(&wire, TrailingCrc::Present), Vec::<Vec<u8>>::new());
}

#[test]
fn without_the_trailing_crc_a_burst_across_a_header_byte_boundary_is_refused() {
    let mut wire = bytes(I_FRAME);
    wire[7] ^= 0x01;
    wire[8] ^= 0x80;
    assert_eq!(packets(&wire, TrailingCrc::Absent), Vec::<Vec<u8>>::new());
}

#[test]
fn two_header_symbols_damaged_apart_are_refused_with_the_trailing_crc() {
    let mut wire = bytes(I_FRAME_CRC);
    wire[5] ^= 0x10;
    wire[12] ^= 0x5a;
    assert_eq!(packets(&wire, TrailingCrc::Present), Vec::<Vec<u8>>::new());
}

fn weighed_packets(wire: &[u8], weak: &[usize]) -> Vec<Vec<u8>> {
    let mut decoder = Il2pDecoder::new(TrailingCrc::Present);
    (0..wire.len() * 8)
        .filter_map(|position| {
            let bit = wire[position / 8] & (0x80 >> (position % 8)) != 0;
            let reliability = if weak.contains(&position) { 0.1 } else { 1.0 };
            decoder.push_soft(bit, reliability).ok().flatten()
        })
        .map(|frame| frame.data.to_vec())
        .collect()
}

fn header_damaged_apart() -> (Vec<u8>, [usize; 5]) {
    let mut wire = bytes(I_FRAME_CRC);
    wire[5] ^= 0x10;
    wire[12] ^= 0x5a;
    (wire, [43, 97, 99, 100, 102])
}

#[test]
fn two_header_symbols_damaged_apart_at_their_least_reliable_bits_are_corrected_with_the_trailing_crc()
 {
    let (wire, damaged) = header_damaged_apart();
    assert_eq!(weighed_packets(&wire, &damaged), vec![bytes(I_PACKET)]);
}

#[test]
fn two_header_symbols_damaged_apart_where_other_bits_are_least_reliable_are_refused() {
    let (wire, _) = header_damaged_apart();
    assert_eq!(
        weighed_packets(&wire, &[24, 25, 26, 27, 28, 29, 30, 31, 32]),
        Vec::<Vec<u8>>::new()
    );
}

fn crc_damaged_in_two_codewords() -> (Vec<u8>, [usize; 4]) {
    let mut wire = bytes(I_FRAME_CRC);
    wire[20] ^= 0xff;
    wire[43] ^= 0x30;
    wire[45] ^= 0x06;
    (wire, [346, 347, 365, 366])
}

#[test]
fn a_crc_damaged_at_its_least_reliable_bits_confirms_a_corrected_packet() {
    let (wire, damaged) = crc_damaged_in_two_codewords();
    assert_eq!(weighed_packets(&wire, &damaged), vec![bytes(I_PACKET)]);
}

#[test]
fn a_crc_damaged_where_other_bits_are_least_reliable_refuses_a_corrected_packet() {
    let (wire, _) = crc_damaged_in_two_codewords();
    assert_eq!(weighed_packets(&wire, &[345, 348, 361, 362]), Vec::<Vec<u8>>::new());
    assert_eq!(packets(&wire, TrailingCrc::Present), Vec::<Vec<u8>>::new());
}

#[test]
fn without_the_trailing_crc_a_header_only_packet_is_corrected_through_a_damaged_sync_word_and_header()
 {
    let damaged_sync = (2, 0x4c);
    let damaged_header = (5, 0x00);
    let s_packet = bytes("968264888aaee4969668908a946f81");
    for edits in [vec![damaged_sync], vec![damaged_header], vec![damaged_sync, damaged_header]] {
        assert_eq!(
            packets(&corrupt(S_FRAME, &edits), TrailingCrc::Absent),
            vec![s_packet.clone()],
            "{edits:?}"
        );
    }
}

#[test]
fn an_inverted_packet_decodes_as_sent() {
    for (wire, crc, packet) in
        [(UI_FRAME, TrailingCrc::Absent, UI_PACKET), (I_FRAME_CRC, TrailingCrc::Present, I_PACKET)]
    {
        let inverted: Vec<u8> = bytes(wire).iter().map(|byte| !byte).collect();
        let (frames, errors) = receive_with(&inverted, crc);
        let received: Vec<_> = frames.iter().map(|frame| frame.data.to_vec()).collect();
        assert_eq!((received, errors), (vec![bytes(packet)], 0), "{wire}");
    }
}

#[test]
fn with_the_trailing_crc_a_header_burst_counts_the_two_symbols_it_changed() {
    let mut wire = bytes(I_FRAME_CRC);
    wire[7] ^= 0x01;
    wire[8] ^= 0x80;
    let (frames, errors) = receive_with(&wire, TrailingCrc::Present);
    let received: Vec<_> =
        frames.iter().map(|frame| (frame.data.to_vec(), frame.rs_corrections)).collect();
    assert_eq!((received, errors), (vec![(bytes(I_PACKET), 2)], 0));
}

const SHIFTED_WIRE: &str = "e40ea1b7f00f4c90bc673f11615afd540495ba7aced1231fccb21f20e7794f333424585614e0df5c2630706fbb0334003a7a254a718c4aa572fc22a96fd2229fb2bfe63fd0a3b83988fe5ad405525c5bdc3b00a0";
const UNSHIFTED_WIRE: &str = "1bf15e480ff0b36f4398c0ee9ea502abeb6a4585312edce0334de0df1886b0cccbdba7a9eb1f20a3d9cf8f9044fccbffc585dab58e73b55a8d03dd56902ddd604d4019c02f5c47c67701a52bfaada3a423c4ff";
const UNSHIFTED_PACKET: &str = "82a0a4a64040609c60868298986103f000a15b5d39b5bf90ae88917925c63f45f38c53b6c508b7716d52671658f9b29a";

#[test]
fn a_received_packet_decodes_without_the_trailing_crc() {
    assert_eq!(packets(&bytes(UNSHIFTED_WIRE), TrailingCrc::Absent), vec![bytes(UNSHIFTED_PACKET)]);
}

#[test]
fn a_header_miscorrected_to_count_one_more_byte_does_not_take_the_payload_shifted_by_a_byte() {
    assert_eq!(packets(&bytes(SHIFTED_WIRE), TrailingCrc::Absent), Vec::<Vec<u8>>::new());
}
