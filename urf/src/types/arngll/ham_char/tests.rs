// SPDX-License-Identifier: ISC

use super::*;

impl Chunk {
    /// The number of significant (non-NUL) characters in this chunk.
    pub const fn len(self) -> usize {
        if self.0[0].is_nul() {
            0
        } else if self.0[1].is_nul() {
            1
        } else if self.0[2].is_nul() {
            2
        } else {
            3
        }
    }

    /// True if all three characters are NUL.
    pub const fn is_empty(self) -> bool {
        self.0[0].is_nul()
    }
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_chunk_crosses_to_its_u16_and_back(value in 0x0640u16..=0xF9FF) {
            if let Ok(chunk) = Chunk::try_from(value) {
                prop_assert_eq!(u16::from(chunk), value);
                prop_assert_eq!(Chunk::try_from(u16::from(chunk)), Ok(chunk));
            }
        }

        #[test]
        fn any_u16_is_a_chunk_or_is_refused(value in any::<u16>()) {
            if let Ok(chunk) = Chunk::try_from(value) {
                prop_assert_eq!(u16::from(chunk), value);
            }
        }
    }
}

// --- HamChar: character set mapping ---

#[test]
fn nul_index_zero() {
    assert_eq!(HamChar::NUL.index(), 0);
    assert_eq!(HamChar::from_ascii(0), Some(HamChar::NUL));
}

#[test]
fn letters_a_through_z() {
    for (i, ch) in (b'A'..=b'Z').enumerate() {
        let hc = HamChar::from_ascii(ch).unwrap();
        assert_eq!(hc.index(), (i + 1) as u8, "char {}", ch as char);
        assert_eq!(hc.to_ascii(), ch);
    }
}

#[test]
fn lowercase_maps_to_uppercase() {
    for ch in b'a'..=b'z' {
        let hc = HamChar::from_ascii(ch).unwrap();
        assert_eq!(hc.to_ascii(), ch.to_ascii_uppercase());
    }
}

#[test]
fn digits_0_through_9() {
    for (i, ch) in (b'0'..=b'9').enumerate() {
        let hc = HamChar::from_ascii(ch).unwrap();
        assert_eq!(hc.index(), (i + 27) as u8, "digit {}", ch as char);
        assert_eq!(hc.to_ascii(), ch);
    }
}

#[test]
fn special_chars() {
    assert_eq!(HamChar::from_ascii(b'/').unwrap().index(), 37);
    assert_eq!(HamChar::from_ascii(b'-').unwrap().index(), 38);
    assert_eq!(HamChar::from_ascii(b'^').unwrap().index(), 39);
    assert_eq!(HamChar::ESC.index(), 39);
}

#[test]
fn invalid_chars_rejected() {
    assert!(HamChar::from_ascii(b'?').is_none());
    assert!(HamChar::from_ascii(b' ').is_none());
    assert!(HamChar::from_ascii(b'!').is_none());
    assert!(HamChar::from_ascii(b'.').is_none());
}

#[test]
fn roundtrip_all_valid() {
    let valid = b"\x00ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789/-^";
    for &b in valid.iter() {
        let hc = HamChar::from_ascii(b).unwrap();
        assert_eq!(hc.to_ascii(), if b == 0 { 0 } else { b }, "byte 0x{b:02X}");
    }
}

// --- Chunk: base-40 encoding ---

// Spec vector: N6D → 14*1600 + 33*40 + 4 = 23724 = 0x5CAC
#[test]
fn chunk_encode_n6d() {
    let chunk = Chunk([
        HamChar::from_ascii(b'N').unwrap(),
        HamChar::from_ascii(b'6').unwrap(),
        HamChar::from_ascii(b'D').unwrap(),
    ]);
    assert_eq!(u16::from(chunk), 0x5CAC);
}

// Spec vector: RC_ → 18*1600 + 3*40 + 0 = 28920 = 0x70F8
#[test]
fn chunk_encode_rc_nul() {
    let chunk = Chunk([
        HamChar::from_ascii(b'R').unwrap(),
        HamChar::from_ascii(b'C').unwrap(),
        HamChar::NUL,
    ]);
    assert_eq!(u16::from(chunk), 0x70F8);
}

#[test]
fn a_nul_with_a_character_after_it_is_no_chunk() {
    // NUL pads the end of a chunk and nothing else: 1605 would be
    // ['A', NUL, 'E'], one character long by len(), two by
    // Display, and a station by HamAddr::parse (ukza-1nl.12).
    assert_eq!(Chunk::try_from(1605), Err(InvalidChunk));
    assert_eq!(Chunk::try_from(1600).map(Chunk::len), Ok(1), "'A' padded with two NULs");
    assert_eq!(Chunk::try_from(1640 + 5).map(Chunk::len), Ok(3), "'ABE'");
}

// All-NUL chunk → 0x0000.
#[test]
fn chunk_encode_all_nul() {
    let chunk = Chunk([HamChar::NUL; 3]);
    assert_eq!(u16::from(chunk), 0x0000);
}

