// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

fn payload() -> impl Strategy<Value = Vec<u8>> {
    let longest = usize::from(u16::MAX) - 20;
    prop_oneof![
        Just(Vec::new()),
        any::<u8>().prop_map(move |byte| vec![byte; longest]),
        prop::collection::vec(any::<u8>(), 0..=longest),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn fragments_recover_the_payload_up_to_the_ipv4_length_limit(
        mut header in any::<[u8; 20]>(), payload in payload(), room in 8usize..=65535,
    ) {
        header[0] = 0x45;
        header[2..4].copy_from_slice(&u16::try_from(20 + payload.len()).unwrap().to_be_bytes());
        header[6..8].fill(0);
        let packet = [header.as_slice(), &payload].concat();
        let fragments = cut(&packet, 20 + room).unwrap();
        let mut recovered = Vec::new();
        for fragment in fragments {
            prop_assert_eq!(&fragment[4..6], &header[4..6]);
            prop_assert_eq!(&fragment[12..20], &header[12..20]);
            let offset = usize::from(u16::from_be_bytes([fragment[6], fragment[7]]) & 0x1fff);
            prop_assert_eq!(offset * 8, recovered.len());
            recovered.extend_from_slice(&fragment[20..]);
        }
        prop_assert_eq!(recovered, payload);
    }

    #[test]
    fn any_packet_and_limit_are_cut_or_refused(bytes in any::<Vec<u8>>(), most in any::<usize>()) {
        let _ = cut(&bytes, most);
    }
}
