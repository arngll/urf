// SPDX-License-Identifier: MIT

use proptest::prelude::*;
use twl2::il2p::{Il2pDecoder, TrailingCrc};
use twl2::il2p_encode::il2p_encode;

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
    prop_oneof![
        translatable(),
        prop::collection::vec(any::<u8>(), 1..=1023),
    ]
}

fn crc() -> impl Strategy<Value = TrailingCrc> {
    prop_oneof![Just(TrailingCrc::Absent), Just(TrailingCrc::Present)]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    #[ignore = "timberwolf-z1r.36: Type 1 headers and trailing CRC"]
    fn every_encodable_packet_decodes_to_itself(packet in packet(), crc in crc()) {
        let wire = il2p_encode(&packet, crc).unwrap();
        prop_assert_eq!(receive(&wire, crc), vec![packet]);
    }
}
