// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Standard and compressed APRS position decoding.

use crate::aprs::error::Error;
use crate::aprs::types::{CourseSpeed, Phg, Position, Symbol};

/// Parse standard uncompressed position: `ddmm.mmN/dddmm.mmEk`
/// Returns (position, symbol, rest_of_payload).
pub fn parse_uncompressed_position(data: &[u8]) -> Result<(Position, Symbol, &[u8]), Error> {
    // Need at least 19 bytes: 8 lat + 1 sym_table + 9 lon + 1 sym_code
    if data.len() < 19 {
        return Err(Error::TooShort("uncompressed position"));
    }

    let lat_str = &data[..8];
    let sym_table = data[8];
    let lon_str = &data[9..18];
    let sym_code = data[18];
    let rest = &data[19..];

    let (lat, lat_amb) = parse_lat(lat_str)?;
    let (lon, _) = parse_lon(lon_str)?;

    Ok((Position { lat, lon, ambiguity: lat_amb }, Symbol::new(sym_table, sym_code), rest))
}

/// Parse latitude string: `ddmm.mmN` (8 bytes).
/// Spaces indicate ambiguity. Returns (decimal_degrees, ambiguity_level).
fn parse_lat(s: &[u8]) -> Result<(f64, u8), Error> {
    if s.len() != 8 {
        return Err(Error::InvalidPosition("lat length"));
    }

    let hemisphere = s[7];
    if hemisphere != b'N' && hemisphere != b'S' {
        return Err(Error::InvalidPosition("lat hemisphere"));
    }

    // Count ambiguity (spaces from right in mm.mm portion)
    let mut ambiguity = 0u8;
    let digits = &s[..7]; // ddmm.mm
    // Ambiguity: spaces replace digits from least significant
    // Position 6(mm.mX), 5(mm.Xm), 3(mX.mm), 2(Xm.mm) — skip decimal point at 4
    let amb_positions = [6, 5, 3, 2];
    for &pos in &amb_positions {
        if pos < digits.len() && digits[pos] == b' ' {
            ambiguity += 1;
        } else {
            break;
        }
    }

    // Replace spaces with zeros for parsing
    let mut buf = [0u8; 7];
    buf.copy_from_slice(digits);
    for b in &mut buf {
        if *b == b' ' {
            *b = b'0';
        }
    }

    // Parse ddmm.mm
    let dd: f64 = parse_digits(&buf[..2])? as f64;
    let mm_whole: f64 = parse_digits(&buf[2..4])? as f64;
    // buf[4] == '.'
    if buf[4] != b'.' {
        return Err(Error::InvalidPosition("lat decimal point"));
    }
    let mm_frac: f64 = parse_digits(&buf[5..7])? as f64 / 100.0;

    let mut lat = dd + (mm_whole + mm_frac) / 60.0;
    if hemisphere == b'S' {
        lat = -lat;
    }

    Ok((lat, ambiguity))
}

/// Parse longitude string: `dddmm.mmE` (9 bytes).
fn parse_lon(s: &[u8]) -> Result<(f64, u8), Error> {
    if s.len() != 9 {
        return Err(Error::InvalidPosition("lon length"));
    }

    let hemisphere = s[8];
    if hemisphere != b'E' && hemisphere != b'W' {
        return Err(Error::InvalidPosition("lon hemisphere"));
    }

    let mut ambiguity = 0u8;
    let digits = &s[..8];
    let amb_positions = [7, 6, 4, 3];
    for &pos in &amb_positions {
        if pos < digits.len() && digits[pos] == b' ' {
            ambiguity += 1;
        } else {
            break;
        }
    }

    let mut buf = [0u8; 8];
    buf.copy_from_slice(digits);
    for b in &mut buf {
        if *b == b' ' {
            *b = b'0';
        }
    }

    let ddd: f64 = parse_digits(&buf[..3])? as f64;
    let mm_whole: f64 = parse_digits(&buf[3..5])? as f64;
    if buf[5] != b'.' {
        return Err(Error::InvalidPosition("lon decimal point"));
    }
    let mm_frac: f64 = parse_digits(&buf[6..8])? as f64 / 100.0;

    let mut lon = ddd + (mm_whole + mm_frac) / 60.0;
    if hemisphere == b'W' {
        lon = -lon;
    }

    Ok((lon, ambiguity))
}

