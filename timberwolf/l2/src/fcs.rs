//! Frame Check Sequence (FCS) implementations for link-layer framing.
//!
//! Provides CRC-16 variants used by AX.25 (ISO-HDLC) and IEEE 802.15.4 (CCITT-FALSE).
//! Both use the same generator polynomial x^16 + x^12 + x^5 + 1, but differ in
//! reflection and initialization.

/// HDLC FCS good-check residue: running CRC-16/ISO-HDLC (without final XOR)
/// over a valid frame+FCS yields this constant.
const HDLC_GOOD_FCS: u16 = 0xF0B8;

/// CRC-16/ISO-HDLC (AX.25): poly 0x1021, init 0xFFFF, reflected in/out, XOR 0xFFFF.
///
/// Check value for b"123456789" is 0x906E.
pub fn crc16_hdlc(data: &[u8]) -> u16 {
    // Reflected polynomial: 0x8408
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0x8408;
            } else {
                crc >>= 1;
            }
        }
    }
    crc ^ 0xFFFF
}

/// Validate an HDLC frame with appended FCS by checking the residue.
///
/// Computes CRC-16/ISO-HDLC without final XOR over the entire `data_with_fcs`
/// slice (frame bytes followed by the two FCS bytes in little-endian order).
/// Returns true when the residue equals 0xF0B8.
pub fn check_hdlc_fcs(data_with_fcs: &[u8]) -> bool {
    // Run the CRC engine without the final XOR to get the raw residue.
    let mut crc: u16 = 0xFFFF;
    for &byte in data_with_fcs {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0x8408;
            } else {
                crc >>= 1;
            }
        }
    }
    crc == HDLC_GOOD_FCS
}

/// CRC-16/CCITT-FALSE (802.15.4/ARNGLL): poly 0x1021, init 0xFFFF, not reflected.
///
/// Check value for b"123456789" is 0x29B1.
pub fn crc16_ccitt_false(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if crc & 0x8000 != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Reverse the bits in a single byte.
pub(crate) fn reverse_bits(byte: u8) -> u8 {
    byte.reverse_bits()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const CHECK_INPUT: &[u8] = b"123456789";

    #[test]
    fn crc16_hdlc_check_value() {
        assert_eq!(crc16_hdlc(CHECK_INPUT), 0x906E);
    }

    #[test]
    fn crc16_hdlc_residue() {
        let data = b"123456789";
        let crc = crc16_hdlc(data);
        // Append FCS in little-endian order.
        let mut frame_with_fcs = data.to_vec();
        frame_with_fcs.push((crc & 0xFF) as u8);
        frame_with_fcs.push((crc >> 8) as u8);
        assert!(check_hdlc_fcs(&frame_with_fcs));
    }

    #[test]
    fn crc16_hdlc_bad_data_fails_residue() {
        let data = b"123456789";
        let crc = crc16_hdlc(data);
        let mut frame_with_fcs = data.to_vec();
        frame_with_fcs.push((crc & 0xFF) as u8);
        frame_with_fcs.push((crc >> 8) as u8);
        // Corrupt one byte.
        frame_with_fcs[3] ^= 0x01;
        assert!(!check_hdlc_fcs(&frame_with_fcs));
    }

    #[test]
    fn crc16_ccitt_false_check_value() {
        assert_eq!(crc16_ccitt_false(CHECK_INPUT), 0x29B1);
    }

    #[test]
    fn crc16_hdlc_empty() {
        // CRC of empty data: init XOR final = 0xFFFF ^ 0xFFFF = 0x0000
        assert_eq!(crc16_hdlc(&[]), 0x0000);
    }

    #[test]
    fn crc16_ccitt_false_empty() {
        // CRC of empty data: init stays 0xFFFF, no XOR out
        assert_eq!(crc16_ccitt_false(&[]), 0xFFFF);
    }

    /// The generator x^16 + x^12 + x^5 + 1, its x^16 term implied.
    const POLYNOMIAL: u16 = 0x1021;

    /// A shift register dividing by [`POLYNOMIAL`], fed each byte's bits in
    /// the order `bits` gives, starting from all ones.
    fn shift_register(data: &[u8], bits: impl Fn(u8) -> [bool; 8]) -> u16 {
        let mut register: u16 = 0xFFFF;
        for &byte in data {
            for bit in bits(byte) {
                let feedback = (register & 0x8000 != 0) != bit;
                register <<= 1;
                if feedback {
                    register ^= POLYNOMIAL;
                }
            }
        }
        register
    }

    fn least_significant_first(byte: u8) -> [bool; 8] {
        std::array::from_fn(|bit| byte >> bit & 1 == 1)
    }

    fn most_significant_first(byte: u8) -> [bool; 8] {
        std::array::from_fn(|bit| byte << bit & 0x80 != 0)
    }

    fn hdlc_register(data: &[u8]) -> u16 {
        !shift_register(data, least_significant_first).reverse_bits()
    }

    fn inputs_of_up_to_two_bytes() -> impl Iterator<Item = Vec<u8>> {
        std::iter::once(Vec::new())
            .chain((0..=u8::MAX).map(|byte| vec![byte]))
            .chain((0..=u16::MAX).map(|bytes| bytes.to_be_bytes().to_vec()))
    }

    #[test]
    fn every_input_of_up_to_two_bytes_has_the_crcs_of_the_register() {
        for data in inputs_of_up_to_two_bytes() {
            assert_eq!(crc16_hdlc(&data), hdlc_register(&data), "{data:02x?}");
            assert_eq!(
                crc16_ccitt_false(&data),
                shift_register(&data, most_significant_first),
                "{data:02x?}"
            );
        }
    }

    #[test]
    fn every_input_of_up_to_two_bytes_checks_good_exactly_when_it_is_two_zeros() {
        for data in inputs_of_up_to_two_bytes() {
            assert_eq!(check_hdlc_fcs(&data), data == [0, 0], "{data:02x?}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn the_hdlc_fcs_is_the_complemented_register_fed_least_significant_bit_first(
            data in prop::collection::vec(any::<u8>(), 0..=256),
        ) {
            prop_assert_eq!(crc16_hdlc(&data), hdlc_register(&data));
        }

        #[test]
        fn the_ccitt_false_crc_is_the_register_fed_most_significant_bit_first(
            data in prop::collection::vec(any::<u8>(), 0..=256),
        ) {
            prop_assert_eq!(
                crc16_ccitt_false(&data),
                shift_register(&data, most_significant_first)
            );
        }

        #[test]
        fn a_frame_checks_good_exactly_when_it_ends_in_its_fcs(
            frame in prop::collection::vec(any::<u8>(), 0..=256),
            trailer in any::<[u8; 2]>(),
            flip in any::<prop::sample::Index>(),
        ) {
            let fcs = hdlc_register(&frame).to_le_bytes();
            let checked = |trailer: [u8; 2]| check_hdlc_fcs(&[&frame[..], &trailer].concat());
            prop_assert!(checked(fcs));
            prop_assert_eq!(checked(trailer), trailer == fcs);
            let mut sent = [&frame[..], &fcs].concat();
            let bit = flip.index(sent.len() * 8);
            sent[bit / 8] ^= 1 << (bit % 8);
            prop_assert!(!check_hdlc_fcs(&sent));
        }
    }

    #[test]
    fn reverse_bits_smoke() {
        assert_eq!(reverse_bits(0b1000_0000), 0b0000_0001);
        assert_eq!(reverse_bits(0b1010_0101), 0b1010_0101);
        assert_eq!(reverse_bits(0xFF), 0xFF);
        assert_eq!(reverse_bits(0x00), 0x00);
    }
}
