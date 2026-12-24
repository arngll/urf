// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use twl2::il2p::{FecLevelBit, Il2pDecoder, TrailingCrc};
use twl2::il2p_encode::{Il2pEncodeError, il2p_encode};

fn receive(wire: &[u8], crc: TrailingCrc) -> Vec<Vec<u8>> {
    let mut decoder = Il2pDecoder::new(crc);
    let mut packets = Vec::new();
    for byte in wire {
        for bit in (0..8).rev() {
            if let Ok(Some(frame)) = decoder.push_bit(byte & (1 << bit) != 0) {
                packets.push(frame.data.to_vec());
            }
        }
    }
    packets
}

fn callsign() -> impl Strategy<Value = Vec<u8>> {
    "[A-Z0-9]{1,6}".prop_map(|call| format!("{call:<6}").bytes().map(|ch| ch << 1).collect())
}

fn control() -> impl Strategy<Value = (u8, Option<u8>)> {
    let pid = prop::sample::select(vec![0x01, 0x06, 0x07, 0x08, 0xcc, 0xcd, 0xce, 0xcf, 0xf0]);
    let unnumbered = prop::sample::select(vec![0x2f, 0x43, 0x0f, 0x63, 0x87, 0xaf, 0xe3]);
    prop_oneof![
        (any::<u8>(), pid.clone()).prop_map(|(control, pid)| (control & 0xfe, Some(pid))),
        any::<u8>().prop_map(|control| ((control & 0xfc) | 1, None)),
        (unnumbered, any::<bool>()).prop_map(|(opcode, pf)| (opcode | u8::from(pf) << 4, None)),
        (pid, any::<bool>()).prop_map(|(pid, pf)| (0x03 | u8::from(pf) << 4, Some(pid))),
    ]
}

prop_compose! {
    fn translatable()(
        destination in callsign(),
        source in callsign(),
        ssids in any::<u8>(),
        command in any::<bool>(),
        (control, pid) in control(),
        info in prop::collection::vec(any::<u8>(), 0..=1023),
    ) -> Vec<u8> {
        let command = command || control & 1 == 0;
        let mut packet = destination;
        packet.push(0x60 | (ssids >> 4) << 1 | u8::from(command) << 7);
        packet.extend(source);
        packet.push(0x61 | (ssids & 15) << 1 | u8::from(!command) << 7);
        packet.push(control);
        packet.extend(pid);
        packet.extend(info);
        packet
    }
}

fn packet() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![translatable(), prop::collection::vec(any::<u8>(), 1..=1023),]
}

fn crc() -> impl Strategy<Value = TrailingCrc> {
    prop_oneof![Just(TrailingCrc::Absent), Just(TrailingCrc::Present)]
}

fn fec_level_bit() -> impl Strategy<Value = FecLevelBit> {
    prop_oneof![Just(FecLevelBit::Clear), Just(FecLevelBit::Set)]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn every_encodable_packet_decodes_to_itself(
        packet in packet(),
        crc in crc(),
        fec_level_bit in fec_level_bit(),
    ) {
        let wire = il2p_encode(&packet, crc, fec_level_bit).unwrap();
        prop_assert_eq!(receive(&wire, crc), vec![packet]);
    }

    #[test]
    fn encoding_any_bytes_frames_them_or_refuses_an_empty_or_oversized_payload(
        packet in prop::collection::vec(any::<u8>(), 0..=1100),
        crc in crc(),
        fec_level_bit in fec_level_bit(),
    ) {
        match il2p_encode(&packet, crc, fec_level_bit) {
            Ok(wire) => prop_assert_eq!(&wire[..3], &[0xf1, 0x5e, 0x48]),
            Err(Il2pEncodeError::EmptyPayload) => prop_assert!(packet.is_empty()),
            Err(Il2pEncodeError::PayloadTooLarge(length)) => prop_assert!(length > 1023),
        }
    }

    #[test]
    fn any_bytes_after_a_sync_word_in_either_polarity_decode_or_are_refused(
        bytes in prop::collection::vec(any::<u8>(), 0..=1400),
        inverted in any::<bool>(),
        crc in crc(),
    ) {
        let sync = [0xf1u8, 0x5e, 0x48].map(|byte| if inverted { !byte } else { byte });
        let wire: Vec<u8> = sync.into_iter().chain(bytes).collect();
        let mut decoder = Il2pDecoder::new(crc);
        for byte in &wire {
            for bit in (0..8).rev() {
                if let Ok(Some(frame)) = decoder.push_bit(byte & (1 << bit) != 0) {
                    prop_assert!(frame.data.len() <= 1023 + 16);
                }
            }
        }
    }
}
