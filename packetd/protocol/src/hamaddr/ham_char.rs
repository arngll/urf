//! ARNCE base-40 character set and chunk encoding.
//!
//! Each callsign character maps to an index 0–39.  Three characters
//! pack into a 16-bit chunk via `c[0]*1600 + c[1]*40 + c[2]`.
//!
//! Reference: ARNCE spec (n6drc-arnce.md), section "Base-40 Character Set".

use std::fmt;

const BASE: u16 = 40;
const BASE_SQUARED: u16 = BASE * BASE;

// ---------------------------------------------------------------------------
// HamChar
// ---------------------------------------------------------------------------

/// A single character from the ARNCE base-40 character set (index 0–39).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct HamChar(u8);

impl HamChar {
    /// Null character (padding).
    pub const NUL: Self = Self(0);

    /// Escape character (reserved for future extensions).
    pub const ESC: Self = Self(39);

    /// Decode an ASCII byte into an ARNCE character.
    pub const fn from_ascii(b: u8) -> Option<Self> {
        match b {
            0 => Some(Self::NUL),
            b'A'..=b'Z' => Some(Self(b - b'A' + 1)),
            b'a'..=b'z' => Some(Self(b - b'a' + 1)),
            b'0'..=b'9' => Some(Self(b - b'0' + 27)),
            b'/' => Some(Self(37)),
            b'-' => Some(Self(38)),
            b'^' => Some(Self::ESC),
            _ => None,
        }
    }

    /// Encode back to an ASCII byte.
    pub const fn to_ascii(self) -> u8 {
        const TABLE: &[u8] = b"\x00ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789/-^";
        TABLE[self.0 as usize]
    }

    /// The numeric index (0–39).
    pub const fn index(self) -> u8 {
        self.0
    }

    /// True if this is the null (padding) character.
    pub const fn is_nul(self) -> bool {
        self.0 == 0
    }

    /// Replace chars whose encoded values have nonzero low 3 bits with
    /// equivalents that have zero low bits.  Used by EUI-48/64 encoding
    /// to preserve the flag byte.  Returns `None` if the char cannot
    /// be replaced (value not in {NUL, '1', '2', '3', '4'}).
    pub(crate) const fn try_apply_eui_hack(self) -> Option<Self> {
        match self.0 {
            0 => Some(Self(0)),
            28 => Some(Self(8)),
            29 => Some(Self(16)),
            30 => Some(Self(24)),
            31 => Some(Self(32)),
            _ => None,
        }
    }

    /// Reverse the EUI hack substitution.
    pub(crate) const fn try_reverse_eui_hack(self) -> Option<Self> {
        match self.0 {
            0 => Some(Self(0)),
            8 => Some(Self(28)),
            16 => Some(Self(29)),
            24 => Some(Self(30)),
            32 => Some(Self(31)),
            _ => None,
        }
    }
}

impl fmt::Debug for HamChar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_nul() {
            f.write_str("NUL")
        } else {
            write!(f, "'{}'", self.to_ascii() as char)
        }
    }
}

impl fmt::Display for HamChar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_nul() {
            f.write_str("\u{2400}") // ␀
        } else {
            write!(f, "{}", self.to_ascii() as char)
        }
    }
}

// ---------------------------------------------------------------------------
// Chunk
// ---------------------------------------------------------------------------

/// Three ARNCE characters packed into a `u16`.
///
/// Encoding: `chars[0] * 1600 + chars[1] * 40 + chars[2]`.
/// Valid values: `0x0000` (all-NUL) or `0x0640..=0xF9FF`, with NUL
/// only at the end.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Chunk(pub(crate) [HamChar; 3]);

/// Error returned when a `u16` is not a valid ARNCE chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidChunk;

impl fmt::Display for InvalidChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid ARNCE chunk value")
    }
}

impl std::error::Error for InvalidChunk {}