// Roundtrip: u16 → Chunk → u16.
#[test]
fn chunk_roundtrip_n6d() {
    let chunk = Chunk::try_from(0x5CAC).unwrap();
    assert_eq!(u16::from(chunk), 0x5CAC);
    assert_eq!(chunk.0[0].to_ascii(), b'N');
    assert_eq!(chunk.0[1].to_ascii(), b'6');
    assert_eq!(chunk.0[2].to_ascii(), b'D');
}

#[test]
fn chunk_roundtrip_rc_nul() {
    let chunk = Chunk::try_from(0x70F8).unwrap();
    assert_eq!(u16::from(chunk), 0x70F8);
    assert_eq!(chunk.0[0].to_ascii(), b'R');
    assert_eq!(chunk.0[1].to_ascii(), b'C');
    assert!(chunk.0[2].is_nul());
}

#[test]
fn chunk_roundtrip_zero() {
    let chunk = Chunk::try_from(0x0000).unwrap();
    assert!(chunk.is_empty());
}

#[test]
fn chunk_invalid_values() {
    // Values 0x0001..0x063F are invalid.
    assert!(Chunk::try_from(0x0001).is_err());
    assert!(Chunk::try_from(0x063F).is_err());
    // Values above 0xF9FF are invalid.
    assert!(Chunk::try_from(0xFA00).is_err());
    assert!(Chunk::try_from(0xFFFF).is_err());
}

#[test]
fn chunk_len() {
    let full = Chunk::try_from(0x5CAC).unwrap(); // N6D
    assert_eq!(full.len(), 3);

    let two = Chunk::try_from(0x70F8).unwrap(); // RC_
    assert_eq!(two.len(), 2);

    let empty = Chunk::try_from(0x0000).unwrap();
    assert_eq!(empty.len(), 0);
}

// Spec vector: D9K → 4*1600 + 36*40 + 11 = 7851 = 0x1EAB
#[test]
fn chunk_encode_d9k() {
    let chunk = Chunk([
        HamChar::from_ascii(b'D').unwrap(),
        HamChar::from_ascii(b'9').unwrap(),
        HamChar::from_ascii(b'K').unwrap(),
    ]);
    assert_eq!(u16::from(chunk), 0x1EAB);
}

// --- HamChar: Debug and Display ---

#[test]
fn debug_nul_shows_nul() {
    assert_eq!(format!("{:?}", HamChar::NUL), "NUL");
}

#[test]
fn debug_letter_shows_quoted_char() {
    let a = HamChar::from_ascii(b'A').unwrap();
    assert_eq!(format!("{:?}", a), "'A'");

    let z = HamChar::from_ascii(b'Z').unwrap();
    assert_eq!(format!("{:?}", z), "'Z'");
}

#[test]
fn debug_digit_shows_quoted_char() {
    let zero = HamChar::from_ascii(b'0').unwrap();
    assert_eq!(format!("{:?}", zero), "'0'");
}

#[test]
fn display_nul_shows_unicode_symbol() {
    assert_eq!(format!("{}", HamChar::NUL), "\u{2400}");
}

#[test]
fn display_letter_shows_ascii() {
    let k = HamChar::from_ascii(b'K').unwrap();
    assert_eq!(format!("{}", k), "K");
}

#[test]
fn display_special_shows_ascii() {
    let slash = HamChar::from_ascii(b'/').unwrap();
    assert_eq!(format!("{}", slash), "/");

    let dash = HamChar::from_ascii(b'-').unwrap();
    assert_eq!(format!("{}", dash), "-");
}

// --- InvalidChunk: Display ---

#[test]
fn invalid_chunk_display() {
    assert_eq!(format!("{}", InvalidChunk), "invalid ARNCE chunk value");
}

#[test]
fn invalid_chunk_is_error_trait() {
    let err: &dyn std::error::Error = &InvalidChunk;
    assert_eq!(err.to_string(), "invalid ARNCE chunk value");
}

// --- Chunk: len = 1 ---

#[test]
fn chunk_len_one() {
    // A single char followed by two NULs: A__ → 1*1600 + 0 + 0 = 1600 = 0x0640
    let chunk = Chunk::try_from(0x0640).unwrap();
    assert_eq!(chunk.len(), 1);
    assert_eq!(chunk.0[0].to_ascii(), b'A');
    assert!(chunk.0[1].is_nul());
    assert!(chunk.0[2].is_nul());
}

#[test]
fn chunk_display_renders_characters_without_nul_padding() {
    for (encoded, expected) in
        [(0x5CAC, "N6D"), (0x70F8, "RC"), (0x0640, "A"), (0x0000, ""), (0xED57, "/-^")]
    {
        let chunk = Chunk::try_from(encoded).unwrap();
        assert_eq!(format!("{chunk}"), expected, "chunk {encoded:04X}");
    }
}

#[test]
fn chunk_debug_identifies_each_character_and_nul_padding() {
    for (encoded, expected) in [
        (0x5CAC, "Chunk('N', '6', 'D')"),
        (0x70F8, "Chunk('R', 'C', NUL)"),
        (0x0640, "Chunk('A', NUL, NUL)"),
        (0x0000, "Chunk(NUL, NUL, NUL)"),
        (0xED57, "Chunk('/', '-', '^')"),
    ] {
        let chunk = Chunk::try_from(encoded).unwrap();
        assert_eq!(format!("{chunk:?}"), expected, "chunk {encoded:04X}");
    }
}
