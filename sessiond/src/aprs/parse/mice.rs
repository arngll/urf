// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! MIC-E position decoding.
//!
//! MIC-E encodes latitude in the AX.25 destination address and
//! longitude/course/speed in the first bytes of the information field.

use crate::aprs::error::Error;
use crate::aprs::types::{CourseSpeed, Position, Symbol};

/// Result from MIC-E decoding.
#[derive(Debug, Clone)]
pub struct MicEResult {
    pub pos: Position,
    pub symbol: Symbol,
    pub course_speed: CourseSpeed,
    pub status: String,
    /// Altitude in feet, extracted from `/A=XXXXXX` in the comment field.
    pub altitude: Option<f64>,
}

/// Decode MIC-E position from destination callsign and payload.
///
/// `dst` is the raw 6-character destination callsign (without SSID).
/// `payload` is the information field after the data type indicator (`` ` `` or `'`).
///
/// Returns (position, symbol, course_speed, status_text).
pub fn decode_mic_e(
    dst: &[u8],
    payload: &[u8],
) -> Result<(Position, Symbol, CourseSpeed, String), Error> {
    if dst.len() < 6 {
        return Err(Error::TooShort("MIC-E dst"));
    }
    if payload.len() < 8 {
        return Err(Error::TooShort("MIC-E payload"));
    }

    // Decode latitude from destination address
    let mut lat_digits = [0u8; 6];
    let mut north = true;
    let mut lon_offset = 0i16;
    let mut _msg_bits = [false; 3];

    for i in 0..6 {
        let ch = dst[i];
        let (digit, msg, ns_or_lonofs) = decode_dest_char(ch, i)?;
        lat_digits[i] = digit;

        match i {
            0..=2 => _msg_bits[i] = msg,
            3 => {
                // N/S: true = north (char in A-K or 0-9 custom)
                if !ns_or_lonofs {
                    north = false;
                }
            }
            4 => {
                // Lon offset: true = +100
                if ns_or_lonofs {
                    lon_offset = 100;
                }
            }
            5 => {
                // W/E: true = west (negate)
                if ns_or_lonofs {
                    // lon_offset already set, negate will happen below
                }
            }
            _ => unreachable!("loop runs for i in 0..6 only"),
        }
    }

    let lat_deg = lat_digits[0] as f64 * 10.0 + lat_digits[1] as f64;
    let lat_min = lat_digits[2] as f64 * 10.0
        + lat_digits[3] as f64
        + lat_digits[4] as f64 / 10.0
        + lat_digits[5] as f64 / 100.0;
    let mut lat = lat_deg + lat_min / 60.0;
    if !north {
        lat = -lat;
    }

    // Decode longitude from payload bytes 0-2
    let d = payload[0] as i16 - 28;
    let m = payload[1] as i16 - 28;
    let h = payload[2] as i16 - 28;

    let mut lon_deg = d + lon_offset;
    if (180..=189).contains(&lon_deg) {
        lon_deg -= 80;
    } else if (190..=199).contains(&lon_deg) {
        lon_deg -= 190;
    }

    let mut lon_min = m;
    if lon_min >= 60 {
        lon_min -= 60;
    }

    let lon_min_frac = h as f64 / 100.0;
    let mut lon = lon_deg as f64 + (lon_min as f64 + lon_min_frac) / 60.0;

    // bit 5 (index 5) of dst determines W/E
    let west = decode_dest_char(dst[5], 5)?.2;
    if west {
        lon = -lon;
    }

    // Decode speed/course from payload bytes 3-5
    let sp_byte = payload[3] as u16 - 28;
    let dc_byte = payload[4] as u16 - 28;
    let se_byte = payload[5] as u16 - 28;

    let speed_tens = sp_byte / 10;
    let speed_units_and_course_hundreds = sp_byte % 10;
    let mut speed = (speed_tens * 10 + dc_byte / 10) as f64;
    if speed >= 800.0 {
        speed -= 800.0;
    }
    let course_hundreds = speed_units_and_course_hundreds * 100;
    let mut course = course_hundreds + dc_byte % 10 * 10 + se_byte;
    if course >= 400 {
        course -= 400;
    }

    // Symbol from payload bytes 6 (code) and 7 (table)
    let sym_code = payload[6];
    let sym_table = payload[7];

    // Status text from remaining payload
    let status = if payload.len() > 8 {
        String::from_utf8_lossy(&payload[8..]).trim().to_string()
    } else {
        String::new()
    };

    Ok((
        Position::new(lat, lon),
        Symbol::new(sym_table, sym_code),
        CourseSpeed { course, speed },
        status,
    ))
}

