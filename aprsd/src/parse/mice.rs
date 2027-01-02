// SPDX-License-Identifier: ISC

//! MIC-E position decoding.
//!
//! MIC-E encodes latitude in the AX.25 destination address and
//! longitude/course/speed in the first bytes of the information field.

use crate::error::Error;
use aprsd_client::{Course, CourseSpeed, Symbol};
use urf::geo::Position;

/// A decoded MIC-E packet.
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

    for (i, &ch) in dst.iter().take(6).enumerate() {
        let (digit, _, flag) = decode_dest_char(ch)?;
        lat_digits[i] = digit;
        match i {
            3 => north = flag,
            4 => lon_offset = if flag { 100 } else { 0 },
            _ => {}
        }
    }

    let lat_deg = f64::from(lat_digits[0]) * 10.0 + f64::from(lat_digits[1]);
    let lat_min = f64::from(lat_digits[2]) * 10.0
        + f64::from(lat_digits[3])
        + f64::from(lat_digits[4]) / 10.0
        + f64::from(lat_digits[5]) / 100.0;
    let mut lat = lat_deg + lat_min / 60.0;
    if !north {
        lat = -lat;
    }

    // Decode longitude from payload bytes 0-2
    let d = i16::from(payload[0]) - 28;
    let m = i16::from(payload[1]) - 28;
    let h = i16::from(payload[2]) - 28;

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

    let lon_min_frac = f64::from(h) / 100.0;
    let mut lon = f64::from(lon_deg) + (f64::from(lon_min) + lon_min_frac) / 60.0;

    // The destination character at index 5 determines W/E
    let west = decode_dest_char(dst[5])?.2;
    if west {
        lon = -lon;
    }

    let course_speed = course_speed(payload)?;

    // Symbol from payload bytes 6 (code) and 7 (table)
    let sym_code = payload[6];
    let sym_table = payload[7];

    // Status text from remaining payload
    let status = if payload.len() > 8 {
        String::from_utf8_lossy(&payload[8..]).trim().to_string()
    } else {
        String::new()
    };

    Ok((Position::new(lat, lon), Symbol::try_from([sym_table, sym_code])?, course_speed, status))
}

fn course_speed(payload: &[u8]) -> Result<CourseSpeed, Error> {
    // Decode speed/course from payload bytes 3-5
    let offset = |at: usize| {
        u16::from(payload[at]).checked_sub(28).ok_or(Error::InvalidMicE("speed or course"))
    };
    let sp_byte = offset(3)?;
    let dc_byte = offset(4)?;
    let se_byte = offset(5)?;

    let mut speed = f64::from(sp_byte * 10 + dc_byte / 10);
    if speed >= 800.0 {
        speed -= 800.0;
    }
    let mut course = dc_byte % 10 * 100 + se_byte;
    if course >= 400 {
        course -= 400;
    }
    Ok(CourseSpeed { course: Course::try_from(u32::from(course))?, speed })
}

/// Decode MIC-E position with altitude extraction from the comment field.
///
/// Extends `decode_mic_e()` by parsing `/A=XXXXXX` (altitude in feet) from
/// the status/comment text, which many APRS devices include.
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
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<f64>().ok()
}