impl Chunk {
    /// The number of significant (non-NUL) characters in this chunk.
    pub const fn len(&self) -> usize {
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
    pub const fn is_empty(&self) -> bool {
        self.0[0].is_nul()
    }

    /// Apply the EUI hack to the third character of this chunk.
    pub(crate) fn try_apply_eui_hack(self) -> Option<Self> {
        Some(Chunk([
            self.0[0],
            self.0[1],
            self.0[2].try_apply_eui_hack()?,
        ]))
    }

    /// Reverse the EUI hack on the third character.
    pub(crate) fn try_reverse_eui_hack(self) -> Option<Self> {
        Some(Chunk([
            self.0[0],
            self.0[1],
            self.0[2].try_reverse_eui_hack()?,
        ]))
    }
}

impl From<Chunk> for u16 {
    fn from(c: Chunk) -> Self {
        c.0[0].index() as u16 * BASE_SQUARED + c.0[1].index() as u16 * BASE + c.0[2].index() as u16
    }
}

impl TryFrom<u16> for Chunk {
    type Error = InvalidChunk;
    fn try_from(v: u16) -> Result<Self, Self::Error> {
        if v == 0 {
            return Ok(Chunk([HamChar::NUL; 3]));
        }
        if !(0x0640..=0xF9FF).contains(&v) {
            return Err(InvalidChunk);
        }
        let chunk = Chunk([
            HamChar((v / BASE_SQUARED) as u8),
            HamChar((v / BASE % BASE) as u8),
            HamChar((v % BASE) as u8),
        ]);
        // NUL pads the end of a chunk and nothing else: the range
        // keeps a NUL out of the first place, and this one out of the
        // middle.
        if chunk.0[1].is_nul() && !chunk.0[2].is_nul() {
            return Err(InvalidChunk);
        }
        Ok(chunk)
    }
}

impl fmt::Debug for Chunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Chunk({:?}, {:?}, {:?})",
            self.0[0], self.0[1], self.0[2]
        )
    }
}

impl fmt::Display for Chunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for c in &self.0 {
            if !c.is_nul() {
                write!(f, "{c}")?;
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            Chunk::try_from(1600).map(|c| c.len()),
            Ok(1),
            "'A' padded with two NULs"
        );
        assert_eq!(Chunk::try_from(1640 + 5).map(|c| c.len()), Ok(3), "'ABE'");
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

    // --- HamChar: EUI hack ---

    #[test]
    fn eui_hack_nul_maps_to_nul() {
        let result = HamChar::NUL.try_apply_eui_hack().unwrap();
        assert_eq!(result.index(), 0);
    }

    #[test]
    fn eui_hack_digit_1_maps_to_h() {
        // Index 28 ('1') → index 8 ('H')
        let one = HamChar::from_ascii(b'1').unwrap();
        assert_eq!(one.index(), 28);
        let result = one.try_apply_eui_hack().unwrap();
        assert_eq!(result.index(), 8);
        assert_eq!(result.to_ascii(), b'H');
    }

    #[test]
    fn eui_hack_digit_2_maps_to_p() {
        // Index 29 ('2') → index 16 ('P')
        let two = HamChar::from_ascii(b'2').unwrap();
        assert_eq!(two.index(), 29);
        let result = two.try_apply_eui_hack().unwrap();
        assert_eq!(result.index(), 16);
        assert_eq!(result.to_ascii(), b'P');
    }

    #[test]
    fn eui_hack_digit_3_maps_to_x() {
        // Index 30 ('3') → index 24 ('X')
        let three = HamChar::from_ascii(b'3').unwrap();
        assert_eq!(three.index(), 30);
        let result = three.try_apply_eui_hack().unwrap();
        assert_eq!(result.index(), 24);
        assert_eq!(result.to_ascii(), b'X');
    }

    #[test]
    fn eui_hack_digit_4_maps_to_5() {
        // Index 31 ('4') → index 32 ('5')
        let four = HamChar::from_ascii(b'4').unwrap();
        assert_eq!(four.index(), 31);
        let result = four.try_apply_eui_hack().unwrap();
        assert_eq!(result.index(), 32);
        assert_eq!(result.to_ascii(), b'5');
    }

    #[test]
    fn eui_hack_non_replaceable_returns_none() {
        let a = HamChar::from_ascii(b'A').unwrap();
        assert!(a.try_apply_eui_hack().is_none());

        let nine = HamChar::from_ascii(b'9').unwrap();
        assert!(nine.try_apply_eui_hack().is_none());
    }

    // --- HamChar: reverse EUI hack ---

    #[test]
    fn reverse_eui_hack_nul_maps_to_nul() {
        let result = HamChar::NUL.try_reverse_eui_hack().unwrap();
        assert_eq!(result.index(), 0);
    }

    #[test]
    fn reverse_eui_hack_h_maps_to_digit_1() {
        // Index 8 ('H') → index 28 ('1')
        let h = HamChar::from_ascii(b'H').unwrap();
        assert_eq!(h.index(), 8);
        let result = h.try_reverse_eui_hack().unwrap();
        assert_eq!(result.index(), 28);
        assert_eq!(result.to_ascii(), b'1');
    }

