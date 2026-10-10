// SPDX-License-Identifier: ISC

use super::*;

// --- Ssid ---

#[test]
fn ssid_zero_is_valid() {
    assert_eq!(Ssid::try_from(0u8), Ok(Ssid::from_repr(0).unwrap()));
}

#[test]
fn ssid_fifteen_is_valid() {
    assert_eq!(Ssid::try_from(15u8), Ok(Ssid::from_repr(15).unwrap()));
}

#[test]
fn ssid_sixteen_is_error() {
    assert_eq!(
        Ssid::try_from(16u8),
        Err(urf::types::station::Error::SsidOutOfRange(16))
    );
}

// --- Id parsing ---

#[test]
fn id_no_ssid_defaults_to_zero() {
    let id = Id::try_from("NJ7P").unwrap();
    assert_eq!(
        id,
        Id::new(
            Callsign::try_from("NJ7P").unwrap(),
            Ssid::from_repr(0).unwrap()
        )
    );
}

#[test]
fn id_with_ssid_seven() {
    let id = Id::try_from("NJ7P-7").unwrap();
    assert_eq!(
        id,
        Id::new(
            Callsign::try_from("NJ7P").unwrap(),
            Ssid::from_repr(7).unwrap()
        )
    );
}

#[test]
fn id_with_explicit_ssid_zero() {
    let id = Id::try_from("NJ7P-0").unwrap();
    assert_eq!(
        id,
        Id::new(
            Callsign::try_from("NJ7P").unwrap(),
            Ssid::from_repr(0).unwrap()
        )
    );
}

#[test]
fn id_with_ssid_sixteen_is_error() {
    assert!(Id::try_from("NJ7P-16").is_err());
}

// --- Display ---

#[test]
fn display_omits_default_ssid() {
    let id = Id::try_from("NJ7P-0").unwrap();
    assert_eq!(id.to_string(), "NJ7P");
}

#[test]
fn display_includes_nonzero_ssid() {
    let id = Id::try_from("NJ7P-7").unwrap();
    assert_eq!(id.to_string(), "NJ7P-7");
}

// --- Equality ---

#[test]
fn no_ssid_equals_ssid_zero() {
    let a = Id::try_from("NJ7P").unwrap();
    let b = Id::try_from("NJ7P-0").unwrap();
    assert_eq!(a, b);
}

// --- WireId ---

// Destination "NJ7P-0" (command, not last): C=1, reserved=11, SSID=0, extension=0 → 0xE0
// 'N'=0x9C 'J'=0x94 '7'=0x6E 'P'=0xA0 ' '=0x40 ' '=0x40 SSID=0xE0
const DST_BYTES: [u8; 7] = [0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0];

// Source "N7LEM-0" (response side, last in chain): C=0, reserved=11, SSID=0, extension=1 → 0x61
// 'N'=0x9C '7'=0x6E 'L'=0x98 'E'=0x8A 'M'=0x9A ' '=0x40 SSID=0x61
const SRC_BYTES: [u8; 7] = [0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61];

// Destination "NJ7P-7" (command, not last): SSID=0111=0x0E in bits 1-4 → SSID byte = 0xEE
const DST7_BYTES: [u8; 7] = [0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xEE];

#[test]
fn wireid_decode_destination() {
    let (wire, ext) = WireId::decode(DST_BYTES).unwrap();
    assert_eq!(wire.id, Id::try_from("NJ7P-0").unwrap());
    assert!(wire.c_or_h);
    assert_eq!(wire.reserved, 3);
    assert!(!ext);
}

#[test]
fn wireid_decode_source() {
    let (wire, ext) = WireId::decode(SRC_BYTES).unwrap();
    assert_eq!(wire.id, Id::try_from("N7LEM-0").unwrap());
    assert!(!wire.c_or_h);
    assert_eq!(wire.reserved, 3);
    assert!(ext);
}

