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
pub(crate) struct HamChar(u8);

impl HamChar {
    /// Null character (padding).
    pub(crate) const NUL: Self = Self(0);

    /// Escape character (reserved for future extensions).
    pub(crate) const ESC: Self = Self(39);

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
pub(crate) struct Chunk(pub(crate) [HamChar; 3]);

/// Error returned when a `u16` is not a valid ARNCE chunk.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid ARNCE chunk value")]
pub(crate) struct InvalidChunk;

impl Chunk {
    /// The number of significant (non-NUL) characters in this chunk.
    #[cfg(test)]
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
    #[cfg(test)]
    pub const fn is_empty(self) -> bool {
        self.0[0].is_nul()
    }
}

impl From<Chunk> for u16 {
    fn from(c: Chunk) -> Self {
        u16::from(c.0[0].index()) * BASE_SQUARED
            + u16::from(c.0[1].index()) * BASE
            + u16::from(c.0[2].index())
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
mod tests;
