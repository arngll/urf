//! EUI-48 and EUI-64 MAC address types with ARNCE conversion.
//!
//! HamAddr addresses convert to/from EUI-48 (6 bytes) and EUI-64 (8 bytes)
//! via an 8-bit right rotation and a 3-bit flag (`010`) in the first byte.
//! Short callsigns (≤9 chars) use EUI-48; longer ones (≤12 chars) use
//! EUI-64 directly.  EUI-48 extends to EUI-64 via FF:FE insertion.
//!
//! Reference: ARNCE spec (n6drc-arnce.md), "EUI-48 and EUI-64 Encoding".

use std::fmt;

use super::ham_addr::HamAddr;

// ---------------------------------------------------------------------------
// Eui48
// ---------------------------------------------------------------------------

/// An EUI-48 (MAC-48) address: 6 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Eui48(pub(crate) [u8; 6]);

impl Eui48 {
    pub const EMPTY: Self = Self([0; 6]);
    pub const BROADCAST: Self = Self([0xFF; 6]);

    pub const fn new(bytes: [u8; 6]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 6] {
        &self.0
    }
}

impl fmt::Display for Eui48 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            b[0], b[1], b[2], b[3], b[4], b[5]
        )
    }
}

impl fmt::Debug for Eui48 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Eui48({self})")
    }
}

// ---------------------------------------------------------------------------
// Eui64
// ---------------------------------------------------------------------------

/// An EUI-64 address: 8 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Eui64(pub(crate) [u8; 8]);

impl Eui64 {
    pub const EMPTY: Self = Self([0; 8]);
    pub const BROADCAST: Self = Self([0xFF; 8]);

    pub const fn new(bytes: [u8; 8]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 8] {
        &self.0
    }

    /// Extract an EUI-48 if this EUI-64 was created by FF:FE insertion.
    pub fn try_to_eui48(self) -> Option<Eui48> {
        if self.0[3] == 0xFF && self.0[4] == 0xFE {
            let mut bytes = [0u8; 6];
            bytes[..3].copy_from_slice(&self.0[..3]);
            bytes[3..6].copy_from_slice(&self.0[5..8]);
            Some(Eui48(bytes))
        } else {
            None
        }
    }
}

impl fmt::Display for Eui64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = &self.0;
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]
        )
    }
}

impl fmt::Debug for Eui64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Eui64({self})")
    }
}

/// EUI-48 → EUI-64 by inserting FF:FE between bytes 3 and 4 (RFC 4291).
impl From<Eui48> for Eui64 {
    fn from(e: Eui48) -> Self {
        let mut bytes = [0u8; 8];
        bytes[..3].copy_from_slice(&e.0[..3]);
        bytes[3] = 0xFF;
        bytes[4] = 0xFE;
        bytes[5..].copy_from_slice(&e.0[3..]);
        Self(bytes)
    }
}

// ---------------------------------------------------------------------------
// EUI flag byte
// ---------------------------------------------------------------------------

/// The 3-bit flag pattern set in the first byte after rotation.
const EUI_FLAG: u8 = 0b010;
const EUI_FLAG_MASK: u8 = 0b111;

fn set_flag(byte: u8) -> u8 {
    (byte & !EUI_FLAG_MASK) | EUI_FLAG
}

fn has_flag(byte: u8) -> bool {
    byte & EUI_FLAG_MASK == EUI_FLAG
}

fn clear_flag(byte: u8) -> u8 {
    byte & !EUI_FLAG_MASK
}

// ---------------------------------------------------------------------------
// Conversion error
// ---------------------------------------------------------------------------

/// Error returned when an EUI address cannot be converted to/from a HamAddr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionError;

impl fmt::Display for ConversionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EUI/HamAddr conversion failed")
    }
}

impl std::error::Error for ConversionError {}

// ---------------------------------------------------------------------------
// HamAddr → Eui48
// ---------------------------------------------------------------------------