#[test]
fn wireid_decode_destination_with_ssid_7() {
    let (wire, ext) = WireId::decode(DST7_BYTES).unwrap();
    assert_eq!(wire.id, Id::try_from("NJ7P-7").unwrap());
    assert!(wire.c_or_h);
    assert_eq!(wire.reserved, 3);
    assert!(!ext);
}

/// A decoded SSID is the number in bits 1–4 of the SSID byte.
#[test]
fn a_lowercase_subfield_decodes_folded_to_uppercase() {
    let mut bytes = [0u8; 7];
    for (slot, ch) in bytes.iter_mut().zip(b"n7Lem ") {
        *slot = ch << 1;
    }
    bytes[6] = 0x60;
    let (wire, _) = WireId::decode(bytes).unwrap();
    assert_eq!(wire.id, Id::try_from("N7LEM-0").unwrap());
}

#[test]
fn a_lowercase_subfield_with_stray_low_bits_encodes_back_uppercase_with_them_clear() {
    let (wire, extension) = WireId::decode([0xDD, 0x6F, 0x98, 0xCB, 0xDA, 0x41, 0xE3]).unwrap();
    assert_eq!(
        wire.encode(extension),
        [0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0xE3]
    );
}

#[test]
fn a_decoded_ssid_is_the_number_in_bits_one_to_four() {
    let (wire, _) = WireId::decode(DST7_BYTES).unwrap();
    assert_eq!(u8::from(wire.id.ssid()), 7);
}

#[test]
fn wireid_encode_destination() {
    let wire = WireId::new(Id::try_from("NJ7P-0").unwrap(), true);
    assert_eq!(wire.encode(false), DST_BYTES);
}

#[test]
fn wireid_encode_source() {
    let wire = WireId::new(Id::try_from("N7LEM-0").unwrap(), false);
    assert_eq!(wire.encode(true), SRC_BYTES);
}

#[test]
fn wireid_roundtrip_destination() {
    let (wire, ext) = WireId::decode(DST_BYTES).unwrap();
    assert_eq!(wire.encode(ext), DST_BYTES);
}

#[test]
fn wireid_roundtrip_source() {
    let (wire, ext) = WireId::decode(SRC_BYTES).unwrap();
    assert_eq!(wire.encode(ext), SRC_BYTES);
}

#[test]
fn wireid_roundtrip_ssid7() {
    let (wire, ext) = WireId::decode(DST7_BYTES).unwrap();
    assert_eq!(wire.encode(ext), DST7_BYTES);
}

#[test]
fn wireid_encode_c_or_h_set() {
    let wire = WireId::new(Id::try_from("NJ7P-0").unwrap(), true);
    assert_eq!(wire.encode(false)[6], 0xE0);
}

#[test]
fn wireid_encode_c_or_h_clear() {
    let wire = WireId::new(Id::try_from("NJ7P-0").unwrap(), false);
    // bit 7 clear: 0x00 | reserved 0x60 | SSID 0x00 | ext 0x00 = 0x60
    assert_eq!(wire.encode(false)[6], 0x60);
}

// --- SsidByte bitfield layout ---

#[test]
fn ssid_byte_decode_layout() {
    // 0xE0 = 0b1110_0000 → C/H=1, reserved=11, SSID=0, extension=0
    let sb = SsidByte::from_bits(0xE0);
    assert!(sb.c_or_h());
    assert_eq!(sb.reserved(), 3);
    assert_eq!(sb.ssid(), 0);
    assert!(!sb.extension());
}

#[test]
fn ssid_byte_full_roundtrip() {
    // C/H=1, reserved=11, SSID=7, extension=1
    // = 0x80 | 0x60 | (7<<1) | 1 = 0x80 | 0x60 | 0x0E | 0x01 = 0xEF
    let sb = SsidByte::new()
        .with_c_or_h(true)
        .with_reserved(3)
        .with_ssid(7)
        .with_extension(true);
    assert_eq!(sb.into_bits(), 0xEF);
}

