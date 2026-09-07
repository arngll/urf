//! ROSE address: 10-digit BCD (5 bytes).
//!
//! Format: DNIC (4 digits) + node address (6 digits).
//! Each byte holds two BCD digits (high nibble first).
//! Display as "DDDD-NNNNNN" (e.g., "2080-931214").

use std::fmt;

/// A ROSE network address: 10-digit BCD in 5 bytes.
///
/// First 4 digits are the DNIC (Data Network Identification Code),
/// remaining 6 digits are the node address within that network.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct RoseAddress(pub [u8; 5]);

/// Error parsing a ROSE address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// Input is not exactly 10 decimal digits.
    BadLength(usize),
    /// Non-digit character encountered.
    BadDigit(char),
    /// A BCD nibble off the wire above nine.
    BadNibble(u8),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadLength(n) => write!(f, "ROSE address must be 10 digits, got {n}"),
            Self::BadDigit(c) => write!(f, "ROSE address contains non-digit: '{c}'"),
            Self::BadNibble(n) => write!(f, "ROSE address BCD nibble {n:#X} is not a digit"),
        }
    }
}

impl std::error::Error for ParseError {}

impl RoseAddress {
    /// The null address (all zeros).
    pub const NULL: Self = Self([0; 5]);

    /// Parse from a 10-character decimal string (with optional hyphen
    /// after the 4th digit for readability).
    pub fn parse_str(s: &str) -> Result<Self, ParseError> {
        // Strip optional hyphen between DNIC and node address.
        let digits: String = s.chars().filter(|c| *c != '-').collect();
        if digits.len() != 10 {
            return Err(ParseError::BadLength(digits.len()));
        }
        let mut bytes = [0u8; 5];
        for (i, chunk) in digits.as_bytes().chunks(2).enumerate() {
            let hi = bcd_digit(chunk[0] as char)?;
            let lo = bcd_digit(chunk[1] as char)?;
            bytes[i] = (hi << 4) | lo;
        }
        Ok(Self(bytes))
    }

    /// The ten digits, with nothing between DNIC and node address:
    /// the form the session interface uses.
    pub fn digits(&self) -> String {
        self.0
            .iter()
            .map(|b| format!("{}{}", b >> 4, b & 0x0F))
            .collect()
    }

    /// The five BCD bytes off the wire, every nibble a digit.
    pub fn from_bytes(bytes: [u8; 5]) -> Result<Self, ParseError> {
        for byte in bytes {
            for nibble in [byte >> 4, byte & 0x0F] {
                if nibble > 9 {
                    return Err(ParseError::BadNibble(nibble));
                }
            }
        }
        Ok(Self(bytes))
    }

    /// The raw 5-byte BCD representation.
    pub fn as_bytes(&self) -> &[u8; 5] {
        &self.0
    }

    /// The 4-digit DNIC (Data Network Identification Code).
    pub fn dnic(&self) -> u16 {
        let d0 = (self.0[0] >> 4) as u16;
        let d1 = (self.0[0] & 0x0F) as u16;
        let d2 = (self.0[1] >> 4) as u16;
        let d3 = (self.0[1] & 0x0F) as u16;
        d0 * 1000 + d1 * 100 + d2 * 10 + d3
    }
}

fn bcd_digit(c: char) -> Result<u8, ParseError> {
    match c {
        '0'..='9' => Ok(c as u8 - b'0'),
        _ => Err(ParseError::BadDigit(c)),
    }
}

impl fmt::Display for RoseAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, &byte) in self.0.iter().enumerate() {
            if i == 2 {
                // Hyphen after DNIC (4 digits = 2 bytes).
                f.write_str("-")?;
            }
            write!(f, "{}{}", byte >> 4, byte & 0x0F)?;
        }
        Ok(())
    }
}

impl fmt::Debug for RoseAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RoseAddress({self})")
    }
}

impl TryFrom<&str> for RoseAddress {
    type Error = ParseError;
    fn try_from(s: &str) -> Result<Self, Self::Error> {
        Self::parse_str(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_10_digits() {
        let addr = RoseAddress::parse_str("2080931214").unwrap();
        assert_eq!(addr.0, [0x20, 0x80, 0x93, 0x12, 0x14]);
    }

    #[test]
    fn parse_with_hyphen() {
        let addr = RoseAddress::parse_str("2080-931214").unwrap();
        assert_eq!(addr.0, [0x20, 0x80, 0x93, 0x12, 0x14]);
    }

    #[test]
    fn display() {
        let addr = RoseAddress([0x20, 0x80, 0x93, 0x12, 0x14]);
        assert_eq!(addr.to_string(), "2080-931214");
    }

    #[test]
    fn roundtrip() {
        let original = "2080-931214";
        let addr = RoseAddress::parse_str(original).unwrap();
        assert_eq!(addr.to_string(), original);
    }

    #[test]
    fn dnic() {
        let addr = RoseAddress::parse_str("2080-931214").unwrap();
        assert_eq!(addr.dnic(), 2080);
    }

    #[test]
    fn null_address() {
        assert_eq!(RoseAddress::NULL.to_string(), "0000-000000");
        assert_eq!(RoseAddress::NULL.dnic(), 0);
    }

    #[test]
    fn bad_length() {
        assert_eq!(RoseAddress::parse_str("123"), Err(ParseError::BadLength(3)));
    }

    #[test]
    fn bad_digit() {
        assert_eq!(
            RoseAddress::parse_str("208093121X"),
            Err(ParseError::BadDigit('X'))
        );
    }

    #[test]
    fn all_nines() {
        let addr = RoseAddress::parse_str("9999-999999").unwrap();
        assert_eq!(addr.0, [0x99, 0x99, 0x99, 0x99, 0x99]);
        assert_eq!(addr.dnic(), 9999);
    }

    #[test]
    fn try_from_str() {
        let addr = RoseAddress::try_from("2080-931214").unwrap();
        assert_eq!(addr.dnic(), 2080);
    }

    #[test]
    fn equality() {
        let a = RoseAddress::parse_str("2080-931214").unwrap();
        let b = RoseAddress::from_bytes([0x20, 0x80, 0x93, 0x12, 0x14]).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn a_nibble_above_nine_is_not_a_digit() {
        assert_eq!(
            RoseAddress::from_bytes([0x20, 0x8A, 0x93, 0x12, 0x14]),
            Err(ParseError::BadNibble(0xA))
        );
        assert_eq!(
            RoseAddress::from_bytes([0xF0, 0x80, 0x93, 0x12, 0x14]),
            Err(ParseError::BadNibble(0xF))
        );
    }
}