fn parse_digits(s: &[u8]) -> Result<u32, Error> {
    let mut val = 0u32;
    for &b in s {
        if !b.is_ascii_digit() {
            return Err(Error::InvalidPosition("non-digit"));
        }
        val = val * 10 + (b - b'0') as u32;
    }
    Ok(val)
}

/// Parse compressed position: 13 bytes after data type char.
/// Format: sym_table(1) + YYYY(4) + XXXX(4) + sym_code(1) + cs(1) + se(1) + type(1)
#[allow(clippy::type_complexity)]
pub fn parse_compressed_position(
    data: &[u8],
) -> Result<(Position, Symbol, Option<CourseSpeed>, Option<f64>, &[u8]), Error> {
    if data.len() < 13 {
        return Err(Error::TooShort("compressed position"));
    }

    let sym_table = data[0];
    let y1 = base91_val(data[1])?;
    let y2 = base91_val(data[2])?;
    let y3 = base91_val(data[3])?;
    let y4 = base91_val(data[4])?;
    let x1 = base91_val(data[5])?;
    let x2 = base91_val(data[6])?;
    let x3 = base91_val(data[7])?;
    let x4 = base91_val(data[8])?;
    let sym_code = data[9];
    let cs_byte = data[10];
    let se_byte = data[11];
    let t_byte = data[12];
    let rest = &data[13..];

    let lat_val =
        y1 as f64 * 91.0 * 91.0 * 91.0 + y2 as f64 * 91.0 * 91.0 + y3 as f64 * 91.0 + y4 as f64;
    let lon_val =
        x1 as f64 * 91.0 * 91.0 * 91.0 + x2 as f64 * 91.0 * 91.0 + x3 as f64 * 91.0 + x4 as f64;

    let lat = 90.0 - lat_val / 380926.0;
    let lon = -180.0 + lon_val / 190463.0;

    let t_bits = t_byte.wrapping_sub(33);
    let nmesg = t_bits & 0x18; // bits 3-4: NMEA source
    let origin = t_bits & 0x07; // bits 0-2: compression origin

    let mut course_speed = None;
    let mut altitude = None;

    if cs_byte != b' ' && se_byte != b' ' {
        let c = cs_byte.wrapping_sub(33) as f64;
        let s = se_byte.wrapping_sub(33) as f64;

        if origin >= 3 {
            // Altitude: cs_byte and se_byte encode base-91 altitude
            let alt_val = c * 91.0 + s;
            altitude = Some(1.002_f64.powf(alt_val));
        } else if (0.0..=89.0).contains(&c) {
            // Course/speed
            course_speed =
                Some(CourseSpeed { course: (c * 4.0) as u16, speed: 1.08_f64.powf(s) - 1.0 });
        }
    }

    let _ = nmesg; // reserved for NMEA source identification

    Ok((Position::new(lat, lon), Symbol::new(sym_table, sym_code), course_speed, altitude, rest))
}

fn base91_val(b: u8) -> Result<u32, Error> {
    if !(33..=124).contains(&b) {
        return Err(Error::InvalidPosition("base91 out of range"));
    }
    Ok((b - 33) as u32)
}

/// Parse course/speed extension from comment: `ccc/sss` (7 bytes).
pub fn parse_course_speed(data: &[u8]) -> Option<(CourseSpeed, &[u8])> {
    if data.len() < 7 {
        return None;
    }
    if data[3] != b'/' {
        return None;
    }
    let course = parse_3digit(&data[..3])?;
    let speed = parse_3digit(&data[4..7])?;
    if course > 360 {
        return None;
    }
    Some((CourseSpeed { course, speed: speed as f64 }, &data[7..]))
}

fn parse_3digit(s: &[u8]) -> Option<u16> {
    if s.len() != 3 {
        return None;
    }
    let mut val = 0u16;
    for &b in s {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val * 10 + (b - b'0') as u16;
    }
    Some(val)
}

