//! Frame check sequences for link-layer framing.
//!
//! AX.25 uses CRC-16/ISO-HDLC and IEEE 802.15.4 uses CRC-16/KERMIT.
//! Both have the generator polynomial x^16 + x^12 + x^5 + 1, but they
//! differ in the initial value and in the XOR applied to the output.

/// CRC-16/ISO-HDLC (AX.25): poly 0x1021, init 0xFFFF, reflected in/out, XOR 0xFFFF.
///
/// Check value for b"123456789" is 0x906E.
pub const X25: crc::Crc<u16> = crc::Crc::<u16>::new(&crc::CRC_16_IBM_SDLC);

/// CRC-16/KERMIT (802.15.4/ARNGLL): poly 0x1021, init 0x0000, reflected in/out, no XOR.
///
/// Check value for b"123456789" is 0x2189.
pub const KERMIT: crc::Crc<u16> = crc::Crc::<u16>::new(&crc::CRC_16_KERMIT);

/// Validate an HDLC frame with appended FCS.
///
/// `data_with_fcs` is the frame bytes followed by the two FCS bytes in
/// little-endian order.
pub fn check_hdlc_fcs(data_with_fcs: &[u8]) -> bool {
    data_with_fcs
        .split_last_chunk::<2>()
        .is_some_and(|(frame, fcs)| X25.checksum(frame).to_le_bytes() == *fcs)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const CHECK_INPUT: &[u8] = b"123456789";

    #[test]
    fn crc16_hdlc_check_value() {
        assert_eq!(X25.checksum(CHECK_INPUT), 0x906E);
    }

    #[test]
    fn crc16_hdlc_residue() {
        assert!(check_hdlc_fcs(b"123456789\x6e\x90"));
    }

    #[test]
    fn crc16_hdlc_bad_data_fails_residue() {
        let mut frame_with_fcs = *b"123456789\x6e\x90";
        // Corrupt one byte.
        frame_with_fcs[3] ^= 0x01;
        assert!(!check_hdlc_fcs(&frame_with_fcs));
    }

    #[test]
    fn crc16_kermit_check_value() {
        assert_eq!(KERMIT.checksum(CHECK_INPUT), 0x2189);
    }

    #[test]
    fn crc16_hdlc_empty() {
        // CRC of empty data: init XOR final = 0xFFFF ^ 0xFFFF = 0x0000
        assert_eq!(X25.checksum(&[]), 0x0000);
    }

    #[test]
    fn crc16_kermit_empty() {
        // The register keeps its initial value, 0x0000, because nothing is
        // XORed out.
        assert_eq!(KERMIT.checksum(&[]), 0x0000);
    }

    /// The generator x^16 + x^12 + x^5 + 1, without its x^16 term.
    const POLYNOMIAL: u16 = 0x1021;

    /// Divides `data` by [`POLYNOMIAL`] in a shift register that starts at
    /// `register`.  The least significant bit of each byte is shifted in first.
    fn shift_register(data: &[u8], mut register: u16) -> u16 {
        for &byte in data {
            for bit in least_significant_first(byte) {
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

    fn hdlc_register(data: &[u8]) -> u16 {
        !shift_register(data, 0xFFFF).reverse_bits()
    }

    fn ieee802154_register(data: &[u8]) -> u16 {
        shift_register(data, 0x0000).reverse_bits()
    }

    fn inputs_of_up_to_two_bytes() -> impl Iterator<Item = Vec<u8>> {
        std::iter::once(Vec::new())
            .chain((0..=u8::MAX).map(|byte| vec![byte]))
            .chain((0..=u16::MAX).map(|bytes| bytes.to_be_bytes().to_vec()))
    }

    #[test]
    fn every_input_of_up_to_two_bytes_has_the_crcs_of_the_register() {
        for data in inputs_of_up_to_two_bytes() {
            assert_eq!(X25.checksum(&data), hdlc_register(&data), "{data:02x?}");
            assert_eq!(KERMIT.checksum(&data), ieee802154_register(&data), "{data:02x?}");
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
            prop_assert_eq!(X25.checksum(&data), hdlc_register(&data));
        }

        #[test]
        fn the_802_15_4_fcs_is_the_register_started_at_zero_and_fed_least_significant_bit_first(
            data in prop::collection::vec(any::<u8>(), 0..=256),
        ) {
            prop_assert_eq!(KERMIT.checksum(&data), ieee802154_register(&data));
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
}
