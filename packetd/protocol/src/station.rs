//! Station identity — callsign plus SSID.
//!
//! A station is identified by a `Callsign` and an `Ssid` (Secondary Station
//! Identifier, 0–15).  Together they form an `Id`, which is the
//! protocol-agnostic logical identity of a station.  Wire encoding (shifted
//! ASCII, space-padded bytes) belongs to `WireId` (Task 4).
//!
//! Parsing: `"CALL-N"` where N is 0–15; the `-N` suffix is optional and
//! defaults to SSID 0.  Display omits `-0`.

use std::fmt;

use crate::callsign::{self, Callsign};

// ---------------------------------------------------------------------------
// Ssid
// ---------------------------------------------------------------------------

/// Error returned when a value cannot be used as an SSID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SsidError {
    /// Value exceeded the maximum SSID of 15.
    OutOfRange(u8),
}

impl fmt::Display for SsidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfRange(v) => write!(f, "SSID {v} out of range (0–15)"),
        }
    }
}

impl std::error::Error for SsidError {}

/// An SSID (Secondary Station Identifier): a value in the range 0–15.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Ssid(pub(crate) u8);

impl TryFrom<u8> for Ssid {
    type Error = SsidError;

    fn try_from(v: u8) -> Result<Self, Self::Error> {
        if v > 15 {
            return Err(SsidError::OutOfRange(v));
        }
        Ok(Ssid(v))
    }
}

// ---------------------------------------------------------------------------
// Id
// ---------------------------------------------------------------------------

/// Error returned when a string cannot be parsed as a station `Id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// The callsign portion was invalid.
    Callsign(callsign::ParseError),
    /// The SSID portion could not be parsed as a number.
    SsidNotANumber,
    /// The SSID value was out of range.
    SsidOutOfRange(u8),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Callsign(e) => write!(f, "invalid callsign: {e}"),
            Self::SsidNotANumber => f.write_str("SSID is not a valid integer"),
            Self::SsidOutOfRange(v) => write!(f, "SSID {v} out of range (0–15)"),
        }
    }
}

impl std::error::Error for ParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Callsign(e) => Some(e),
            _ => None,
        }
    }
}

impl From<callsign::ParseError> for ParseError {
    fn from(e: callsign::ParseError) -> Self {
        Self::Callsign(e)
    }
}

/// The logical identity of an amateur radio station: callsign plus SSID.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Id {
    pub(crate) call: Callsign,
    pub(crate) ssid: Ssid,
}

impl TryFrom<&str> for Id {
    type Error = ParseError;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        let (call_str, ssid) = match s.rfind('-') {
            Some(pos) => {
                let ssid_str = &s[pos + 1..];
                let n: u8 = ssid_str.parse().map_err(|_| ParseError::SsidNotANumber)?;
                let ssid = Ssid::try_from(n)
                    .map_err(|SsidError::OutOfRange(v)| ParseError::SsidOutOfRange(v))?;
                (&s[..pos], ssid)
            }
            None => (s, Ssid(0)),
        };
        let call = Callsign::try_from(call_str)?;
        Ok(Id { call, ssid })
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.call)?;
        if self.ssid.0 != 0 {
            write!(f, "-{}", self.ssid.0)?;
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

    // --- Ssid ---

    #[test]
    fn ssid_zero_is_valid() {
        assert_eq!(Ssid::try_from(0u8), Ok(Ssid(0)));
    }

    #[test]
    fn ssid_fifteen_is_valid() {
        assert_eq!(Ssid::try_from(15u8), Ok(Ssid(15)));
    }

    #[test]
    fn ssid_sixteen_is_error() {
        assert_eq!(Ssid::try_from(16u8), Err(SsidError::OutOfRange(16)));
    }

    // --- Id parsing ---

    #[test]
    fn id_no_ssid_defaults_to_zero() {
        let id = Id::try_from("NJ7P").unwrap();
        assert_eq!(
            id,
            Id {
                call: Callsign::try_from("NJ7P").unwrap(),
                ssid: Ssid(0),
            }
        );
    }

    #[test]
    fn id_with_ssid_seven() {
        let id = Id::try_from("NJ7P-7").unwrap();
        assert_eq!(
            id,
            Id {
                call: Callsign::try_from("NJ7P").unwrap(),
                ssid: Ssid(7),
            }
        );
    }

    #[test]
    fn id_with_explicit_ssid_zero() {
        let id = Id::try_from("NJ7P-0").unwrap();
        assert_eq!(
            id,
            Id {
                call: Callsign::try_from("NJ7P").unwrap(),
                ssid: Ssid(0),
            }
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
}