/// Decode one destination character for MIC-E.
///
/// Returns (digit, message_bit, flag).  Depending on the character's
/// position, the flag means north, a longitude offset of +100, or west.
fn decode_dest_char(ch: u8) -> Result<(u8, bool, bool), Error> {
    // 0-9: the digit itself, message bit clear, flag clear
    // A-J (custom): digit = 0-9, message bit set, flag clear
    // K: a space, decoded as 0, message bit set, flag clear
    // L: a space, decoded as 0, message bit clear, flag clear
    // P-Y (standard): digit = 0-9, message bit set, flag set
    // Z: a space, decoded as 0, message bit set, flag set

    let (digit, msg, flag) = match ch {
        b'0'..=b'9' => (ch - b'0', false, false),
        b'A'..=b'J' => (ch - b'A', true, false),
        b'K' => (0, true, false),
        b'L' => (0, false, false),
        b'P'..=b'Y' => (ch - b'P', true, true),
        b'Z' => (0, true, true),
        _ => return Err(Error::InvalidMicE("invalid dst char")),
    };

    Ok((digit, msg, flag))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aprsd_client::{Course, Fault};
    use urf::geo::Ambiguity;

    #[test]
    fn the_altitude_in_the_status_is_read() {
        let full = decode_mic_e_full(b"S32UVT", b"(_fn\"Oj/hi /A=001234").unwrap();
        assert_eq!(full.altitude, Some(1234.0));
        assert_eq!(full.status, "hi /A=001234");
        assert_eq!(decode_mic_e_full(b"S32UVT", b"(_fn\"Oj/").unwrap().altitude, None);
    }

    #[test]
    fn the_status_is_the_octets_that_were_sent() {
        let (.., status) = decode_mic_e(b"S32UVT", b"(_fn\"Oj/ caf\xE9 \r").unwrap();
        assert_eq!(status, b" caf\xE9 \r");
        let full = decode_mic_e_full(b"S32UVT", b"(_fn\"Oj/caf\xE9/A=001234").unwrap();
        assert_eq!((full.status, full.altitude), (b"caf\xE9/A=001234".into(), Some(1234.0)));
    }

    #[test]
    fn a_phoenix_packet_decodes_to_its_position_course_and_speed() {
        let (pos, symbol, moving, status) = decode_mic_e(b"S32UVT", b"(_fn\"Oj/").unwrap();
        assert_eq!((pos.lat * 1e5).round() / 1e5, 33.42733);
        assert_eq!((pos.lon * 1e5).round() / 1e5, -112.129);
        assert_eq!(pos.ambiguity, Ambiguity::NONE);
        assert_eq!(symbol, Symbol::try_from(*b"/j").unwrap());
        assert_eq!(moving, CourseSpeed { course: Course::try_from(251).unwrap(), speed: 20.0 });
        assert_eq!(status, "");
    }

    #[test]
    fn a_speed_or_course_byte_below_28_is_refused() {
        for at in 3..6 {
            let mut packet = *b"(_fn\"Oj/";
            packet[at] = 27;
            assert!(
                matches!(
                    decode_mic_e(b"S32UVT", &packet),
                    Err(Error::InvalidMicE("speed or course"))
                ),
                "byte {at}"
            );
        }
    }

    #[test]
    fn a_stationary_packet_has_no_course_or_speed() {
        let stationary = [b'(', b'_', b'f', 28 + 80, 28 + 4, 28, b'j', b'/'];
        let (_, _, moving, _) = decode_mic_e(b"S32UVT", &stationary).unwrap();
        assert_eq!(moving, CourseSpeed { course: Course::UNKNOWN, speed: 0.0 });
    }

    #[test]
    fn a_packet_whose_course_is_over_360_does_not_decode() {
        let turning = [b'(', b'_', b'f', 28, 28 + 3, 28 + 61, b'j', b'/'];
        assert_eq!(
            decode_mic_e(b"S32UVT", &turning).unwrap_err().to_string(),
            Fault::Course(361).to_string()
        );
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
        let (d, msg, flag) = decode_dest_char(b'5').unwrap();
        assert_eq!(d, 5);
        assert!(!msg);
        assert!(!flag);
    }

    #[test]
    fn test_dest_char_standard() {
        // P-Y map to 0-9 with msg=true, flag=true
        let (d, msg, flag) = decode_dest_char(b'P').unwrap();
        assert_eq!(d, 0);
        assert!(msg);
        assert!(flag);

        let (d, _, _) = decode_dest_char(b'Y').unwrap();
        assert_eq!(d, 9);
    }

    #[test]
    fn of_the_characters_for_a_space_l_has_no_message_bit() {
        assert_eq!(decode_dest_char(b'K').unwrap(), (0, true, false));
        assert_eq!(decode_dest_char(b'L').unwrap(), (0, false, false));
        assert_eq!(decode_dest_char(b'Z').unwrap(), (0, true, true));
    }

    #[test]
    fn test_dest_char_invalid() {
        assert!(decode_dest_char(b'#').is_err());
    }

    #[test]
    fn test_extract_altitude() {
        assert_eq!(extract_altitude(b"/A=001234"), Some(1234.0));
        assert_eq!(extract_altitude(b"status text/A=000100more"), Some(100.0));
        assert_eq!(extract_altitude(b"no altitude here"), None);
        assert_eq!(extract_altitude(b"/A="), None);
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

#[cfg(test)]
mod properties;