/// Parse PHG extension: `PHGphdg` (7 bytes).
pub fn parse_phg(data: &[u8]) -> Option<(Phg, &[u8])> {
    if data.len() < 7 {
        return None;
    }
    if &data[..3] != b"PHG" {
        return None;
    }
    let p = data[3].wrapping_sub(b'0');
    let h = data[4].wrapping_sub(b'0');
    let g = data[5].wrapping_sub(b'0');
    let d = data[6].wrapping_sub(b'0');

    if p > 9 || h > 9 || g > 9 || d > 9 {
        return None;
    }

    // Power = p^2 watts
    let power = p * p;
    // Height = 10 * 2^h feet
    let height = 10 * (1u16 << h);
    // Gain in dB
    let gain = g;
    // Directivity: 0=omni, 1=45°NE, 2=90°E, etc.
    let directivity = if d == 0 { 0 } else { d as u16 * 45 };

    Some((Phg { power, height, gain, directivity }, &data[7..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_standard_position() {
        // 49°05.00'N, 72°04.50'W
        let data = b"4905.00N/07204.50Wk";
        let (pos, sym, rest) = parse_uncompressed_position(data).unwrap();
        assert!((pos.lat - 49.08333).abs() < 0.001);
        assert!((pos.lon - (-72.075)).abs() < 0.001);
        assert_eq!(pos.ambiguity, 0);
        assert_eq!(sym.table, b'/');
        assert_eq!(sym.code, b'k');
        assert!(rest.is_empty());
    }

    #[test]
    fn test_parse_position_with_comment() {
        let data = b"4903.50N/07201.75W-Hello";
        let (pos, sym, rest) = parse_uncompressed_position(data).unwrap();
        assert!((pos.lat - 49.05833).abs() < 0.001);
        assert!((pos.lon - (-72.02917)).abs() < 0.001);
        assert_eq!(sym.code, b'-');
        assert_eq!(rest, b"Hello");
    }

    #[test]
    fn test_parse_position_south_east() {
        let data = b"3400.00S\\15100.00Ek";
        let (pos, sym, _) = parse_uncompressed_position(data).unwrap();
        assert!(pos.lat < 0.0);
        assert!(pos.lon > 0.0);
        assert_eq!(sym.table, b'\\');
    }

    #[test]
    fn test_parse_position_with_ambiguity() {
        // One space replaces last digit of lat minutes
        let data = b"4903.5 N/07201.75W-";
        let (pos, _, _) = parse_uncompressed_position(data).unwrap();
        assert_eq!(pos.ambiguity, 1);
    }

    #[test]
    fn test_parse_compressed_position() {
        // Example from APRS spec
        let data = b"/5L!!<*e7>7P[";
        let (pos, sym, _cs, _alt, rest) = parse_compressed_position(data).unwrap();
        assert!((pos.lat - 49.5).abs() < 0.1);
        assert!((pos.lon - (-72.75)).abs() < 0.1);
        assert_eq!(sym.table, b'/');
        assert!(rest.is_empty());
    }

    #[test]
    fn test_course_speed_parse() {
        let data = b"088/036extra";
        let (cs, rest) = parse_course_speed(data).unwrap();
        assert_eq!(cs.course, 88);
        assert_eq!(cs.speed, 36.0);
        assert_eq!(rest, b"extra");
    }

    #[test]
    fn test_phg_parse() {
        let data = b"PHG5132rest";
        let (phg, rest) = parse_phg(data).unwrap();
        assert_eq!(phg.power, 25); // 5^2
        assert_eq!(phg.height, 20); // 10 * 2^1
        assert_eq!(phg.gain, 3);
        assert_eq!(phg.directivity, 90); // 2*45
        assert_eq!(rest, b"rest");
    }

    #[test]
    fn test_too_short() {
        assert!(parse_uncompressed_position(b"short").is_err());
        assert!(parse_compressed_position(b"short").is_err());
    }

    #[test]
    fn test_base91_range() {
        assert!(base91_val(32).is_err());
        assert!(base91_val(125).is_err());
        assert_eq!(base91_val(33).unwrap(), 0);
        assert_eq!(base91_val(124).unwrap(), 91);
    }
}