#[test]
fn ssid_byte_holds_fifteen_and_leaves_the_other_bits_alone() {
    // SSID 15 sets every bit the SSID field covers, so it is what
    // shows the field is bits 1 to 4 and nothing else: 15 << 1 is
    // 0x1E, the mask itself.
    let sb = SsidByte::new().with_ssid(15);
    assert_eq!(sb.into_bits(), 0x1E);
    assert!(!sb.c_or_h());
    assert_eq!(sb.reserved(), 0);
    assert!(!sb.extension());

    // And every bit set is SSID 15 with the rest read off it.
    let sb = SsidByte::from_bits(0xFF);
    assert_eq!(sb.ssid(), 15);
    assert!(sb.c_or_h());
    assert_eq!(sb.reserved(), 3);
    assert!(sb.extension());

    // The neighboring bits are not the SSID.
    assert_eq!(SsidByte::from_bits(0xE1).ssid(), 0);
}

#[test]
fn wireid_roundtrip_ssid15() {
    // The highest SSID an AX.25 station may have, which is the
    // only one that rides in all four bits.
    let wire = WireId::new(Id::try_from("NJ7P-15").unwrap(), true);
    let bytes = wire.encode(true);
    assert_eq!(bytes[6], 0x80 | 0x60 | 0x1E | 0x01);
    let (back, ext) = WireId::decode(bytes).unwrap();
    assert!(ext);
    assert_eq!(back.encode(true), bytes);
    assert_eq!(back.id.to_string(), "NJ7P-15");
    assert_eq!(back.id.ssid(), Ssid::S15);
}

#[test]
fn ssid_byte_extension_only() {
    // Just extension bit set: 0x01
    let sb = SsidByte::from_bits(0x01);
    assert!(!sb.c_or_h());
    assert_eq!(sb.reserved(), 0);
    assert_eq!(sb.ssid(), 0);
    assert!(sb.extension());
}

// --- bit_field shifted ASCII ---

#[test]
fn shifted_ascii_extract() {
    // 'N' = 0x4E, shifted = 0x4E << 1 = 0x9C
    let wire_byte: u8 = 0x9C;
    let ascii = CharByte::from_bits(wire_byte).ascii();
    assert_eq!(ascii, b'N');
}

#[test]
fn shifted_ascii_insert() {
    let wire_byte = CharByte::new().with_ascii(b'N').into_bits();
    assert_eq!(wire_byte, 0x9C);
}

// --- the parsers say where and why ---

#[test]
fn a_subfield_is_read_where_it_lies_and_names_a_bad_byte_by_its_place_in_the_subfield() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&DST_BYTES);
    bytes.extend_from_slice(&SRC_BYTES);
    bytes[7 + 3] = 0x01;
    let mut input = Input::new(bytes.as_slice());
    let (dst, extension) = WireId::parser::<DecodeError>(&mut input).unwrap();
    assert_eq!((dst.id, extension), (Id::try_from("NJ7P").unwrap(), false));
    assert_eq!(
        WireId::parser::<DecodeError>(&mut input),
        Err(DecodeError::InvalidChar {
            byte_index: 3,
            raw: 0x01
        })
    );
}

#[test]
fn a_subfield_with_a_character_after_its_padding_names_that_character() {
    let inner_space = [0x82, 0x84, 0x40, 0x86, 0x40, 0x40, 0x60];
    assert_eq!(
        WireId::decode(inner_space),
        Err(DecodeError::InvalidChar {
            byte_index: 3,
            raw: 0x86
        })
    );
}

#[test]
fn a_subfield_short_of_seven_bytes_is_too_short_and_a_blank_one_has_no_callsign() {
    assert_eq!(
        WireId::parser::<DecodeError>(&mut Input::new(&DST_BYTES[..5])),
        Err(DecodeError::TooShort)
    );
    let blank = [0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60];
    assert_eq!(
        WireId::decode(blank),
        Err(DecodeError::Callsign(callsign::Error::Empty))
    );
}