impl TryFrom<HamAddr> for Eui48 {
    type Error = ConversionError;
    fn try_from(addr: HamAddr) -> Result<Self, Self::Error> {
        if addr.is_empty() {
            return Ok(Eui48::EMPTY);
        }

        let addr = addr.apply_eui48_hack().ok_or(ConversionError)?;

        let mut bytes = [0u8; 6];
        bytes.copy_from_slice(&addr.octets()[..6]);
        bytes.rotate_right(1);
        bytes[0] = set_flag(bytes[0]);
        Ok(Eui48(bytes))
    }
}

// ---------------------------------------------------------------------------
// HamAddr → Eui64
// ---------------------------------------------------------------------------

impl TryFrom<HamAddr> for Eui64 {
    type Error = ConversionError;
    fn try_from(addr: HamAddr) -> Result<Self, Self::Error> {
        if addr.is_empty() {
            return Ok(Eui64::EMPTY);
        }

        // Try EUI-48 first; extend via FF:FE if it works.
        if let Ok(eui48) = Eui48::try_from(addr) {
            return Ok(Eui64::from(eui48));
        }

        let addr = addr.apply_eui64_hack().ok_or(ConversionError)?;

        let mut bytes = addr.octets();
        bytes.rotate_right(1);
        bytes[0] = set_flag(bytes[0]);
        Ok(Eui64(bytes))
    }
}

// ---------------------------------------------------------------------------
// Eui48 → HamAddr
// ---------------------------------------------------------------------------

impl TryFrom<Eui48> for HamAddr {
    type Error = ConversionError;
    fn try_from(eui: Eui48) -> Result<Self, Self::Error> {
        if eui == Eui48::EMPTY {
            return Ok(HamAddr::EMPTY);
        }
        if !has_flag(eui.0[0]) {
            return Err(ConversionError);
        }

        let mut bytes = eui.0;
        bytes[0] = clear_flag(bytes[0]);
        bytes.rotate_left(1);

        let addr = HamAddr::try_from_bytes(&bytes).map_err(|_| ConversionError)?;
        addr.reverse_eui48_hack().ok_or(ConversionError)
    }
}

// ---------------------------------------------------------------------------
// Eui64 → HamAddr
// ---------------------------------------------------------------------------