    #[test]
    fn reverse_eui_hack_p_maps_to_digit_2() {
        // Index 16 ('P') → index 29 ('2')
        let p = HamChar::from_ascii(b'P').unwrap();
        assert_eq!(p.index(), 16);
        let result = p.try_reverse_eui_hack().unwrap();
        assert_eq!(result.index(), 29);
        assert_eq!(result.to_ascii(), b'2');
    }

    #[test]
    fn reverse_eui_hack_x_maps_to_digit_3() {
        // Index 24 ('X') → index 30 ('3')
        let x = HamChar::from_ascii(b'X').unwrap();
        assert_eq!(x.index(), 24);
        let result = x.try_reverse_eui_hack().unwrap();
        assert_eq!(result.index(), 30);
        assert_eq!(result.to_ascii(), b'3');
    }

    #[test]
    fn reverse_eui_hack_5_maps_to_digit_4() {
        // Index 32 ('5') → index 31 ('4')
        let five = HamChar::from_ascii(b'5').unwrap();
        assert_eq!(five.index(), 32);
        let result = five.try_reverse_eui_hack().unwrap();
        assert_eq!(result.index(), 31);
        assert_eq!(result.to_ascii(), b'4');
    }

    #[test]
    fn reverse_eui_hack_non_replaceable_returns_none() {
        let a = HamChar::from_ascii(b'A').unwrap();
        assert!(a.try_reverse_eui_hack().is_none());

        let z = HamChar::from_ascii(b'Z').unwrap();
        assert!(z.try_reverse_eui_hack().is_none());
    }

    #[test]
    fn eui_hack_roundtrip() {
        // apply then reverse should give back the original
        for &b in &[0u8, b'1', b'2', b'3', b'4'] {
            let orig = HamChar::from_ascii(b).unwrap();
            let hacked = orig.try_apply_eui_hack().unwrap();
            let restored = hacked.try_reverse_eui_hack().unwrap();
            assert_eq!(
                restored.index(),
                orig.index(),
                "roundtrip failed for byte {b}"
            );
        }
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

    // --- Chunk: EUI hack ---

    #[test]
    fn chunk_apply_eui_hack_replaces_third_char() {
        // Chunk with third char = '1' (index 28) → should become index 8 ('H')
        let chunk = Chunk([
            HamChar::from_ascii(b'A').unwrap(),
            HamChar::from_ascii(b'B').unwrap(),
            HamChar::from_ascii(b'1').unwrap(),
        ]);
        let hacked = chunk.try_apply_eui_hack().unwrap();
        assert_eq!(hacked.0[0].to_ascii(), b'A');
        assert_eq!(hacked.0[1].to_ascii(), b'B');
        assert_eq!(hacked.0[2].to_ascii(), b'H');
    }

    #[test]
    fn chunk_apply_eui_hack_non_replaceable_returns_none() {
        let chunk = Chunk([
            HamChar::from_ascii(b'A').unwrap(),
            HamChar::from_ascii(b'B').unwrap(),
            HamChar::from_ascii(b'C').unwrap(),
        ]);
        assert!(chunk.try_apply_eui_hack().is_none());
    }

    #[test]
    fn chunk_reverse_eui_hack_restores_third_char() {
        // Chunk with third char = 'H' (index 8) → should become index 28 ('1')
        let chunk = Chunk([
            HamChar::from_ascii(b'A').unwrap(),
            HamChar::from_ascii(b'B').unwrap(),
            HamChar::from_ascii(b'H').unwrap(),
        ]);
        let restored = chunk.try_reverse_eui_hack().unwrap();
        assert_eq!(restored.0[0].to_ascii(), b'A');
        assert_eq!(restored.0[1].to_ascii(), b'B');
        assert_eq!(restored.0[2].to_ascii(), b'1');
    }

    #[test]
    fn chunk_reverse_eui_hack_non_replaceable_returns_none() {
        let chunk = Chunk([
            HamChar::from_ascii(b'A').unwrap(),
            HamChar::from_ascii(b'B').unwrap(),
            HamChar::from_ascii(b'C').unwrap(),
        ]);
        assert!(chunk.try_reverse_eui_hack().is_none());
    }

    #[test]
    fn chunk_eui_hack_roundtrip() {
        let original = Chunk([
            HamChar::from_ascii(b'K').unwrap(),
            HamChar::from_ascii(b'7').unwrap(),
            HamChar::from_ascii(b'3').unwrap(),
        ]);
        let hacked = original.try_apply_eui_hack().unwrap();
        let restored = hacked.try_reverse_eui_hack().unwrap();
        assert_eq!(restored.0[0].to_ascii(), b'K');
        assert_eq!(restored.0[1].to_ascii(), b'7');
        assert_eq!(restored.0[2].to_ascii(), b'3');
    }
}