/// Decode MIC-E position with altitude extraction from the comment field.
///
/// Extends `decode_mic_e()` by parsing `/A=XXXXXX` (altitude in feet) from
/// the status/comment text. This is a common extension used by many APRS
/// devices to include altitude in MIC-E packets.
pub fn decode_mic_e_full(dst: &[u8], payload: &[u8]) -> Result<MicEResult, Error> {
    let (pos, symbol, course_speed, status) = decode_mic_e(dst, payload)?;
    let altitude = extract_altitude(&status);
    Ok(MicEResult { pos, symbol, course_speed, status, altitude })
}

/// Extract `/A=XXXXXX` altitude (in feet) from a comment/status string.
fn extract_altitude(text: &str) -> Option<f64> {
    let marker = "/A=";
    let idx = text.find(marker)?;
    let after = &text[idx + marker.len()..];
    // Take up to 6 digits (may be fewer)
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<f64>().ok()
}

/// Decode one destination character for MIC-E.
/// Returns (digit, is_custom/message_bit, is_north_or_offset_or_west).
fn decode_dest_char(ch: u8, pos: usize) -> Result<(u8, bool, bool), Error> {
    // Standard digits 0-9: straight through, no message bit, no N/+100/W
    // A-J (custom): digit = 0-9, message bit set, flag set
    // K,L: digit = space (0), special
    // P-Y (standard): digit = 0-9, message bit set, flag set
    // Z: digit = space (0), special

    let (digit, msg, flag) = match ch {
        b'0'..=b'9' => (ch - b'0', false, false),
        b'A'..=b'J' => (ch - b'A', true, false),
        b'K' | b'L' => (0, true, false),
        b'P'..=b'Y' => (ch - b'P', true, true),
        b'Z' => (0, true, true),
        _ => return Err(Error::InvalidMicE("invalid dst char")),
    };

    // For positions 3,4,5 the flag determines N/S, +100, W/E respectively
    // For positions 0,1,2 the flag is part of message type (not used for lat calc)
    let _ = pos; // position affects flag interpretation but that's handled by caller
    Ok((digit, msg, flag))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mic_e_basic() {
        // Destination "S32U6T" encodes lat ~33°26.xx' S
        // Using a simple known example
        let dst = b"T4SQYR"; // ~44°39.39'N
        // Minimal valid payload: 3 lon + 3 speed/course + sym_code + sym_table
        let payload = &[
            28 + 97, // lon deg
            28 + 12, // lon min
            28 + 50, // lon min frac
            28 + 20, // speed/dc
            28 + 36, // dc/se
            28,      // se
            b'k',    // symbol code
            b'/',    // symbol table
        ];
        let result = decode_mic_e(dst, payload);
        // Just verify it doesn't error out
        assert!(result.is_ok());
    }

    #[test]
    fn test_mic_e_too_short_dest() {
        assert!(decode_mic_e(b"ABC", b"12345678").is_err());
    }

    #[test]
    fn test_mic_e_too_short_payload() {
        assert!(decode_mic_e(b"T4SQYR", b"1234").is_err());
    }

    #[test]
    fn test_dest_char_digits() {
        let (d, msg, flag) = decode_dest_char(b'5', 0).unwrap();
        assert_eq!(d, 5);
        assert!(!msg);
        assert!(!flag);
    }

    #[test]
    fn test_dest_char_standard() {
        // P-Y map to 0-9 with msg=true, flag=true
        let (d, msg, flag) = decode_dest_char(b'P', 0).unwrap();
        assert_eq!(d, 0);
        assert!(msg);
        assert!(flag);

        let (d, _, _) = decode_dest_char(b'Y', 0).unwrap();
        assert_eq!(d, 9);
    }

    #[test]
    fn test_dest_char_invalid() {
        assert!(decode_dest_char(b'#', 0).is_err());
    }

    #[test]
    fn test_extract_altitude() {
        assert_eq!(extract_altitude("/A=001234"), Some(1234.0));
        assert_eq!(extract_altitude("status text/A=000100more"), Some(100.0));
        assert_eq!(extract_altitude("no altitude here"), None);
        assert_eq!(extract_altitude("/A="), None);
    }

    #[test]
    fn test_mic_e_full_with_altitude() {
        let dst = b"T4SQYR";
        let mut payload = vec![
            28 + 97, // lon deg
            28 + 12, // lon min
            28 + 50, // lon min frac
            28 + 20, // speed/dc
            28 + 36, // dc/se
            28,      // se
            b'k',    // symbol code
            b'/',    // symbol table
        ];
        // Append altitude in comment
        payload.extend_from_slice(b"/A=001500");
        let result = decode_mic_e_full(dst, &payload).unwrap();
        assert_eq!(result.altitude, Some(1500.0));
    }

    #[test]
    fn test_mic_e_full_no_altitude() {
        let dst = b"T4SQYR";
        let payload = &[28 + 97, 28 + 12, 28 + 50, 28 + 20, 28 + 36, 28, b'k', b'/'];
        let result = decode_mic_e_full(dst, payload).unwrap();
        assert_eq!(result.altitude, None);
    }
}