#[test]
fn a_whole_input_parse_of_a_subfield_hands_back_the_subfields_own_error() {
    use winnow::Parser;
    let parse = |bytes| {
        WireId::parser::<DecodeError>
            .parse(Input::new(bytes))
            .map_err(|e| e.into_inner())
    };
    assert_eq!(parse(&DST_BYTES[..5]), Err(DecodeError::TooShort));
    let inner_space = [0x82, 0x84, 0x40, 0x86, 0x40, 0x40, 0x60];
    assert_eq!(
        parse(&inner_space),
        Err(DecodeError::InvalidChar {
            byte_index: 3,
            raw: 0x86
        })
    );
}

#[test]
fn an_id_says_what_is_wrong_with_it() {
    for wrong in [
        "NJ7P-16",
        "NJ7P-x",
        "NJ7P-",
        "NJ7P-1x",
        "NJ7P-999",
        "NJ7P x",
        "",
        "NJ7PABC-1",
    ] {
        assert!(Id::try_from(wrong).is_err(), "{wrong:?}");
    }
    assert_eq!(Id::try_from("nj7p"), Id::try_from("NJ7P"));
    assert_eq!(Id::try_from("vk2dot-5"), Id::try_from("VK2DOT-5"));
    assert_eq!(
        Id::try_from("N7LEM0-15"),
        Ok(Id::new(Callsign::try_from("N7LEM0").unwrap(), Ssid::S15))
    );
}

mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::tests::strategy;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

        #[test]
        fn a_station_reads_back_as_it_displays(id in strategy::id()) {
            prop_assert_eq!(Id::try_from(id.to_string().as_str()), Ok(id));
        }

        #[test]
        fn any_text_is_a_station_or_is_refused(text in ".{0,16}") {
            let _ = Id::try_from(text.as_str());
        }

        #[test]
        fn a_subfield_decodes_to_what_encoded_it(
            wire in strategy::wire_id(),
            extension in any::<bool>(),
        ) {
            prop_assert_eq!(WireId::decode(wire.encode(extension)), Ok((wire, extension)));
        }

        #[test]
        fn any_seven_bytes_decode_or_are_refused(bytes in any::<[u8; 7]>()) {
            let _ = WireId::decode(bytes);
        }

        /// The low bit of each callsign octet is the address extension bit,
        /// which only the last octet of a subfield sets.  Decoding ignores
        /// it in the six callsign octets, as LinBPQ's ConvFromAX25 does
        /// (`chr >>= 1`), and folds a lowercase letter to uppercase, as a
        /// callsign is.  So a subfield that decodes encodes back to its
        /// canonical bytes: those six bits clear and every letter uppercase.
        #[test]
        fn a_heard_subfield_decodes_and_encodes_back_to_its_canonical_bytes(
            bytes in heard_subfield(),
        ) {
            let (wire, extension) = WireId::decode(bytes).unwrap();
            prop_assert_eq!(wire.encode(extension), canonical(bytes));
        }

        #[test]
        fn any_seven_bytes_that_decode_encode_back_to_their_canonical_bytes(
            bytes in any::<[u8; 7]>(),
        ) {
            if let Ok((wire, extension)) = WireId::decode(bytes) {
                prop_assert_eq!(wire.encode(extension), canonical(bytes));
            }
        }
    }

    fn heard_subfield() -> impl Strategy<Value = [u8; 7]> {
        (
            strategy::callsign(),
            any::<[bool; 6]>(),
            any::<[bool; 6]>(),
            any::<u8>(),
        )
            .prop_map(|(call, lowercase, stray, ssid_byte)| {
                let mut bytes = [ssid_byte; 7];
                for (i, octet) in bytes[..6].iter_mut().enumerate() {
                    let ch = call.as_bytes().get(i).copied().unwrap_or(b' ');
                    let ch = if lowercase[i] {
                        ch.to_ascii_lowercase()
                    } else {
                        ch
                    };
                    *octet = ch << 1 | u8::from(stray[i]);
                }
                bytes
            })
    }

    fn canonical(bytes: [u8; 7]) -> [u8; 7] {
        let mut canonical = bytes;
        for octet in &mut canonical[..6] {
            *octet = (*octet >> 1).to_ascii_uppercase() << 1;
        }
        canonical
    }
}