impl TryFrom<Eui64> for HamAddr {
    type Error = ConversionError;
    fn try_from(eui: Eui64) -> Result<Self, Self::Error> {
        if eui == Eui64::EMPTY {
            return Ok(HamAddr::EMPTY);
        }

        // If it has FF:FE padding, extract EUI-48 and convert that.
        if let Some(eui48) = eui.try_to_eui48() {
            return HamAddr::try_from(eui48);
        }

        if !has_flag(eui.0[0]) {
            return Err(ConversionError);
        }

        let mut bytes = eui.0;
        bytes[0] = clear_flag(bytes[0]);
        bytes.rotate_left(1);

        let addr = HamAddr::try_from_bytes(&bytes).map_err(|_| ConversionError)?;
        addr.reverse_eui64_hack().ok_or(ConversionError)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    fn addr(s: &str) -> HamAddr {
        HamAddr::try_from_callsign(s).unwrap()
    }

    // --- Eui48 ↔ Eui64 ---

    #[test]
    fn eui48_to_eui64_fffe() {
        let e48 = Eui48::new([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
        let e64 = Eui64::from(e48);
        assert_eq!(e64.0, [0x02, 0x5C, 0xAC, 0xFF, 0xFE, 0x70, 0xF8, 0x00]);
    }

    #[test]
    fn eui64_try_to_eui48_with_fffe() {
        let e64 = Eui64::new([0x02, 0x5C, 0xAC, 0xFF, 0xFE, 0x70, 0xF8, 0x00]);
        let e48 = e64.try_to_eui48().unwrap();
        assert_eq!(e48.0, [0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    }

    #[test]
    fn eui64_try_to_eui48_without_fffe() {
        let e64 = Eui64::new([0x02, 0x46, 0x71, 0x6C, 0xA0, 0xF3, 0x44, 0x00]);
        assert!(e64.try_to_eui48().is_none());
    }

    // --- HamAddr → Eui48 (spec vectors) ---

    // N6DRC → EUI-48 02:5C:AC:70:F8:00
    #[test]
    fn hamaddr_to_eui48_n6drc() {
        let eui = Eui48::try_from(addr("N6DRC")).unwrap();
        assert_eq!(eui.0, [0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
    }

    // KJ6QOH/P → EUI-48 C2:46:71:6C:A0:E9
    #[test]
    fn hamaddr_to_eui48_kj6qoh_p() {
        let eui = Eui48::try_from(addr("KJ6QOH/P")).unwrap();
        assert_eq!(eui.0, [0xC2, 0x46, 0x71, 0x6C, 0xA0, 0xE9]);
    }

    // --- HamAddr → Eui64 (spec vectors) ---

    // N6DRC → EUI-64 02:5C:AC:FF:FE:70:F8:00 (via EUI-48 + FF:FE)
    #[test]
    fn hamaddr_to_eui64_n6drc() {
        let eui = Eui64::try_from(addr("N6DRC")).unwrap();
        assert_eq!(eui.0, [0x02, 0x5C, 0xAC, 0xFF, 0xFE, 0x70, 0xF8, 0x00]);
    }

    // KJ6QOH-99 → EUI-64 02:46:71:6C:A0:F3:44:00 (direct, no EUI-48)
    #[test]
    fn hamaddr_to_eui64_kj6qoh_99() {
        let eui = Eui64::try_from(addr("KJ6QOH-99")).unwrap();
        assert_eq!(eui.0, [0x02, 0x46, 0x71, 0x6C, 0xA0, 0xF3, 0x44, 0x00]);
    }

    // --- Roundtrip: HamAddr → Eui48 → HamAddr ---

    #[test]
    fn roundtrip_eui48_n6drc() {
        let orig = addr("N6DRC");
        let eui = Eui48::try_from(orig).unwrap();
        let back = HamAddr::try_from(eui).unwrap();
        assert_eq!(back, orig);
    }

    #[test]
    fn roundtrip_eui48_kj6qoh_p() {
        let orig = addr("KJ6QOH/P");
        let eui = Eui48::try_from(orig).unwrap();
        let back = HamAddr::try_from(eui).unwrap();
        assert_eq!(back, orig);
    }

    // --- Roundtrip: HamAddr → Eui64 → HamAddr ---

    #[test]
    fn roundtrip_eui64_n6drc() {
        let orig = addr("N6DRC");
        let eui = Eui64::try_from(orig).unwrap();
        let back = HamAddr::try_from(eui).unwrap();
        assert_eq!(back, orig);
    }

    #[test]
    fn roundtrip_eui64_kj6qoh_99() {
        let orig = addr("KJ6QOH-99");
        let eui = Eui64::try_from(orig).unwrap();
        let back = HamAddr::try_from(eui).unwrap();
        assert_eq!(back, orig);
    }

    // --- Display ---

    #[test]
    fn display_eui48() {
        let eui = Eui48::new([0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00]);
        assert_eq!(eui.to_string(), "02:5c:ac:70:f8:00");
    }

    #[test]
    fn display_eui64() {
        let eui = Eui64::new([0x02, 0x5C, 0xAC, 0xFF, 0xFE, 0x70, 0xF8, 0x00]);
        assert_eq!(eui.to_string(), "02:5c:ac:ff:fe:70:f8:00");
    }

    // --- Empty roundtrip ---

    #[test]
    fn empty_roundtrip_eui48() {
        let eui = Eui48::try_from(HamAddr::EMPTY).unwrap();
        assert_eq!(eui, Eui48::EMPTY);
        let back = HamAddr::try_from(eui).unwrap();
        assert_eq!(back, HamAddr::EMPTY);
    }

    #[test]
    fn empty_roundtrip_eui64() {
        let eui = Eui64::try_from(HamAddr::EMPTY).unwrap();
        assert_eq!(eui, Eui64::EMPTY);
        let back = HamAddr::try_from(eui).unwrap();
        assert_eq!(back, HamAddr::EMPTY);
    }
}
