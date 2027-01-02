// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn any_destination_octet_is_a_digit_with_flags_or_is_refused(byte in any::<u8>()) {
        let expected = [(&b"0123456789L"[..], false, false), (b"ABCDEFGHIJK", true, false), (b"PQRSTUVWXYZ", true, true)]
            .into_iter().find_map(|(alphabet, message, flag)| {
                let index = alphabet.iter().position(|&b| b == byte)?;
                Some(((index % 10) as u8, message, flag))
            });
        prop_assert_eq!(decode_dest_char(byte).ok(), expected);
    }

    #[test]
    fn any_mic_e_packet_decodes_or_is_refused(dst in any::<Vec<u8>>(), payload in any::<Vec<u8>>()) {
        let _ = decode_mic_e(&dst, &payload);
        let _ = decode_mic_e_full(&dst, &payload);
        let _ = decode_mic_e_full(b"S32UVT", &payload);
    }

    #[test]
    fn a_mic_e_report_gives_its_symbol_motion_status_and_altitude(
        symbol in crate::strategy::symbol(), course in 0u16..=360, speed in 0u16..800,
        altitude in prop::option::of(0u32..=999999), said in crate::strategy::text_without(b'/'),
    ) {
        let feet = altitude.map_or_else(String::new, |feet| format!("/A={feet:06}"));
        let status = BString::from([&said[..], feet.as_bytes()].concat());
        let mut packet = vec![b'(', b'_', b'f', 28 + (speed / 10) as u8,
            28 + (speed % 10 * 10 + course / 100) as u8, 28 + (course % 100) as u8, symbol.code(), symbol.table()];
        packet.extend_from_slice(&status);
        let (pos, icon, motion, text) = decode_mic_e(b"S32UVT", &packet).unwrap();
        prop_assert_eq!((icon, text), (symbol, status));
        prop_assert_eq!((motion.course.degrees(), motion.speed), (course, f64::from(speed)));
        prop_assert!((pos.lat - 33.42733333333333).abs() < 1e-12);
        prop_assert!((pos.lon + 112.129).abs() < 1e-12);
        let full = decode_mic_e_full(b"S32UVT", &packet).unwrap();
        prop_assert_eq!(full.altitude, altitude.map(f64::from));
    }
}
